//! The reads of chains in the pinned copy of `fst-reader`: how the chains of a set are grouped
//! into reads, the limit of a chain, and the walks. The files are built by `fst_build`.

use std::io::Cursor;

use craft_wave::{ActivityOptions, Wave};
use fst_reader::{Chains, FstMeta, ReadGroup, ReadSignalsError, ReaderError, group_reads};

use crate::common::at;
use crate::fst_build::{generated, wide};

fn group(first: usize, last: usize, start: u64, end: u64) -> ReadGroup {
    ReadGroup {
        first,
        last,
        start,
        end,
    }
}

#[test]
fn groups_of_reads_follow_the_gap_and_the_limit_exactly() {
    assert_eq!(group_reads(&[], 4, 100), vec![]);
    // A chain that starts `gap` bytes after the end of the group joins it, one byte more does
    // not.
    assert_eq!(
        group_reads(&[(0, 10), (14, 5)], 4, 100),
        vec![group(0, 2, 0, 19)]
    );
    assert_eq!(
        group_reads(&[(0, 10), (15, 5)], 4, 100),
        vec![group(0, 1, 0, 10), group(1, 2, 15, 20)]
    );
    // A group of exactly `max` bytes is one read, one byte more is two.
    assert_eq!(
        group_reads(&[(0, 10), (10, 10)], 0, 20),
        vec![group(0, 2, 0, 20)]
    );
    assert_eq!(
        group_reads(&[(0, 10), (10, 10)], 0, 19),
        vec![group(0, 1, 0, 10), group(1, 2, 10, 20)]
    );
    // A chain longer than `max` is a group of its own, and the next one starts a new group at its
    // own offset.
    assert_eq!(
        group_reads(&[(0, 50), (50, 5), (55, 5)], 0, 20),
        vec![group(0, 1, 0, 50), group(1, 3, 50, 60)]
    );
    // Chains that share bytes (aliases give the same offset twice) end the group at the furthest.
    assert_eq!(
        group_reads(&[(0, 10), (0, 10), (5, 3), (9, 4)], 0, 100),
        vec![group(0, 4, 0, 13)]
    );
    // The third group starts where the third chain does.
    assert_eq!(
        group_reads(&[(0, 4), (100, 4), (200, 4), (203, 4)], 10, 100),
        vec![
            group(0, 1, 0, 4),
            group(1, 2, 100, 104),
            group(2, 4, 200, 207)
        ]
    );
}

/// The activity of the variables `vars` of `w` at 1 and at 8 threads, which must agree.
fn bits_of(w: &Wave, vars: &[usize]) -> Vec<craft_wave::BitActivity> {
    let one = at(1, || w.activity(vars, &ActivityOptions::default())).unwrap();
    let many = at(8, || w.activity(vars, &ActivityOptions::default())).unwrap();
    assert_eq!(one.bits, many.bits);
    one.bits
}

#[test]
fn chains_longer_than_a_group_and_chains_far_apart_are_read_in_several_reads() {
    // Chains of 3.4, 3.4 and 4.4 MB: no two fit one read of 4 MiB, and the last is longer than
    // a read.
    let t = wide(
        &[1, 2000, 2000, 2000, 1],
        &[0, 1700, 1700, 2200, 3],
        2200,
        5,
    );
    let f = Wave::from_fst_bytes(&t.fst()).unwrap();
    let v = Wave::from_vcd_bytes(t.vcd().as_bytes()).unwrap();
    let all: Vec<usize> = (0..f.vars().len()).collect();
    let (a, b) = (bits_of(&f, &all), bits_of(&v, &all));
    assert_eq!(a, b, "a chain over the group limit");
    assert!(a.iter().map(|x| x.transitions).sum::<u64>() > 1_000_000);
    // A chain of 100 KB between two chains that are read: the gap is more than 64 KiB, so they
    // are two reads.
    let t = wide(&[1, 1, 1000, 1], &[0, 5, 100, 5], 100, 6);
    let f = Wave::from_fst_bytes(&t.fst()).unwrap();
    let v = Wave::from_vcd_bytes(t.vcd().as_bytes()).unwrap();
    for vars in [vec![0usize, 1, 3], vec![1, 3], vec![3]] {
        assert_eq!(bits_of(&f, &vars), bits_of(&v, &vars), "{vars:?}");
    }
}

/// The values of the chain `i`, by its own walk.
fn walk_one(
    chains: &Chains,
    meta: &FstMeta,
    index: &fst_reader::SectionIndex,
    i: usize,
) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut buffer = Vec::new();
    chains
        .walk_chain(meta, index, i, u64::MAX, &mut buffer, &mut |t, v| {
            match v {
                fst_reader::FstSignalValue::String(s) => out.push((t, s.to_vec())),
                fst_reader::FstSignalValue::Real(_) => {}
            }
            Ok::<(), ()>(())
        })
        .map_err(|_| ())
        .unwrap();
    out
}

#[test]
fn a_walk_in_steps_needs_its_start_and_a_chain_is_walked_from_its_first_byte() {
    let t = generated(&[1, 1, 4, 2], 40, 1, 3);
    let bytes = t.fst();
    let mut input = Cursor::new(&bytes[..]);
    let meta = FstMeta::read(&mut input).unwrap();
    let index = meta.read_section(&mut input, 0, true).unwrap();
    let mut chains = Chains::default();
    let mut scratch = Vec::new();
    let signals = [0u32, 1, 2, 3];
    index
        .load_chains(&meta, &mut input, &signals, &mut chains, &mut scratch)
        .unwrap();
    let mut sink = |_: u64, _: u32, _: u32, _: fst_reader::FstSignalValue<'_>| Ok::<(), ()>(());
    // No start: an error, and no panic or stale walk.
    match chains.walk_steps(&meta, &index, 10, u64::MAX, &mut sink) {
        Err(ReadSignalsError::Read(ReaderError::Corrupt(m))) => {
            assert!(m.contains("not started"), "{m}")
        }
        _ => panic!("a walk without a start is an error"),
    }
    let before: Vec<_> = (0..chains.len())
        .map(|i| walk_one(&chains, &meta, &index, i))
        .collect();
    assert!(before.iter().all(|c| !c.is_empty()));
    // A walk in steps does not change the chains: each is still walked from its first byte.
    chains.start(&meta, &index).unwrap();
    let mut seen = 0usize;
    chains
        .walk_steps(&meta, &index, usize::MAX, u64::MAX, &mut |_, _, _, _| {
            seen += 1;
            Ok::<(), ()>(())
        })
        .map_err(|_| ())
        .unwrap();
    assert_eq!(seen, before.iter().map(Vec::len).sum::<usize>());
    let after: Vec<_> = (0..chains.len())
        .map(|i| walk_one(&chains, &meta, &index, i))
        .collect();
    assert_eq!(before, after);
    // A new load drops the table of the walk: no start, no walk, also after a full walk.
    index
        .load_chains(&meta, &mut input, &signals, &mut chains, &mut scratch)
        .unwrap();
    assert!(matches!(
        chains.walk_steps(&meta, &index, 10, u64::MAX, &mut sink),
        Err(ReadSignalsError::Read(ReaderError::Corrupt(_)))
    ));
}

#[test]
fn a_chain_that_states_more_than_one_gib_is_refused_for_zlib_and_fastlz_too() {
    let mut t = generated(&[1, 1, 2], 20, 1, 4);
    t.lz4 = true;
    t.claim = Some(1 << 31);
    for pack in *b"ZF" {
        t.pack = pack;
        let w = Wave::from_fst_bytes(&t.fst()).unwrap();
        let all: Vec<usize> = (0..w.vars().len()).collect();
        let e = w.activity(&all, &ActivityOptions::default()).unwrap_err();
        assert_eq!(e.code().as_str(), "WAV0148", "{}", e.message);
        assert!(
            e.message
                .contains("states 2147483648 bytes of output, the most read is 1073741824"),
            "{}",
            e.message
        );
    }
    // Under the limit the same file reads the chain (its content is not a zlib block, so that
    // is the error).
    t.claim = Some(1 << 20);
    t.pack = b'Z';
    let w = Wave::from_fst_bytes(&t.fst()).unwrap();
    let all: Vec<usize> = (0..w.vars().len()).collect();
    let e = w.activity(&all, &ActivityOptions::default()).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0104", "{}", e.message);
}
