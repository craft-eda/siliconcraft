//! A clock-gating cell of the sky130 high-density library, instantiated by name in RTL and
//! lowered to a library module (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Severity;
use sc_db::{Design, LibSet};
use sc_frontend::exchange::build::ExBuilder;
use sc_frontend::lower::{LowerOptions, lower};
use sc_libbuild::{LibInputs, SourceFile, build};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

/// The sky130 high-density library as a library set, built from the fetched files.
fn sky130(dir: &std::path::Path) -> LibSet {
    let hd = sc_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&hd.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let path = dir.join("hd.sclib");
    std::fs::write(&path, &built.bytes).unwrap();
    LibSet::load("tt", &[path.display().to_string()]).unwrap()
}

/// The options of lowering.
fn opts() -> LowerOptions {
    LowerOptions {
        array_warn_bits: 4096,
        unroll_limit: 65536,
        array_marks: false,
        array_min_rows: 16,
    }
}

/// The library set, built once.
fn libs() -> &'static LibSet {
    static SET: std::sync::OnceLock<LibSet> = std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        sky130(dir.path())
    })
}

#[test]
fn library_cell_instance_lowers_to_library_module() {
    let libs = libs();
    let cell = "sky130_fd_sc_hd__dlclkp_1";
    // top: gclk = dlclkp_1(CLK = clk, GATE = en).
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("gated");
    let clk = m.input("clk", t1);
    let en = m.input("en", t1);
    let gclk = m.output("gclk", t1);
    let (rc, re, rg) = (m.refv(clk), m.refv(en), m.refv(gclk));
    m.inst_library(
        "icg",
        cell,
        &[("CLK", Some(rc)), ("GATE", Some(re)), ("GCLK", Some(rg))],
    );
    m.done();
    let ex = b.finish(&[0]);
    let l = lower(&ex, &opts(), Some(libs)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(
        l.diags.iter().all(|d| d.severity() != Severity::Error),
        "{:?}",
        l.diags
    );
    // The ops of the RTL module carry their source locations; the test compares without them.
    let mut text = String::new();
    for line in sc_word::print(&l.ir, &Design::new()).lines() {
        text.push_str(line.split_once(" loc \"").map_or(line, |(head, _)| head));
        text.push('\n');
    }
    // The supply pins of the cell are no ports; the signal pins are, in pin order. `GCLK`
    // depends on `CLK` through a combinational arc of the cell, and on `GATE` through none
    // (the enable is only checked against the clock).
    assert_eq!(
        text,
        format!(
            "sc.word 1\nlibrary \"{cell}\" {{\n  %0 = input \"CLK\" : i1\n  %1 = input \"GATE\" : i1\n  \
             %2 = output \"GCLK\" %0 : i1\n}}\nmodule \"gated\" {{\n  %0 = input \"clk\" : i1\n  \
             %1 = input \"en\" : i1\n  %2 = inst \"{cell}\" \"icg\" (%0, %1) : i1\n  \
             output \"gclk\" %2\n}}\n"
        )
    );
    let libs_flags: Vec<bool> = l.ir.modules().iter().map(|m| l.ir.is_library(*m)).collect();
    assert_eq!(libs_flags, [true, false]);
    let report = sc_word::verify(
        &l.ir,
        &Design::new().dp_regions,
        &sc_word::VerifyOptions::structural(0),
    );
    assert!(report.diags.is_empty(), "{:?}", report.diags);

    // Without the library set, the same RTL is an error: the module is undefined.
    let d = lower(&ex, &opts(), None).unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "RTL0226");
}

/// Lowers `top` with one instance `u` of `cell`, and returns the codes that the verifier finds.
fn verify_codes(
    build: impl FnOnce(&mut sc_frontend::exchange::build::ModBuilder<'_>, u32),
) -> Vec<String> {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    build(&mut m, t1);
    m.done();
    let l = lower(&b.finish(&[0]), &opts(), Some(libs())).unwrap_or_else(|d| panic!("{d:#?}"));
    let r = sc_word::verify(
        &l.ir,
        &Design::new().dp_regions,
        &sc_word::VerifyOptions::structural(0),
    );
    r.diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

#[test]
fn library_cycles_follow_the_arcs_of_the_cell() {
    // A flop in a loop, `Q -> inv -> D`: the clock-to-output arc is sequential, so no cycle.
    let codes = verify_codes(|m, t1| {
        let clk = m.input("clk", t1);
        let q = m.output("q", t1);
        let n = m.var("n", sc_frontend::exchange::model::VarKind::Wire, t1);
        let (rq, ln) = (m.refv(q), m.refv(n));
        let inv = m.unary(sc_frontend::exchange::model::UnaryOp::Not, rq);
        m.assign(ln, inv);
        let (rc, rn, rq) = (m.refv(clk), m.refv(n), m.refv(q));
        m.inst_library(
            "u",
            "sky130_fd_sc_hd__dfxtp_1",
            &[("CLK", Some(rc)), ("D", Some(rn)), ("Q", Some(rq))],
        );
    });
    assert_eq!(codes, Vec::<String>::new());
    // A latch in a loop is no cycle either: it is a sequential cell, whatever its arcs say.
    let codes = verify_codes(|m, t1| {
        let gate = m.input("gate", t1);
        let q = m.output("q", t1);
        let n = m.var("n", sc_frontend::exchange::model::VarKind::Wire, t1);
        let (rq, ln) = (m.refv(q), m.refv(n));
        let inv = m.unary(sc_frontend::exchange::model::UnaryOp::Not, rq);
        m.assign(ln, inv);
        let (rg, rn, rq) = (m.refv(gate), m.refv(n), m.refv(q));
        m.inst_library(
            "u",
            "sky130_fd_sc_hd__dlxtp_1",
            &[("GATE", Some(rg)), ("D", Some(rn)), ("Q", Some(rq))],
        );
    });
    assert_eq!(codes, Vec::<String>::new());
    // A combinational cell with its output on its input: a loop.
    let codes = verify_codes(|m, t1| {
        let q = m.output("q", t1);
        let w = m.var("w", sc_frontend::exchange::model::VarKind::Wire, t1);
        let (rw, rw2) = (m.refv(w), m.refv(w));
        m.inst_library(
            "u",
            "sky130_fd_sc_hd__inv_1",
            &[("A", Some(rw)), ("Y", Some(rw2))],
        );
        let (lq, rw3) = (m.refv(q), m.refv(w));
        m.assign(lq, rw3);
    });
    assert_eq!(codes, ["WRD0104"]);
}
