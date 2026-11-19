//! The fuzz entry of the VCD reader.

use crate::{ActivityOptions, Edge, SampleOptions, VarKind, Wave};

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
    let one = w.activity(&all, &ActivityOptions::default());
    for (threads, range_bytes) in [(2, 1usize), (3, 17), (4, 256)] {
        let many = w.activity(
            &all,
            &ActivityOptions {
                threads,
                range_bytes,
                ..ActivityOptions::default()
            },
        );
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
            },
            |_| {},
        );
    }
}
