//! Fuzz entry points and seed snippets for the Bookshelf reader.
//!
//! The entry point runs a reader and asserts that every diagnostic span is in bounds. The readers
//! never panic otherwise. The `fuzz/` crate (cargo-fuzz) and the bounded proptest runs in this
//! module both call it.

use craft_api::diag::{Diagnostic, Location};

/// Small valid Bookshelf files that cover every supported construct, keyed by file kind
/// (`aux`, `nodes`, `nets`, `wts`, `pl` or `scl`). A file kind that `.aux` names but the
/// reader does not accept (`.shapes`) has no seed.
pub const SEEDS_BOOKSHELF: &[(&str, &str)] = &[
    (
        "aux",
        "RowBasedPlacement : tiny.nodes tiny.nets tiny.wts tiny.pl tiny.scl\n",
    ),
    (
        "nodes",
        "UCLA nodes 1.0\n# a comment\n\nNumNodes : 4\nNumTerminals : 2\n\
         \ta0\t12\t16\n\ta1\t8\t16\n\tp0\t1\t1\tterminal\n\tp1\t2\t2\tterminal_NI\n",
    ),
    (
        "nets",
        "UCLA nets 1.0\n\nNumNets : 2\nNumPins : 5\n\n\
         NetDegree : 3 n0\n\ta0 O : 0.5 -1\n\ta1 I : -0.5 1.5\n\tp0 B : 0 0\n\
         NetDegree : 2 n1\n\ta1 O\n\tp1 I : 0 0\n",
    ),
    ("wts", "UCLA wts 1.0\n\nn0 1\nn1 2.5\n"),
    (
        "pl",
        "UCLA pl 1.0\n\na0 0 0 : N\na1 12 0 : S\na2 0 16 : E\na3 12 16 : W\n\
         a4 0 32 : FN\na5 12 32 : FS\na6 0 48 : FE\na7 12 48 : FW /PLACED\n\
         p0 100 5 : N /FIXED\np1 0 7.5 : N /FIXED_NI\n",
    ),
    (
        "scl",
        "UCLA scl 1.0\n\nNumRows : 2\n\nCoreRow Horizontal\n  Coordinate : 0\n  Height : 16\n\
         \x20 Sitewidth : 1\n  Sitespacing : 1\n  Siteorient : 1\n  Sitesymmetry : 1\n\
         \x20 SubrowOrigin : 0\tNumSites : 100\nEnd\n\
         CoreRow Horizontal\n  Coordinate : 16\n  Height : 16\n  Sitewidth : 1\n\
         \x20 Sitespacing : 1\n  SubrowOrigin : 0\tNumSites : 100\nEnd\n",
    ),
];

/// Asserts that every location of every diagnostic is a span inside `0..=len`.
fn check(diags: &[Diagnostic], len: usize) {
    for d in diags {
        for loc in &d.locations {
            let Location::Span { start, end, .. } = loc else {
                panic!("diagnostic {} has a non-span location", d.code().as_str());
            };
            assert!(
                start <= end && craft_api::diag::text_index(*end) <= len,
                "diagnostic {} span {start}..{end} is out of bounds for length {len}",
                d.code().as_str()
            );
        }
    }
}

/// Reads `data` as a Bookshelf file and checks every diagnostic span. The first byte picks the
/// file kind (`aux`, `nodes`, `nets`, `wts`, `pl` or `scl`) and the rest is the file.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds.
pub fn bookshelf(data: &[u8]) {
    let Some((&kind, file)) = data.split_first() else {
        return;
    };
    let diags = match kind % 6 {
        0 => crate::read_aux(file, "fuzz.aux").map(|r| r.1),
        1 => crate::read_nodes(file, "fuzz.nodes").map(|r| r.1),
        2 => crate::read_nets(file, "fuzz.nets").map(|r| r.1),
        3 => crate::read_wts(file, "fuzz.wts").map(|r| r.1),
        4 => crate::read_pl(file, "fuzz.pl").map(|r| r.1),
        _ => crate::read_scl(file, "fuzz.scl").map(|r| r.1),
    };
    match diags {
        Ok(d) | Err(d) => check(&d, file.len()),
    }
}

/// The index of a Bookshelf file kind in the first byte of a [`bookshelf`] input.
#[cfg(test)]
fn bookshelf_kind(name: &str) -> u8 {
    match name {
        "aux" => 0,
        "nodes" => 1,
        "nets" => 2,
        "wts" => 3,
        "pl" => 4,
        _ => 5,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const INSERTS: &[&str] = &[
        "{", "}", "(", ")", ";", ":", "\"", "/*", "\\\n", "END", "\n",
    ];

    fn mutated_bytes(
        seeds: Vec<Vec<u8>>,
        inserts: &'static [&'static str],
    ) -> impl Strategy<Value = Vec<u8>> {
        let edit = (0..5_u8, any::<usize>(), any::<usize>(), any::<u8>());
        (0..seeds.len(), prop::collection::vec(edit, 0..=8)).prop_map(move |(i, edits)| {
            let mut b = seeds[i].clone();
            for (kind, a, c, byte) in edits {
                let pos = if b.is_empty() { 0 } else { a % b.len() };
                match kind {
                    0 if !b.is_empty() => b[pos] ^= byte | 1,
                    1 if !b.is_empty() => {
                        let end = (pos + c % 64).min(b.len());
                        b.drain(pos..end);
                    }
                    2 => b.truncate(pos),
                    _ => {
                        let s = inserts[c % inserts.len()].as_bytes();
                        b.splice(pos..pos, s.iter().copied());
                    }
                }
            }
            b
        })
    }

    /// A Bookshelf input (file kind byte and file) with up to 8 edits of the file.
    fn mutated_bookshelf() -> impl Strategy<Value = Vec<u8>> {
        mutated_bytes(
            SEEDS_BOOKSHELF
                .iter()
                .map(|(kind, text)| {
                    let mut b = vec![bookshelf_kind(kind)];
                    b.extend_from_slice(text.as_bytes());
                    b
                })
                .collect(),
            INSERTS,
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

        #[test]
        fn bookshelf_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            bookshelf(&d);
        }

        #[test]
        fn bookshelf_mutated_seeds(d in mutated_bookshelf()) {
            bookshelf(&d);
        }
    }
}
