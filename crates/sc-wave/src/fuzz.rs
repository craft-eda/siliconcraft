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

/// Everything a diagnostic says, for a comparison: its code, its message and the related ones.
fn key(d: &sc_api::diag::Diagnostic) -> String {
    format!("{d:?}")
}

/// What an activity read gives, for a comparison: the bits and the window and every diagnostic.
fn activity_key(r: &Result<crate::Activity, sc_api::diag::Diagnostic>) -> String {
    match r {
        Ok(a) => format!(
            "{:?} {:?} {:?}",
            (a.begin, a.end),
            a.bits,
            a.diagnostics.iter().map(key).collect::<Vec<_>>()
        ),
        Err(e) => key(e),
    }
}

/// What a sampling gives, in the order the blocks arrived, for a comparison.
fn sample_key(w: &Wave, vars: &[usize], o: &SampleOptions) -> String {
    let mut blocks = Vec::new();
    let r = w.sample(vars, o, |b| {
        blocks.push((
            b.first_cycle,
            b.cycles,
            b.first_bit,
            b.bits,
            b.value.clone(),
            b.unknown.clone(),
        ));
    });
    match r {
        Ok(r) => format!(
            "{:?} {:?}",
            (
                r.cycles,
                r.bits,
                r.unknown_samples,
                r.clock_unknown_changes,
                r.clock_first_values
            ),
            (blocks, r.diagnostics.iter().map(key).collect::<Vec<_>>())
        ),
        Err(e) => format!("{} {blocks:?}", key(&e)),
    }
}

/// Reads `data` as a VCD from memory. When the header reads, it takes the activity of every bit
/// in one range and in many small ranges at several thread counts, and requires the same result
/// or the same error, with the same diagnostics, from all of them (the ranges are a cut of one
/// read). It samples the first one bit variable at its rising edges at one and at four threads
/// and requires the same blocks in the same order and the same report, and walks the names of
/// every bit.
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
        assert_eq!(
            activity_key(&one),
            activity_key(&many),
            "threads {threads} range {range_bytes}"
        );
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
            chunk_bits: 3,
        };
        let a = pools[0].install(|| sample_key(&w, &all, &o));
        let b = pools[3].install(|| sample_key(&w, &all, &o));
        assert_eq!(a, b, "sampling at one and at four threads");
    }
}

/// Reads `data` as an FST from memory. When the header reads, it takes the activity of every bit
/// and samples the first one bit variable, in pools of one and of four threads, and requires
/// the same result or the same error, with the same diagnostics, from both, and does the same
/// for the sampling. Nothing may panic or allocate by a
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
    assert_eq!(
        activity_key(&a),
        activity_key(&b),
        "reads at one and at four threads"
    );
    if let Some(clock) = (0..w.vars().len())
        .find(|&v| w.vars()[v].kind() == VarKind::Bits && w.vars()[v].width() == 1)
    {
        let o = SampleOptions {
            clock,
            edge: Edge::Rising,
            words: 1,
            begin: None,
            end: None,
            chunk_bits: 3,
        };
        let a = pools[0].install(|| sample_key(&w, &all, &o));
        let b = pools[3].install(|| sample_key(&w, &all, &o));
        assert_eq!(a, b, "sampling at one and at four threads");
    }
}
