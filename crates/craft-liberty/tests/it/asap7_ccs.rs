//! The 15 TT `_ccs_` Liberty files of the upstream ASAP7 repository (`nix/asap7-ccs.nix`,
//! `SC_ASAP7_CCS`) read unmodified, and carry the NLDM tables of the `_nldm_` files that the ASAP7
//! kit loads (`SC_ASAP7`). The tests skip, with a printed reason, when a variable is not set.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::PathBuf;

use craft_liberty::{self as liberty, Cell, Library, Pin, Table, TableKind};
use craft_testdata::{asap7, asap7_ccs};

/// The files of one Vt class: the group name of the file and the date stamp of the `_ccs_` and the
/// `_nldm_` file.
const GROUPS: [(&str, &str); 5] = [
    ("AO", "211120"),
    ("INVBUF", "220122"),
    ("OA", "211120"),
    ("SEQ", "220123"),
    ("SIMPLE", "211120"),
];

fn ccs_dir() -> Option<PathBuf> {
    let dir = asap7_ccs();
    if dir.is_none() {
        eprintln!("skipped: SC_ASAP7_CCS is not set (run inside nix develop)");
    }
    dir
}

fn read_file(path: &PathBuf) -> Library {
    let src = std::fs::read(path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let (lib, diags) = liberty::read(&src, &name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    let bad: Vec<String> = diags
        .iter()
        .filter(|d| {
            d.severity() == craft_api::diag::Severity::Error || d.code().as_str() == "LIB0006"
        })
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect();
    assert!(
        bad.is_empty(),
        "{name}: unknown constructs or errors: {bad:?}"
    );
    lib
}

fn same_table(a: &Table, b: &Table) -> bool {
    let nums = |v: &[craft_text::num::Num]| v.iter().map(|n| n.value.to_bits()).collect::<Vec<_>>();
    a.template == b.template
        && a.index.len() == b.index.len()
        && a.index
            .iter()
            .zip(&b.index)
            .all(|(x, y)| nums(x) == nums(y))
        && nums(&a.values) == nums(&b.values)
}

fn kind_name(kind: TableKind) -> &'static str {
    match kind {
        TableKind::CellRise => "cell_rise",
        TableKind::CellFall => "cell_fall",
        TableKind::RiseTransition => "rise_transition",
        TableKind::FallTransition => "fall_transition",
        TableKind::RiseConstraint => "rise_constraint",
        TableKind::FallConstraint => "fall_constraint",
    }
}

fn pin_caps(p: &Pin) -> [Option<u64>; 3] {
    let bits = |n: &Option<craft_text::num::Num>| n.as_ref().map(|n| n.value.to_bits());
    [
        bits(&p.capacitance),
        bits(&p.rise_capacitance),
        bits(&p.fall_capacitance),
    ]
}

/// The differences between the NLDM tables and pin capacitances of two libraries, one line each
/// naming the file, the cell, the pin, the arc and the table. Returns the lines and the number of
/// tables compared.
fn nldm_differences(file: &str, ccs: &Library, nldm: &Library) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let mut compared = 0;
    if ccs.cells.len() != nldm.cells.len() {
        out.push(format!(
            "{file}: {} cells against {}",
            ccs.cells.len(),
            nldm.cells.len()
        ));
    }
    for c in &ccs.cells {
        let Some(n) = nldm.cells.iter().find(|n| n.name == c.name) else {
            out.push(format!("{file}: cell {} is not in the NLDM file", c.name));
            continue;
        };
        compare_cell(file, c, n, &mut out, &mut compared);
    }
    (out, compared)
}

fn compare_cell(file: &str, c: &Cell, n: &Cell, out: &mut Vec<String>, compared: &mut usize) {
    let cell = &c.name;
    if c.pins.len() != n.pins.len() {
        out.push(format!(
            "{file}: cell {cell}: {} pins against {}",
            c.pins.len(),
            n.pins.len()
        ));
    }
    for p in &c.pins {
        let Some(q) = n.pins.iter().find(|q| q.name == p.name) else {
            out.push(format!(
                "{file}: cell {cell}: pin {} is not in the NLDM file",
                p.name
            ));
            continue;
        };
        if pin_caps(p) != pin_caps(q) {
            out.push(format!(
                "{file}: cell {cell}: pin {}: capacitance differs",
                p.name
            ));
        }
        *compared += 1;
        if p.timing.len() != q.timing.len() {
            out.push(format!(
                "{file}: cell {cell}: pin {}: {} timing groups against {}",
                p.name,
                p.timing.len(),
                q.timing.len()
            ));
            continue;
        }
        for (i, (a, b)) in p.timing.iter().zip(&q.timing).enumerate() {
            let arc = format!(
                "arc {i} from {:?} ({:?}, when {:?})",
                a.related_pin, a.timing_type, a.when
            );
            if (&a.related_pin, &a.timing_type, &a.timing_sense, &a.when)
                != (&b.related_pin, &b.timing_type, &b.timing_sense, &b.when)
            {
                out.push(format!(
                    "{file}: cell {cell}: pin {}: {arc}: arc attributes differ",
                    p.name
                ));
                continue;
            }
            if a.tables.len() != b.tables.len() {
                out.push(format!(
                    "{file}: cell {cell}: pin {}: {arc}: {} tables against {}",
                    p.name,
                    a.tables.len(),
                    b.tables.len()
                ));
                continue;
            }
            for ((ka, ta), (kb, tb)) in a.tables.iter().zip(&b.tables) {
                *compared += 1;
                if ka != kb || !same_table(ta, tb) {
                    out.push(format!(
                        "{file}: cell {cell}: pin {}: {arc}: table {} differs",
                        p.name,
                        kind_name(*ka)
                    ));
                }
            }
        }
    }
}

/// Every file of one class reads with no unknown construct and has the NLDM tables of its twin.
fn check_class(class: &str) {
    let Some(ccs) = ccs_dir() else { return };
    let nldm = asap7();
    let mut lines = Vec::new();
    for (group, date) in GROUPS {
        let stem = format!("asap7sc7p5t_{group}_{class}_TT");
        let c = ccs.join(format!("{stem}_ccs_{date}.lib"));
        let n = nldm.join(format!("{stem}_nldm_{date}.lib"));
        let lib_c = read_file(&c);
        let lib_n = read_file(&n);
        let vectors: usize = lib_c
            .cells
            .iter()
            .flat_map(|c| &c.pins)
            .flat_map(|p| &p.timing)
            .map(|t| {
                [&t.output_current_rise, &t.output_current_fall]
                    .into_iter()
                    .flatten()
                    .map(|o| o.vectors.len())
                    .sum::<usize>()
            })
            .sum();
        assert!(
            vectors > 0,
            "{stem}: the CCS file has no output current vectors"
        );
        let (diff, compared) = nldm_differences(&stem, &lib_c, &lib_n);
        eprintln!(
            "{stem}: {} cells, {compared} tables and pins compared, {vectors} vectors",
            lib_c.cells.len()
        );
        lines.extend(diff);
    }
    assert!(lines.is_empty(), "NLDM mismatches:\n{}", lines.join("\n"));
}

#[test]
fn rvt_files_read_and_match_nldm() {
    check_class("RVT");
}

#[test]
fn lvt_files_read_and_match_nldm() {
    check_class("LVT");
}

#[test]
fn slvt_files_read_and_match_nldm() {
    check_class("SLVT");
}

/// The comparison itself fails on a corrupt value, a dropped cell and a different arc.
#[test]
fn the_comparison_fails_on_a_difference() {
    let src = "library (l) { delay_model : table_lookup; \
        lu_table_template (t) { variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; } \
        cell (c) { pin (a) { direction : input; capacitance : 0.5; } \
          pin (z) { direction : output; timing () { related_pin : \"a\"; \
            cell_rise (t) { index_1 (\"1, 2\"); index_2 (\"1, 2\"); values (\"1, 2\", \"3, 4\"); } } } } }";
    let read = |s: &str| liberty::read(s.as_bytes(), "t.lib").unwrap().0;
    let base = read(src);
    let (diff, compared) = nldm_differences("f", &base, &base);
    assert_eq!((diff, compared), (Vec::new(), 3));
    let (diff, _) = nldm_differences(
        "f",
        &read(&src.replace("\"3, 4\"", "\"3, 4.0000001\"")),
        &base,
    );
    assert_eq!(
        diff,
        ["f: cell c: pin z: arc 0 from [\"a\"] (None, when None): table cell_rise differs"]
    );
    let (diff, _) = nldm_differences(
        "f",
        &read(&src.replace("capacitance : 0.5", "capacitance : 0.6")),
        &base,
    );
    assert_eq!(diff, ["f: cell c: pin a: capacitance differs"]);
    let (diff, _) = nldm_differences("f", &read(&src.replace("cell (c)", "cell (d)")), &base);
    assert_eq!(diff, ["f: cell d is not in the NLDM file"]);
}
