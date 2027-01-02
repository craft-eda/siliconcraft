//! The test harness of the IR text forms: the canonical round trip, the byte mutations of the
//! reader tests, the span check of the fuzz entry points and a property runner with a fixed
//! seed. Enabled by the `testing` feature.

use craft_api::diag::{Diagnostic, Location};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};

/// Asserts that each text of `examples` is canonical: `round` (parse, then print) gives it
/// back byte for byte.
///
/// # Panics
/// Panics at the first example that changes, and shows both texts.
pub fn assert_canonical(examples: &[&str], round: impl Fn(&str) -> String) {
    for t in examples {
        let got = round(t);
        assert_eq!(
            got, *t,
            "the example is not canonical\n--- example\n{t}--- printed\n{got}"
        );
    }
}

/// Asserts the spans of the diagnostics of a failed read of a text of `len` bytes: there is
/// at least one diagnostic, and a diagnostic whose code is in `located` (the codes of the
/// reader itself) has only spans, each naming `file` with `start <= end <= len`. Other
/// diagnostics are a verifier's: their spans point at the source file of an op, not at the
/// text, so they are not held to `file` and `len`.
///
/// # Panics
/// Panics when one of these fails.
pub fn check_spans(diags: &[Diagnostic], file: &str, len: usize, located: &[&str]) {
    assert!(!diags.is_empty(), "a failure without a diagnostic");
    for d in diags {
        let reader = located.contains(&d.code().as_str());
        if reader {
            assert!(!d.locations.is_empty(), "no location: {}", d.message);
        }
        if !reader {
            continue;
        }
        for l in &d.locations {
            match l {
                Location::Span {
                    file: f,
                    start,
                    end,
                } => {
                    assert_eq!(f, file);
                    assert!(start <= end, "start after end in {l:?}");
                    assert!(
                        craft_api::diag::text_index(*end) <= len,
                        "span past the end ({len}) in {l:?}"
                    );
                }
                Location::Object { .. } => {
                    panic!("a reader must not point at an object: {l:?}");
                }
            }
        }
    }
}

/// One byte edit of `seed`: `kind` 0 flips bits of the byte at `a`, 1 drops up to 64 bytes
/// from `a`, 2 cuts the text at `a`, any other value inserts `inserts[c]` at `a`. The
/// positions wrap around the length.
#[must_use]
pub fn mutate(seed: &[u8], edits: &[(u8, usize, usize, u8)], inserts: &[&str]) -> Vec<u8> {
    let mut b = seed.to_vec();
    for &(kind, a, c, byte) in edits {
        let pos = if b.is_empty() { 0 } else { a % b.len() };
        match kind {
            0 if !b.is_empty() => b[pos] ^= byte | 1,
            1 if !b.is_empty() => {
                let end = (pos + c % 64).min(b.len());
                b.drain(pos..end);
            }
            2 => b.truncate(pos),
            _ if !inserts.is_empty() => {
                let s = inserts[c % inserts.len()].as_bytes();
                b.splice(pos..pos, s.iter().copied());
            }
            _ => {}
        }
    }
    b
}

/// A strategy for an example of `examples` with up to eight edits of [`mutate`].
pub fn mutated(
    examples: &'static [&'static str],
    inserts: &'static [&'static str],
) -> impl Strategy<Value = Vec<u8>> {
    let edit = (0..5_u8, any::<usize>(), any::<usize>(), any::<u8>());
    (0..examples.len(), prop::collection::vec(edit, 0..=8))
        .prop_map(move |(i, edits)| mutate(examples[i].as_bytes(), &edits, inserts))
}

/// A property runner with `cases` cases and the fixed seed `seed`, so that CI never
/// explores.
#[must_use]
pub fn runner(cases: u32, seed: u32) -> TestRunner {
    TestRunner::new(Config {
        cases,
        rng_seed: RngSeed::Fixed(u64::from(seed)),
        ..Config::default()
    })
}
