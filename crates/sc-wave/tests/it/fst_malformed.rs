//! FST files that are not valid: every one gives a diagnostic with a code and a message that
//! names the fault, and none panics or allocates by a number of the file. A process that tried
//! to allocate by one of the counts below would abort, and the test binary with it.

use sc_wave::{ActivityOptions, Wave};

use crate::common::{at, codes, data};

fn varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// The bytes of an LZ4 block that holds `data` as literals.
fn lz4_literals(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = data.len();
    if n < 15 {
        out.push((n as u8) << 4);
    } else {
        out.push(0xf0);
        let mut rest = n - 15;
        while rest >= 255 {
            out.push(255);
            rest -= 255;
        }
        out.push(rest as u8);
    }
    out.extend_from_slice(data);
    out
}

/// A scope of the hierarchy.
fn scope(name: &str) -> Vec<u8> {
    let mut e = vec![254, 0];
    e.extend_from_slice(name.as_bytes());
    e.extend_from_slice(&[0, 0]);
    e
}

/// A wire variable of `len` bits; `alias` is 0 for a new signal, else its handle.
fn var(name: &str, len: u64, alias: u64) -> Vec<u8> {
    let mut e = vec![16, 0];
    e.extend_from_slice(name.as_bytes());
    e.push(0);
    varint(len, &mut e);
    varint(alias, &mut e);
    e
}

const UPSCOPE: u8 = 255;

/// The parts of a file with a header, a geometry, a hierarchy and no data.
struct Fst {
    /// The geometry values (the length of each signal).
    signals: Vec<u64>,
    /// The number of signals that the geometry block states.
    handles_claim: Option<u64>,
    /// The entries of the hierarchy.
    hierarchy: Vec<u8>,
    /// The uncompressed length that the hierarchy block states.
    hierarchy_claim: Option<u64>,
    /// The payload of a blackout block (after its length): the count and the entries.
    blackouts: Option<Vec<u8>>,
}

impl Fst {
    fn new(signals: &[u64], hierarchy: Vec<u8>) -> Self {
        Self {
            signals: signals.to_vec(),
            handles_claim: None,
            hierarchy,
            hierarchy_claim: None,
            blackouts: None,
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut f = vec![0u8];
        f.extend_from_slice(&329u64.to_be_bytes());
        f.extend_from_slice(&0u64.to_be_bytes()); // start
        f.extend_from_slice(&100u64.to_be_bytes()); // end
        f.extend_from_slice(&std::f64::consts::E.to_le_bytes());
        f.extend_from_slice(&[0u8; 8 * 5]); // memory, scopes, vars, max handle, sections
        f.push((-9i8).cast_unsigned());
        f.extend_from_slice(&[0u8; 128 + 119]);
        f.push(0);
        f.extend_from_slice(&0u64.to_be_bytes());
        assert_eq!(f.len(), 330);
        // The geometry: raw varints.
        let mut g = Vec::new();
        for &s in &self.signals {
            varint(s, &mut g);
        }
        f.push(3);
        f.extend_from_slice(&(24 + g.len() as u64).to_be_bytes());
        f.extend_from_slice(&(g.len() as u64).to_be_bytes());
        f.extend_from_slice(
            &self
                .handles_claim
                .unwrap_or(self.signals.len() as u64)
                .to_be_bytes(),
        );
        f.extend_from_slice(&g);
        if let Some(b) = &self.blackouts {
            f.push(2);
            f.extend_from_slice(&(8 + b.len() as u64).to_be_bytes());
            f.extend_from_slice(b);
        }
        // The hierarchy: an LZ4 block of literals.
        let packed = lz4_literals(&self.hierarchy);
        f.push(6);
        f.extend_from_slice(&(16 + packed.len() as u64).to_be_bytes());
        f.extend_from_slice(
            &self
                .hierarchy_claim
                .unwrap_or(self.hierarchy.len() as u64)
                .to_be_bytes(),
        );
        f.extend_from_slice(&packed);
        f
    }
}

fn simple() -> Fst {
    let mut h = scope("top");
    h.extend(var("a", 1, 0));
    h.extend(var("b[3:0]", 4, 0));
    h.extend(var("c", 1, 1));
    h.push(UPSCOPE);
    Fst::new(&[1, 4], h)
}

/// The code and message of the error of opening `bytes`.
fn open_err(bytes: &[u8]) -> (String, String) {
    match Wave::from_fst_bytes(bytes) {
        Err(d) => (d.code().as_str().to_owned(), d.message),
        Ok(_) => panic!("the file was read"),
    }
}

#[test]
fn a_file_built_by_hand_is_read() {
    // The control of the cases below: the same builder, nothing wrong.
    let w = Wave::from_fst_bytes(&simple().bytes()).unwrap();
    let names: Vec<String> = (0..w.vars().len()).map(|v| w.full_file_name(v)).collect();
    assert_eq!(names, ["top.a", "top.b", "top.c"]);
    assert_eq!(w.vars()[1].width(), 4);
    assert_eq!(w.vars()[1].range(), Some((3, 0)));
    // `c` aliases the first signal.
    assert_eq!(w.vars()[2].signal(), w.vars()[0].signal());
    assert_eq!(w.end_time(), Some(100));
    assert_eq!(w.timescale().unwrap().exponent, -9);
    let a = w.activity(&[0, 1, 2], &ActivityOptions::default()).unwrap();
    // No value is ever given: every bit is unset for the whole window.
    assert!(a.bits.iter().all(|b| b.unset == 100));
}

#[test]
fn a_geometry_that_states_more_signals_than_it_holds_is_wav0148() {
    let mut f = simple();
    f.handles_claim = Some(1 << 40);
    let (c, m) = open_err(&f.bytes());
    assert_eq!(c, "WAV0148");
    assert!(
        m.contains("the geometry states 1099511627776 signals, its data holds 2 bytes"),
        "{m}"
    );
    // More than the handles of 32 bits, with the data to hold them: not asked for either.
    f.handles_claim = Some(2);
    assert!(Wave::from_fst_bytes(&f.bytes()).is_ok());
}

#[test]
fn a_hierarchy_block_that_states_more_output_than_it_can_hold_is_wav0103() {
    let mut f = simple();
    f.hierarchy_claim = Some(1 << 40);
    let (c, m) = open_err(&f.bytes());
    assert_eq!(c, "WAV0103");
    assert!(
        m.contains("an LZ4 block states more output than its size can hold"),
        "{m}"
    );
    // A claim that is possible but wrong: the length is checked after the decompression.
    let mut f = simple();
    f.hierarchy_claim = Some(f.hierarchy.len() as u64 + 3);
    let (c, m) = open_err(&f.bytes());
    assert_eq!(c, "WAV0103");
    assert!(m.contains("an LZ4 block"), "{m}");
}

#[test]
fn a_variable_or_a_file_over_the_limits_is_wav0148() {
    let mut h = scope("top");
    h.extend(var("a", 1 << 21, 0));
    h.push(UPSCOPE);
    let (c, m) = open_err(&Fst::new(&[1 << 21], h).bytes());
    assert_eq!(c, "WAV0148");
    assert!(
        m.contains("variable `a` has 2097152 bits, the limit is 1048576"),
        "{m}"
    );
    // 257 variables of 2^20 bits are more than 2^28 bits in all.
    let mut h = scope("top");
    for i in 0..257 {
        h.extend(var(&format!("v{i}"), 1 << 20, 0));
    }
    h.push(UPSCOPE);
    let sigs = vec![1u64 << 20; 257];
    let (c, m) = open_err(&Fst::new(&sigs, h).bytes());
    assert_eq!(c, "WAV0148");
    assert!(m.contains("more than 268435456 bits in all"), "{m}");
    // Scopes nest to 256.
    let mut h = Vec::new();
    for i in 0..257 {
        h.extend(scope(&format!("s{i}")));
    }
    let (c, m) = open_err(&Fst::new(&[], h).bytes());
    assert_eq!(c, "WAV0148");
    assert!(m.contains("scopes nested deeper than 256"), "{m}");
}

#[test]
fn a_hierarchy_that_does_not_match_the_geometry_is_wav0103() {
    // A variable with a signal the geometry does not have.
    let mut h = scope("top");
    h.extend(var("a", 1, 0));
    h.extend(var("b", 1, 0));
    h.push(UPSCOPE);
    let (c, m) = open_err(&Fst::new(&[1], h).bytes());
    assert_eq!(c, "WAV0103");
    assert!(
        m.contains("variable `b` has the signal 2 of 1 signals"),
        "{m}"
    );
    // A variable whose length is not the one of its signal.
    let mut h = scope("top");
    h.extend(var("a", 4, 0));
    h.push(UPSCOPE);
    let (c, m) = open_err(&Fst::new(&[1], h).bytes());
    assert_eq!(c, "WAV0103");
    assert!(
        m.contains("variable `a` has 4 bits, its signal 1 has Some(1)"),
        "{m}"
    );
    // An alias of a signal that is not declared yet.
    let mut h = scope("top");
    h.extend(var("a", 1, 2));
    h.push(UPSCOPE);
    let (c, _) = open_err(&Fst::new(&[1, 1], h).bytes());
    assert_eq!(c, "WAV0103");
    // A scope that closes and was never opened, and an entry of an unknown type.
    let (c, m) = open_err(&Fst::new(&[], vec![UPSCOPE]).bytes());
    assert_eq!(
        (c.as_str(), m.contains("a scope closes that was not opened")),
        ("WAV0103", true)
    );
    let (c, m) = open_err(&Fst::new(&[], vec![77]).bytes());
    assert_eq!(
        (
            c.as_str(),
            m.contains("hierarchy entry type 77 is not known")
        ),
        ("WAV0103", true)
    );
}

#[test]
fn a_file_in_a_gzip_wrapper_is_wav0147() {
    let mut f = vec![254u8];
    f.extend_from_slice(&64u64.to_be_bytes());
    f.extend_from_slice(&[0u8; 56]);
    let (c, m) = open_err(&f);
    assert_eq!(c, "WAV0147");
    assert!(m.contains("an FST file in a gzip wrapper"), "{m}");
}

#[test]
fn an_incomplete_file_is_wav0103_and_names_the_side_file() {
    // Without the geometry and the hierarchy, as an interrupted writer leaves it.
    let v = std::fs::read(data("sim.fst")).unwrap();
    let (c, m) = open_err(&v[..330 + 218]);
    assert_eq!(c, "WAV0103");
    assert!(
        m.contains("no geometry block") && m.contains(".fst.hier"),
        "{m}"
    );
}

/// The block layout of `sim.fst`: header 0, a data block at 330 (type 8, length 217), the
/// geometry at 548 and the hierarchy at 580.
const DATA_AT: usize = 330;
const DATA_LEN: usize = 217;

#[test]
fn a_time_table_that_states_more_steps_than_it_holds_is_wav0148() {
    let mut v = std::fs::read(data("sim.fst")).unwrap();
    // The last 24 bytes of a data block: the lengths of the time table and its step count.
    let at_items = DATA_AT + 1 + DATA_LEN - 8;
    v[at_items..at_items + 8].copy_from_slice(&(1u64 << 40).to_be_bytes());
    let w = Wave::from_fst_bytes(&v).unwrap();
    let e = w.activity(&[0], &ActivityOptions::default()).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0148");
    assert!(
        e.message
            .contains("a time table of 1099511627776 steps has"),
        "{}",
        e.message
    );
}

#[test]
fn a_chain_or_a_section_that_does_not_fit_is_an_error_and_never_a_panic() {
    let v = std::fs::read(data("sim.fst")).unwrap();
    // Every 8 byte field of the data block set to the largest and to a small value in turn.
    let mut found = std::collections::BTreeSet::new();
    for off in DATA_AT..DATA_AT + 1 + DATA_LEN {
        for val in [u8::MAX, 0, 1, 0x7f, 0x80] {
            let mut m = v.clone();
            m[off] = val;
            if let Ok(w) = Wave::from_fst_bytes(&m) {
                let all: Vec<usize> = (0..w.vars().len()).collect();
                match w.activity(&all, &ActivityOptions::default()) {
                    Ok(_) => {}
                    Err(e) => {
                        found.insert(e.code().as_str().to_owned());
                    }
                }
            }
        }
    }
    // Only the codes of the FST readers.
    for c in &found {
        assert!(
            ["WAV0104", "WAV0123", "WAV0146", "WAV0148"].contains(&c.as_str()),
            "{found:?}"
        );
    }
    assert!(found.contains("WAV0104"), "{found:?}");
}

#[test]
fn every_cut_of_a_file_and_every_flipped_byte_is_read_or_an_error_with_a_code() {
    let v = std::fs::read(data("sim.fst")).unwrap();
    let known = [
        "WAV0102", "WAV0103", "WAV0104", "WAV0123", "WAV0146", "WAV0147", "WAV0148",
    ];
    let check = |bytes: &[u8], what: &str| match Wave::from_fst_bytes(bytes) {
        Err(d) => assert!(known.contains(&d.code().as_str()), "{what}: {d:?}"),
        Ok(w) => {
            let all: Vec<usize> = (0..w.vars().len()).collect();
            if let Err(d) = w.activity(&all, &ActivityOptions::default()) {
                assert!(known.contains(&d.code().as_str()), "{what}: {d:?}");
            }
        }
    };
    for n in 0..v.len() {
        check(&v[..n], &format!("cut at {n}"));
    }
    for (i, _) in v.iter().enumerate() {
        for x in [0x01u8, 0x80, 0xff] {
            let mut m = v.clone();
            m[i] ^= x;
            check(&m, &format!("byte {i} xor {x:#x}"));
        }
    }
    // The same reads at four threads give the same result as at one.
    let w = Wave::from_fst_bytes(&v).unwrap();
    let all: Vec<usize> = (0..w.vars().len()).collect();
    let one = at(1, || w.activity(&all, &ActivityOptions::default())).unwrap();
    let four = at(4, || w.activity(&all, &ActivityOptions::default())).unwrap();
    assert_eq!(one.bits, four.bits);
    assert_eq!(codes(&one.diagnostics), codes(&four.diagnostics));
}

#[test]
fn blackouts_are_read_as_dump_off_periods_and_a_count_that_does_not_fit_is_wav0148() {
    // Off at 10, on at 30, off at 90: the window of 100 ticks has 20 + 10 ticks off.
    let mut b = Vec::new();
    varint(3, &mut b);
    for (active, delta) in [(0u8, 10u64), (1, 20), (0, 60)] {
        b.push(active);
        varint(delta, &mut b);
    }
    let mut f = simple();
    f.blackouts = Some(b);
    let w = Wave::from_fst_bytes(&f.bytes()).unwrap();
    let a = w.activity(&[0], &ActivityOptions::default()).unwrap();
    let note = a
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "WAV0139")
        .expect("WAV0139");
    assert!(
        note.message.contains("2 periods of 30 ticks"),
        "{}",
        note.message
    );
    // A count of 2^31 in a block of two bytes.
    let mut b = Vec::new();
    varint(1 << 31, &mut b);
    let mut f = simple();
    f.blackouts = Some(b);
    let (c, m) = open_err(&f.bytes());
    assert_eq!(c, "WAV0148");
    assert!(
        m.contains("2147483648 blackouts do not fit in a block of 5 bytes"),
        "{m}"
    );
}

#[test]
fn a_data_block_with_another_signal_count_than_the_geometry_is_wav0104() {
    let mut v = std::fs::read(data("sim.fst")).unwrap();
    // After the section header (32 bytes) come the lengths of the frame and its bytes, then
    // the signal count of the changes.
    let mut at = DATA_AT + 1 + 32;
    let read = |v: &[u8], at: &mut usize| {
        let mut x = 0u64;
        let mut shift = 0;
        loop {
            let b = v[*at];
            *at += 1;
            x |= u64::from(b & 0x7f) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                return x;
            }
        }
    };
    let _uncompressed = read(&v, &mut at);
    let compressed = read(&v, &mut at);
    let _handles = read(&v, &mut at);
    at += compressed as usize;
    let count_at = at;
    let count = read(&v, &mut at);
    assert_eq!(at, count_at + 1, "a one byte count");
    v[count_at] = (count + 1) as u8;
    let w = Wave::from_fst_bytes(&v).unwrap();
    let e = w.activity(&[0], &ActivityOptions::default()).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0104");
    assert!(
        e.message.contains(&format!(
            "a data block has {} signals, the geometry",
            count + 1
        )),
        "{}",
        e.message
    );
}
