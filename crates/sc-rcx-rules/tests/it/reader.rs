#![allow(
    clippy::assert_is_empty,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::unreadable_literal,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "exact float checks and short names in the mutation helpers; test helpers unwrap"
)]

use sc_api::diag::{Diagnostic, Location, Severity};
use sc_rcx_rules::{CONSTRUCTS, Context, INVENTORY, Rules, VERSIONS, read};

pub const HEAD: &str = "Extraction Rules for OpenRCX\n\nDIAGMODEL ON\n\nLayerCount 3\n\
    DensityRate 1  0\n\nDensityModel 0\n\n";

pub fn ok(text: &str) -> (Rules, Vec<Diagnostic>) {
    read(text.as_bytes(), "t.rules").unwrap_or_else(|d| panic!("{d:#?}\n{text}"))
}

pub fn errs(text: &str) -> Vec<Diagnostic> {
    match read(text.as_bytes(), "t.rules") {
        Ok(_) => panic!("expected errors for:\n{text}"),
        Err(d) => d,
    }
}

/// The text of a diagnostic and its code.
fn code_of(d: &Diagnostic) -> &str {
    d.code().as_str()
}

fn line_of(d: &Diagnostic) -> u32 {
    let n = d
        .message
        .strip_prefix("line ")
        .and_then(|m| m.split(':').next())
        .and_then(|m| m.parse().ok());
    n.unwrap_or_else(|| panic!("no line in {}", d.message))
}

/// A file with an OVER section of metal 2 with two sub-tables.
pub const SMALL: &str = "Metal 2 OVER\nWIDTH Table 1 entries:  0.14\n\n\
    Metal 2 OVER 0\nDIST count 3 width 0.14\n0.14 1e-4 2e-5 0.5\n0.28 5e-5 3e-5 0.5\n0.56 1e-5 4e-5 0.5\nEND DIST\n\n\
    Metal 2 OVER 1\nDIST count 1 width 0.14\n0.14 2e-4 1e-5 0.4\nEND DIST\n\n";

fn with(body: &str) -> String {
    format!("{HEAD}{body}END DensityModel 0\n")
}

#[test]
fn small_file_reads() {
    let (r, notes) = ok(&with(SMALL));
    assert_eq!(r.layer_count, 3);
    assert!(r.diag_model);
    assert_eq!(r.sections.over, 3);
    assert_eq!(r.tables.len(), 2);
    assert_eq!(r.tables[0].metal, 2);
    assert_eq!(r.tables[0].context, Context::Over { below: 0 });
    assert_eq!(r.tables[0].width_um, 0.14);
    assert_eq!(r.tables[0].rows.len(), 3);
    assert_eq!(r.tables[0].rows[1].dist_um, 0.28);
    assert_eq!(r.tables[0].rows[1].coupling, 5e-5 * 1000.0);
    assert_eq!(r.tables[0].rows[1].fringe, 3e-5 * 1000.0);
    assert_eq!(r.tables[0].rows[1].res, 0.5);
    assert_eq!(r.tables[1].context, Context::Over { below: 1 });
    // The title line and `DensityRate` are ignored, with their lines.
    let msgs: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
    assert!(
        msgs.iter()
            .any(|m| m.starts_with("line 1:") && m.contains("Extraction")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter()
            .any(|m| m.starts_with("line 6:") && m.contains("DensityRate")),
        "{msgs:?}"
    );
    assert!(notes.iter().all(|n| code_of(n) == "RCX0120"));
    assert!(notes.iter().all(|n| n.severity() == Severity::Note));
}

#[test]
fn contexts_of_every_section() {
    let body = "Metal 2 UNDER\nWIDTH Table 1 entries:  0.14\n\nMetal 2 UNDER 3\n\
        DIST count 1 width 0.14\n0.14 1 2 3\nEND DIST\n\n\
        Metal 2 DIAGUNDER\nWIDTH Table 1 entries:  0.14\n\nMetal 2 DIAGUNDER 3\n\
        DIST count 1 width 0.14\n0.14 1 2 3\nEND DIST\n\n\
        Metal 2 OVERUNDER\nWIDTH Table 1 entries:  0.14\n\nMetal 2 OVER 1 UNDER 3\n\
        DIST count 1 width 0.14\n0.14 1 2 3\nEND DIST\n\n\
        Metal 2 RESOVER\nWIDTH Table 1 entries:  0.14\n\nMetal 2 RESOVER 0\n\
        DIST count 1 width 0.14\n0.14 0.28 0 0.07\nEND DIST\n\n";
    let (r, _) = ok(&with(body));
    let ctx: Vec<Context> = r.tables.iter().map(|t| t.context).collect();
    assert_eq!(
        ctx,
        [
            Context::Under { above: 3 },
            Context::DiagUnder { above: 3 },
            Context::OverUnder { below: 1, above: 3 },
            Context::ResOver,
        ]
    );
    assert_eq!(
        (
            r.sections.under,
            r.sections.diag_under,
            r.sections.over_under,
            r.sections.over
        ),
        (2, 2, 1, 1)
    );
    // A RESOVER row: first width, second width, fringe, resistance.
    let row = r.tables[3].rows[0];
    assert_eq!((row.dist_um, row.coupling, row.res), (0.28, 0.14, 0.07));
}

#[test]
fn empty_trailing_tables_read() {
    let body = "Metal 3 UNDER\nWIDTH Table 0 entries: \n\nMetal 3 DIAGUNDER\nWIDTH Table 0 entries: \n\n\
        Metal 2 OVER\nWIDTH Table 1 entries:  0.14\n\nMetal 2 OVER 0\nDIST count 0 width 0.14\nEND DIST\n";
    let (r, notes) = ok(&with(body));
    // The empty DIST block is a table with no rows; a section without widths has no table.
    assert_eq!(r.tables.len(), 1);
    assert!(r.tables[0].rows.is_empty());
    let empty: Vec<&Diagnostic> = notes.iter().filter(|n| code_of(n) == "RCX0121").collect();
    assert_eq!(empty.len(), 3, "{notes:#?}");
    assert!(
        empty[0].message.starts_with("line 11:"),
        "{}",
        empty[0].message
    );
    assert!(
        empty[0].message.contains("metal 3 UNDER"),
        "{}",
        empty[0].message
    );
    assert!(
        empty[1].message.contains("metal 3 DIAGUNDER"),
        "{}",
        empty[1].message
    );
    assert!(
        empty[2].message.contains("metal 2 OVER 0"),
        "{}",
        empty[2].message
    );
    assert_eq!(r.lookup(2, Context::Over { below: 0 }, 0.14, 0.14), None);
    assert_eq!(r.lookup(3, Context::Under { above: 4 }, 0.14, 0.14), None);
}

#[test]
fn other_density_models_are_dropped_with_a_note() {
    let text =
        format!("{HEAD}{SMALL}END DensityModel 0\nDensityModel 1\n{SMALL}END DensityModel 1\n");
    let (r, notes) = ok(&text);
    assert_eq!(r.tables.len(), 2);
    let n = notes
        .iter()
        .find(|n| code_of(n) == "RCX0122")
        .expect("RCX0122");
    assert!(n.message.starts_with("line 26:"), "{}", n.message);
}

#[test]
fn errors_have_codes_and_lines() {
    // (text, code, line)
    let cases: Vec<(String, &str, u32)> = vec![
        (with("Bogus 1 2\n"), "RCX0102", 10),
        (
            with(
                "Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nMetal 2 OVER 0\nDIST count 1 width 0.14\n0.1 x 1 2\nEND DIST\n",
            ),
            "RCX0103",
            14,
        ),
        (
            with(
                "Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nMetal 2 OVER 0\nDIST count 1 width 0.14\n0.1 1e999 1 2\nEND DIST\n",
            ),
            "RCX0103",
            14,
        ),
        (
            with(
                "Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nMetal 2 OVER 0\nDIST count 1 width 0.14\n0.1 1 2\nEND DIST\n",
            ),
            "RCX0103",
            14,
        ),
        (with("WIDTH Table 1 entries: 0.14\n"), "RCX0104", 10),
        (with("Metal 2 OVER 0\n"), "RCX0104", 10),
        (
            with("Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nDIST count 1 width 0.14\nEND DIST\n"),
            "RCX0104",
            12,
        ),
        (with("END DIST\n"), "RCX0104", 10),
        (format!("{HEAD}DIAGMODEL TRUE\n"), "RCX0105", 10),
        (format!("{HEAD}OUREVERSEORDER ON\n"), "RCX0105", 10),
        (
            with("Metal 2 DIAGUNDER\nDIAG_WIDTH Table 1 entries: 0.14\n"),
            "RCX0105",
            11,
        ),
        (
            with(
                "Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nMetal 2 OVER 0\nDIST count 1 width 0.14 diag_width 1 diag_dist 2\nEND DIST\n",
            ),
            "RCX0105",
            13,
        ),
        (with("Metal 0 OVER\n"), "RCX0106", 10),
        (with("Metal 256 OVER\n"), "RCX0106", 10),
        (
            with(
                "Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nMetal 2 OVER 0\nDIST count 1 width 0.14\n0.1 1 2 3\n",
            ),
            "RCX0107",
            13,
        ),
        (
            with(
                "Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nMetal 2 OVER 0\nDIST count 1 width 0.14\n0.1 1 2 3\nMetal 2 OVER 1\n",
            ),
            "RCX0107",
            13,
        ),
        (
            with(
                "Metal 2 OVER\nWIDTH Table 1 entries: 0.14\nMetal 2 OVER 0\nDIST count 2 width 0.14\n0.3 1 2 3\n0.1 1 2 3\nEND DIST\n",
            ),
            "RCX0108",
            15,
        ),
        (HEAD.replace("LayerCount 3\n", ""), "RCX0110", 1),
        (
            HEAD.replace("LayerCount 3\n", "LayerCount 3\nLayerCount 4\n"),
            "RCX0110",
            6,
        ),
    ];
    for (text, code, line) in cases {
        let d = errs(&text);
        let hit = d
            .iter()
            .find(|d| code_of(d) == code)
            .unwrap_or_else(|| panic!("{code} not in {d:#?}\n{text}"));
        assert_eq!(hit.severity(), Severity::Error);
        assert_eq!(line_of(hit), line, "{code} in {text}\n{hit:?}");
        assert!(
            matches!(hit.locations.first(), Some(Location::Span { file, .. }) if file == "t.rules")
        );
    }
}

#[test]
fn bad_utf8_is_an_error() {
    let mut b = HEAD.as_bytes().to_vec();
    b.extend_from_slice(b"Metal \xff\n");
    let d = read(&b, "t.rules").unwrap_err();
    assert_eq!(code_of(&d[0]), "RCX0101");
    assert_eq!(line_of(&d[0]), 10);
}

#[test]
fn a_count_in_the_file_does_not_allocate() {
    // The row count of `DIST` and the entry count of `WIDTH` are hints.
    let body = "Metal 2 OVER\nWIDTH Table 4000000000000 entries: 0.14\nMetal 2 OVER 0\n\
        DIST count 18446744073709551615 width 0.14\n0.1 1 2 3\nEND DIST\n";
    let (r, _) = ok(&with(body));
    assert_eq!(r.tables[0].rows.len(), 1);
}

#[test]
fn inventory_and_table_match() {
    let mut rows = Vec::new();
    for line in INVENTORY.lines() {
        if line.starts_with('#') || line.starts_with("name\t") || line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 5, "{line}");
        assert!(f[3].starts_with("extRCmodel.cpp:"), "{line}");
        assert!(VERSIONS.contains(&f[2]), "{line}");
        rows.push((f[1], f[0]));
    }
    let mut table: Vec<(&str, &str)> = CONSTRUCTS.iter().map(|c| (c.context, c.name)).collect();
    let mut rows_sorted = rows.clone();
    table.sort_unstable();
    rows_sorted.sort_unstable();
    assert_eq!(table, rows_sorted);
    rows_sorted.dedup();
    assert_eq!(rows_sorted.len(), rows.len(), "an inventory row twice");
}

#[test]
fn every_keyword_of_the_reader_has_a_row() {
    // The keywords that `extRCModel::readRules_v1` and the section readers compare with.
    for k in [
        "OUREVERSEORDER",
        "DIAGMODEL",
        "rcStats",
        "Layer",
        "LayerCount",
        "DensityRate",
        "DensityModel",
        "Metal",
        "WIDTH",
        "DIAG_WIDTH",
        "DIAG_DIST",
        "DIST",
        "END",
    ] {
        assert!(
            CONSTRUCTS.iter().any(|c| c.name.starts_with(k)),
            "no row for {k}"
        );
    }
}

#[test]
fn codes_end_with_their_severity() {
    for c in sc_rcx_rules::codes::CODES {
        let sev = match c.code.severity().unwrap() {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        };
        assert!(
            c.explanation.ends_with(&format!("Severity: {sev}.")),
            "{}",
            c.code.as_str()
        );
    }
}

// ----- the reference flow file -----

#[test]
fn reads_sky130hd_rules() {
    // `SC_ORFS` is set by `nix develop .#synth` and `.#ref`; the default shell does not have the
    // reference flow files, so the test needs one of them.
    let Ok(root) = std::env::var("SC_ORFS") else {
        eprintln!("SC_ORFS is not set: reads_sky130hd_rules skipped (use `nix develop .#synth`)");
        return;
    };
    let path = std::path::Path::new(&root).join("flow/platforms/sky130hd/rcx_patterns.rules");
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (r, notes) = read(&data, "rcx_patterns.rules").unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(r.layer_count, 6);
    assert!(r.diag_model);
    assert_eq!(r.sections.res_over, 27);
    assert_eq!(r.sections.over, 47);
    assert_eq!(r.sections.under, 21);
    assert_eq!(r.sections.diag_under, 21);
    assert_eq!(r.sections.over_under, 4);
    // The empty tables at the end of the file are notes with their metal.
    assert!(
        notes
            .iter()
            .any(|n| n.code().as_str() == "RCX0121" && n.message.contains("metal 6 UNDER")),
        "{notes:#?}"
    );
    // Metal 1 over the substrate: the first rows of the file, in fF/um and kOhm/um.
    let t = r
        .tables
        .iter()
        .find(|t| t.metal == 1 && t.context == Context::Over { below: 0 })
        .unwrap();
    assert_eq!(t.width_um, 0.17);
    assert_eq!(t.rows[0].dist_um, 0.17);
    assert_eq!(t.rows[0].coupling, 8.61372e-05 * 1000.0);
    assert_eq!(t.rows[0].fringe, 9.44952e-06 * 1000.0);
    assert_eq!(t.rows[0].res, 0.0340853);
}

// ----- property: the reader never panics -----

mod props {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngSeed, TestRunner};

    #[derive(Debug, Clone)]
    enum Edit {
        Flip(usize, u8),
        Cut(usize),
        Insert(usize, Vec<u8>),
        Delete(usize, usize),
        Dup(usize, usize),
    }

    fn apply(mut d: Vec<u8>, e: &Edit) -> Vec<u8> {
        let n = d.len().max(1);
        match e {
            Edit::Flip(i, b) => {
                let i = i % n;
                if let Some(x) = d.get_mut(i) {
                    *x ^= b | 1;
                }
            }
            Edit::Cut(i) => d.truncate(i % n),
            Edit::Insert(i, v) => {
                let i = i % n;
                d.splice(i..i, v.iter().copied());
            }
            Edit::Delete(i, l) => {
                let i = i % n;
                let end = (i + l % 16).min(d.len());
                d.drain(i..end);
            }
            Edit::Dup(i, l) => {
                let i = i % n;
                let end = (i + l % 64).min(d.len());
                let part = d[i..end].to_vec();
                d.splice(i..i, part);
            }
        }
        d
    }

    fn edit() -> impl Strategy<Value = Edit> {
        prop_oneof![
            (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Edit::Flip(i, b)),
            any::<usize>().prop_map(Edit::Cut),
            (
                any::<usize>(),
                proptest::collection::vec(
                    prop_oneof![
                        Just(b'\n'),
                        Just(b' '),
                        Just(b'-'),
                        Just(b'9'),
                        Just(b'e'),
                        Just(b'.'),
                        any::<u8>()
                    ],
                    1..8
                )
            )
                .prop_map(|(i, v)| Edit::Insert(i, v)),
            (any::<usize>(), any::<usize>()).prop_map(|(i, l)| Edit::Delete(i, l)),
            (any::<usize>(), any::<usize>()).prop_map(|(i, l)| Edit::Dup(i, l)),
        ]
    }

    #[test]
    fn bad_input_never_panics() {
        let big = with(&format!(
            "{SMALL}Metal 2 UNDER\nWIDTH Table 1 entries: 0.14\n\nMetal 2 UNDER 3\n\
             DIST count 1 width 0.14\n0.14 1 2 3\nEND DIST\n\n\
             Metal 2 OVERUNDER\nWIDTH Table 1 entries: 0.14\n\nMetal 2 OVER 1 UNDER 3\n\
             DIST count 1 width 0.14\n0.14 1 2 3\nEND DIST\n\n\
             Metal 3 UNDER\nWIDTH Table 0 entries: \n"
        ));
        let bases = [big];
        let mut runner = TestRunner::new(Config {
            cases: 5000,
            rng_seed: RngSeed::Fixed(0x5be7_0003),
            failure_persistence: None,
            ..Config::default()
        });
        runner
            .run(
                &(0..bases.len(), proptest::collection::vec(edit(), 1..6)),
                |(b, edits)| {
                    let mut d = bases[b].clone().into_bytes();
                    for e in &edits {
                        d = apply(d, e);
                    }
                    match read(&d, "p.rules") {
                        Ok((r, _)) => {
                            // A lookup on what was read does not panic either.
                            for t in &r.tables {
                                let _ = r.lookup(t.metal, t.context, t.width_um, 0.3);
                            }
                        }
                        Err(diags) => {
                            prop_assert!(!diags.is_empty());
                            prop_assert!(diags.len() <= sc_rcx_rules::MAX_ERRORS + 1);
                            for x in &diags {
                                prop_assert!(!x.locations.is_empty());
                            }
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();
    }
}
