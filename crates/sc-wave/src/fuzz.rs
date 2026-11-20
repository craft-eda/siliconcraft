//! The fuzz entries of the VCD and FST readers.

use crate::{ActivityOptions, Edge, SampleOptions, VarKind, Wave};

/// The pools of 1 to 4 threads, built once: the reads run in them to show that the result does
/// not depend on the threads.
fn pools() -> Option<&'static [rayon::ThreadPool; 4]> {
    static POOLS: std::sync::OnceLock<Option<[rayon::ThreadPool; 4]>> = std::sync::OnceLock::new();
    POOLS
        .get_or_init(|| {
            let make = |n| rayon::ThreadPoolBuilder::new().num_threads(n).build().ok();
            Some([make(1)?, make(2)?, make(3)?, make(4)?])
        })
        .as_ref()
}

/// Reads `data` as a VCD from memory. When the header reads, it takes the activity of every bit
/// in one range and in many small ranges at several thread counts, and requires the same result
/// or the same error code from all of them (the ranges are a cut of one read). It samples the
/// first one bit variable at its rising edges, and walks the names of every bit.
///
/// # Panics
///
/// Panics when two reads of one file disagree.
pub fn vcd(data: &[u8]) {
    let Ok(w) = Wave::from_vcd_bytes(data) else {
        return;
    };
    let all: Vec<usize> = (0..w.vars().len()).collect();
    // A file can declare 2^28 bits in a few bytes; the reads below hold a state per bit.
    let declared: u64 = w.vars().iter().map(|v| u64::from(v.width())).sum();
    w.walk_bits(&all, |b| {
        assert!(
            b.normalised.starts_with(b.base),
            "{} {}",
            b.normalised,
            b.base
        );
    });
    if declared > 1 << 16 {
        return;
    }
    let Some(pools) = pools() else {
        return;
    };
    let one = pools[0].install(|| w.activity(&all, &ActivityOptions::default()));
    for (pool, range_bytes) in [(1, 1usize), (2, 17), (3, 256)] {
        let threads = pool + 1;
        let many = pools[pool].install(|| {
            w.activity(
                &all,
                &ActivityOptions {
                    range_bytes,
                    ..ActivityOptions::default()
                },
            )
        });
        match (&one, &many) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.bits, b.bits, "threads {threads} range {range_bytes}");
                assert_eq!((a.begin, a.end), (b.begin, b.end));
            }
            (Err(a), Err(b)) => assert_eq!(a.code().as_str(), b.code().as_str()),
            _ => panic!(
                "one read and a cut read disagree: {:?} against {:?}",
                one.as_ref()
                    .map(|a| (a.begin, a.end))
                    .map_err(|e| (e.code().as_str().to_owned(), e.message.clone())),
                many.as_ref()
                    .map(|a| (a.begin, a.end))
                    .map_err(|e| (e.code().as_str().to_owned(), e.message.clone())),
            ),
        }
    }
    if let Some(clock) = (0..w.vars().len())
        .find(|&v| w.vars()[v].kind() == VarKind::Bits && w.vars()[v].width() == 1)
    {
        let _ = w.sample(
            &all,
            &SampleOptions {
                clock,
                edge: Edge::Rising,
                words: 1,
                begin: None,
                end: None,
                chunk_bits: 0,
            },
            |_| {},
        );
    }
}

/// Reads `data` as an FST from memory. When the header reads, it takes the activity of every bit
/// and samples the first one bit variable, in pools of one and of four threads, and requires
/// the same result or the same error code from both. Nothing may panic or allocate by a
/// number of the file.
///
/// # Panics
///
/// Panics when two reads of one file disagree.
#[allow(
    clippy::many_single_char_names,
    reason = "a few short names of one test"
)]
pub fn fst(data: &[u8]) {
    let Ok(w) = Wave::from_fst_bytes(data) else {
        return;
    };
    let all: Vec<usize> = (0..w.vars().len()).collect();
    w.walk_bits(&all, |b| {
        assert!(
            b.normalised.starts_with(b.base),
            "{} {}",
            b.normalised,
            b.base
        );
    });
    let declared: u64 = w.vars().iter().map(|v| u64::from(v.width())).sum();
    if declared > 1 << 16 {
        return;
    }
    let Some(pools) = pools() else {
        return;
    };
    let a = pools[0].install(|| w.activity(&all, &ActivityOptions::default()));
    let b = pools[3].install(|| w.activity(&all, &ActivityOptions::default()));
    match (&a, &b) {
        (Ok(x), Ok(y)) => assert_eq!(x.bits, y.bits),
        (Err(x), Err(y)) => assert_eq!(x.code().as_str(), y.code().as_str()),
        _ => panic!("reads at one and at four threads disagree"),
    }
    if let Some(clock) = (0..w.vars().len())
        .find(|&v| w.vars()[v].kind() == VarKind::Bits && w.vars()[v].width() == 1)
    {
        let o = SampleOptions {
            clock,
            edge: Edge::Rising,
            words: 1,
            begin: None,
            end: None,
            chunk_bits: 0,
        };
        let _ = pools[0].install(|| w.sample(&all, &o, |_| {}));
    }
}
