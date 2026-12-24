//! The minimal AIGER reader of the own checker.

use sc_equiv_cert::aiger::{Aig, Latch, ReadError, Section, read};

use crate::{fixture, repo};

fn rd(text: &[u8]) -> Result<Aig, ReadError> {
    read(text)
}

/// The binary form of a reencoded ASCII file whose gates are in order (test helper, written
/// from the format description, not from the reader).
pub fn to_binary(aag: &str) -> Vec<u8> {
    let mut lines = aag.lines();
    let head: Vec<u32> = lines
        .next()
        .unwrap()
        .split(' ')
        .skip(1)
        .map(|x| x.parse().unwrap())
        .collect();
    let (i, l, o, a) = (head[1], head[2], head[3], head[4]);
    let b = head.get(5).copied().unwrap_or(0);
    let mut out = format!(
        "aig {}\n",
        head.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    )
    .into_bytes();
    for _ in 0..i {
        lines.next();
    }
    for _ in 0..l {
        let f: Vec<&str> = lines.next().unwrap().split(' ').collect();
        out.extend_from_slice(f[1..].join(" ").as_bytes());
        out.push(b'\n');
    }
    for _ in 0..o + b {
        out.extend_from_slice(lines.next().unwrap().as_bytes());
        out.push(b'\n');
    }
    for _ in 0..a {
        let f: Vec<u32> = lines
            .next()
            .unwrap()
            .split(' ')
            .map(|x| x.parse().unwrap())
            .collect();
        let (r0, r1) = (f[1].max(f[2]), f[1].min(f[2]));
        for mut d in [f[0] - r0, r0 - r1] {
            while d >= 0x80 {
                out.push(u8::try_from(d & 0x7f).unwrap() | 0x80);
                d >>= 7;
            }
            out.push(u8::try_from(d).unwrap());
        }
    }
    for rest in lines {
        out.extend_from_slice(rest.as_bytes());
        out.push(b'\n');
    }
    out
}

/// Every AIGER file of the certificate fixtures of the repository.
pub fn all_fixtures() -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    for dir in [
        "crates/sc-equiv-cert/tests/fixtures",
        "crates/sc-equiv-cert/tests/fixtures/search",
        "nix/certifaiger-test",
    ] {
        let mut here: Vec<_> = std::fs::read_dir(repo(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "aag"))
            .collect();
        here.sort();
        v.extend(here);
    }
    v
}

#[test]
fn reads_the_witness_fixture() {
    let a = read(std::fs::read(fixture("witness.aag")).unwrap().as_slice()).unwrap();
    assert_eq!(a.inputs, 1);
    assert_eq!(a.latches, vec![Latch { next: 6, reset: 0 }]);
    assert_eq!(a.ands, vec![[4, 2]]);
    // No bad-state section: the outputs are the properties.
    assert_eq!(a.props, vec![4]);
    assert!(a.symbol_map.is_empty() && a.comment_map.is_none());
}

#[test]
fn binary_and_ascii_agree_on_every_fixture() {
    let mut n = 0;
    for p in all_fixtures() {
        let text = std::fs::read_to_string(&p).unwrap();
        let Ok(mut a) = rd(text.as_bytes()) else {
            continue;
        };
        // The binary form stores the larger operand first.
        for g in &mut a.ands {
            g.sort_unstable_by(|x, y| y.cmp(x));
        }
        let b = rd(&to_binary(&text)).unwrap();
        assert_eq!(a, b, "{}", p.display());
        n += 1;
    }
    assert!(n >= 10, "only {n} fixtures read");
}

#[test]
fn bads_win_over_outputs() {
    let a = rd(b"aag 1 1 0 1 0 1\n2\n2\n3\n").unwrap();
    assert_eq!(a.props, vec![3]);
}

#[test]
fn refuses_constraint_justice_and_fairness() {
    assert_eq!(
        rd(b"aag 1 1 0 0 0 0 1\n2\n2\n"),
        Err(ReadError::Unsupported(Section::Constraint))
    );
    assert_eq!(
        rd(b"aag 1 1 0 0 0 0 0 1\n2\n1\n2\n"),
        Err(ReadError::Unsupported(Section::Justice))
    );
    assert_eq!(
        rd(b"aag 1 1 0 0 0 0 0 0 1\n2\n2\n"),
        Err(ReadError::Unsupported(Section::Fairness))
    );
    assert_eq!(
        rd(b"aig 1 1 0 0 0 0 1\n2\n"),
        Err(ReadError::Unsupported(Section::Constraint))
    );
}

#[test]
fn refuses_reset_functions_and_order() {
    // Latch 4 with reset literal 2 (an input): a reset function.
    assert_eq!(
        rd(b"aag 2 1 1 0 0\n2\n4 4 2\n"),
        Err(ReadError::ResetFunction { latch: 0 })
    );
    // Uninitialised and constant resets are read.
    let a = rd(b"aag 2 1 1 0 0\n2\n4 4 4\n").unwrap();
    assert_eq!(a.latches[0].reset, 4);
    // An input that is not reencoded, unused variables, and a gate that reads a larger one.
    assert!(matches!(
        rd(b"aag 1 1 0 0 0\n4\n"),
        Err(ReadError::NotReencoded(_))
    ));
    assert!(matches!(
        rd(b"aag 3 1 0 0 0\n2\n"),
        Err(ReadError::NotReencoded(_))
    ));
    assert!(matches!(
        rd(b"aag 3 1 0 0 2\n2\n4 6 2\n6 2 3\n"),
        Err(ReadError::NotReencoded(_))
    ));
    // A self loop (the cyclic fixture).
    let cyc = std::fs::read(fixture("cyclic.aag")).unwrap();
    assert!(matches!(rd(&cyc), Err(ReadError::NotReencoded(_))));
}

#[test]
fn reads_mappings_as_the_reference_checker() {
    // `=` then white space and digits; trailing text after the digits is ignored, a name
    // without digits after `=` is no mapping.
    let a = rd(b"aag 2 2 0 0 0\n2\n4\ni0 x= 12y\ni1 z=q\n").unwrap();
    assert_eq!(a.symbol_map, vec![(2, 12)]);
    let a = rd(b"aag 1 1 0 0 0\n2\nc\nother\nMAPPING 2\n2 4\n 6\t8 x\nMAPPING 1\n9 9\n").unwrap();
    assert_eq!(a.comment_map, Some(Some(vec![(2, 4), (6, 8)])));
    // A count without lines, or a line that does not parse, is malformed.
    let a = rd(b"aag 1 1 0 0 0\n2\nc\nMAPPING 2\n2 4\n").unwrap();
    assert_eq!(a.comment_map, Some(None));
    let a = rd(b"aag 1 1 0 0 0\n2\nc\nMAPPING 1\n2 x\n").unwrap();
    assert_eq!(a.comment_map, Some(None));
    // `MAPPING` without the space is no mapping comment.
    let a = rd(b"aag 1 1 0 0 0\n2\ni0 x\nc\nMAPPING\n").unwrap();
    assert!(a.symbol_map.is_empty() && a.comment_map.is_none());
    // Two symbols for one input.
    assert!(rd(b"aag 1 1 0 0 0\n2\ni0 x\ni0 y\n").is_err());
}

/// A witness may hold gates that the model does not have. The reader takes them as definitions
/// over earlier variables only: a use before the definition, a cycle and a literal of a
/// variable that does not exist are each refused, with the reason in the message.
#[test]
fn extra_gate_definitions_are_acyclic_and_defined_before_use() {
    // Input 2, latch 4; gate 6 = 2 & 4 and the extra gate 8 = 6 & !2 are in order.
    let ok = rd(b"aag 4 1 1 0 2 1\n2\n4 4 0\n8\n6 2 4\n8 6 3\n").unwrap();
    assert_eq!(ok.ands, vec![[2, 4], [6, 3]]);
    let not_smaller = |text: &[u8]| match rd(text) {
        Err(ReadError::NotReencoded(w)) => w.contains("reads a variable that is not smaller"),
        _ => false,
    };
    // Used before its definition: gate 6 reads the later gate 8.
    assert!(not_smaller(b"aag 4 1 1 0 2 1\n2\n4 4 0\n8\n6 2 8\n8 6 3\n"));
    // A cycle: gate 6 reads gate 8, gate 8 reads gate 6.
    assert!(not_smaller(b"aag 4 1 1 0 2 1\n2\n4 4 0\n8\n6 8 4\n8 6 3\n"));
    // A gate that reads itself.
    assert!(not_smaller(b"aag 4 1 1 0 2 1\n2\n4 4 0\n8\n6 2 4\n8 8 3\n"));
    // A literal of a variable past the last one.
    assert!(not_smaller(
        b"aag 4 1 1 0 2 1\n2\n4 4 0\n8\n6 2 4\n8 6 11\n"
    ));
}

#[test]
fn large_counts_in_a_short_file_are_errors_not_allocations() {
    for h in [
        &b"aig 4294967294 0 4294967294 0 0\n"[..],
        b"aag 4000000000 4000000000 0 0 0\n2\n",
        b"aig 2147483647 0 0 0 2147483647\n\x01",
        b"aag 0 0 0 4000000000 0\n",
    ] {
        assert!(rd(h).is_err());
    }
}

/// A fixed-seed generator for the byte mutations.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn mutated_files_never_panic() {
    let mut rng = Lcg(579);
    let bases: Vec<Vec<u8>> = all_fixtures()
        .iter()
        .flat_map(|p| {
            let t = std::fs::read_to_string(p).unwrap();
            let bin = if rd(t.as_bytes()).is_ok() {
                Some(to_binary(&t))
            } else {
                None
            };
            std::iter::once(t.into_bytes()).chain(bin)
        })
        .collect();
    for case in 0..20_000u64 {
        let mut b = bases[usize::try_from(case % bases.len() as u64).unwrap()].clone();
        for _ in 0..=rng.next() % 4 {
            if b.is_empty() {
                break;
            }
            let at = usize::try_from(rng.next() % b.len() as u64).unwrap();
            match rng.next() % 3 {
                0 => b[at] = u8::try_from(rng.next() & 0xff).unwrap(),
                1 => b.truncate(at),
                _ => b.insert(
                    at,
                    b"0123456789 \n\x80"[usize::try_from(rng.next() % 13).unwrap()],
                ),
            }
        }
        let _ = rd(&b);
    }
}

/// Lines are read whole or refused, so a long line can never be read as a different mapping.
#[test]
fn long_and_unterminated_lines_are_refused() {
    let long = format!("aag 1 1 0 0 0\n2\ni0 {}=6\n", "a".repeat(70_000));
    assert!(matches!(rd(long.as_bytes()), Err(ReadError::Malformed(_))));
    let long = format!(
        "aag 1 1 0 0 0\n2\nc\nMAPPING {}1\n2 2\n",
        " ".repeat(70_000)
    );
    assert!(matches!(rd(long.as_bytes()), Err(ReadError::Malformed(_))));
    assert!(matches!(
        rd(b"aag 1 1 0 0 0\n2\ni0 x"),
        Err(ReadError::Malformed(_))
    ));
}

/// Symbol indices are bounded per kind, digits only; output and bad symbols are checked too.
#[test]
fn symbol_indices_are_checked_per_kind() {
    assert!(rd(b"aag 2 1 1 0 0\n2\n4 4\ni1 x=4\n").is_err());
    assert!(rd(b"aag 2 1 1 0 0\n2\n4 4\nl0 x=4\n").is_ok());
    assert!(rd(b"aag 1 1 0 0 0\n2\ni+0 x\n").is_err());
    assert!(rd(b"aag 1 1 0 1 0\n2\n2\no1 x\n").is_err());
    assert!(rd(b"aag 1 1 0 1 0\n2\n2\no0 x\n").is_ok());
    assert!(rd(b"aag 1 1 0 0 0\n2\nbfoo\n").is_err());
}

/// An intervention mapping (by symbol or comment) is reported, for the checker to refuse.
#[test]
fn interventions_are_reported() {
    assert!(rd(b"aag 2 1 1 0 0\n2\n4 4\nl0 x<9\n").unwrap().intervention);
    assert!(
        rd(b"aag 1 1 0 0 0\n2\nc\nINTERVENTION 1\n4 9\n")
            .unwrap()
            .intervention
    );
    assert!(!rd(b"aag 1 1 0 0 0\n2\ni0 x<y\n").unwrap().intervention);
}
