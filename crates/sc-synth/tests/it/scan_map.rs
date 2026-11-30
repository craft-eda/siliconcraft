//! Why this file is Rust: the test-ready mapping counts cells and notes on in-memory libraries (sky130 and asap7) with `MapOpts::scan`, which the netlist text cannot give.
//!
//! The test-ready mapping (`MapOpts::scan`): flops map to scan cells with the scan enable and the
//! scan in at 0, a flop without a scan cell gets a multiplexer or is left out, and the netlist
//! reads back as the plain design.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::many_single_char_names,
    reason = "tests; the fixtures are long designs"
)]

use std::collections::BTreeMap;
use std::sync::OnceLock;

use sc_api::diag::{Code, Diagnostic};
use sc_bit::{BModuleId, BitIr, DffSpec, SetReset};
use sc_core::id::ModuleId;
use sc_core::names::NameLookup;
use sc_db::{Db, Design, LibSet, MasterRef, PortDir, Txn};
use sc_kernel::Job;
use sc_synth::codes::{SYN0514, SYN1301, SYN1302, SYN1303, SYN1304, SYN1305, SYN1306, SYN1311};
use sc_synth::{
    DatapathKnobs, DontUse, LowerOpts, MapOpts, Mapped, MatchLib, NoScanTwin, ScanMap,
    check_golden, import, lower, map_design, propagate_port_constants,
};

use crate::check::{design_ir, opts};
use crate::common;

use common::fixture::{asap7_libs, cell, libs, match_lib, new_db, new_db_with};

// ---- the designs and the netlist ---------------------------------------------------------------

/// What a pin of a cell is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum On {
    Const(bool),
    Net(String),
    Open,
}

/// The cells of a design: instance name to its master name (without the library prefix) and the
/// net of each pin by pin name.
pub(crate) type Cells = BTreeMap<String, (String, BTreeMap<String, On>)>;

pub(crate) fn cells_of(d: &Design, libs: &LibSet) -> Cells {
    let mut out: Cells = BTreeMap::new();
    for i in 0..d.insts.name.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        let master = &libs.master(c).name;
        let short = master.split("__").last().unwrap_or(master).to_owned();
        out.insert(
            d.name(*d.insts.name.get(i)).to_owned(),
            (short, BTreeMap::new()),
        );
    }
    for p in 0..d.pins.inst.len() {
        if !*d.pins.alive.get(p) {
            continue;
        }
        let inst = d
            .name(*d.insts.name.get(d.pins.inst.get(p).raw()))
            .to_owned();
        let Some(entry) = out.get_mut(&inst) else {
            continue;
        };
        let pin = d.name(*d.pins.port.get(p)).to_owned();
        let on = match d.pins.net.get(p) {
            None => On::Open,
            Some(n) => {
                if let Some(v) = d.nets.constant_of(*n) {
                    On::Const(v)
                } else {
                    let name = d.name(*d.nets.name.get(n.raw()));
                    On::Net(match d.nets.bit_of(*n) {
                        Some(b) => format!("{name}[{b}]"),
                        None => name.to_owned(),
                    })
                }
            }
        };
        entry.1.insert(pin, on);
    }
    out
}

fn masters(c: &Cells, prefix: &str) -> Vec<String> {
    c.iter()
        .filter(|(n, _)| n.starts_with(prefix))
        .map(|(_, v)| v.0.clone())
        .collect()
}

/// `width` flops `q[i]` on `clk` with data `d[i]`; with `rst` an asynchronous reset to 0, with
/// `en` an enable.
pub(crate) fn register(width: u32, rst: bool, en: bool) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let rst = rst.then(|| ir.add_input(m, "rst", 0).unwrap());
    let en = en.then(|| ir.add_input(m, "en", 0).unwrap());
    let data: Vec<_> = (0..width)
        .map(|i| ir.add_input(m, "d", i).unwrap())
        .collect();
    for (i, d) in (0..width).zip(data) {
        let spec = DffSpec {
            clk,
            d,
            en,
            async_ctrl: rst.map(|r| (r, SetReset::Reset)),
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(m, spec, &format!("q[{i}]"), None).unwrap();
        ir.add_output(m, "q_o", i, q).unwrap();
    }
    ir
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "the options of `MapOpts::scan` are an `Option`; the tests pass it on"
)]
pub(crate) fn scan(twin: NoScanTwin, exclude: &[&str]) -> Option<ScanMap> {
    let exclude: Vec<String> = exclude.iter().map(|s| (*s).to_owned()).collect();
    Some(ScanMap::new(&exclude, twin).unwrap())
}

pub(crate) fn map_in(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    scan: Option<ScanMap>,
) -> Result<(Db, Mapped), Vec<Diagnostic>> {
    let mut db = new_db_with(libs);
    let mut t = db.begin();
    let opts = MapOpts {
        scan,
        ..MapOpts::default()
    };
    let out = map_design(ir, lib, libs, &opts, &mut t)?;
    let _ = t.commit("map");
    Ok((db, out))
}

fn map(ir: &BitIr, scan: Option<ScanMap>) -> (Cells, Mapped) {
    let (db, out) = map_in(ir, match_lib(), libs(), scan).unwrap_or_else(|d| panic!("{d:#?}"));
    (cells_of(&db.snapshot().design, libs()), out)
}

/// The ASAP7 library without the scan cells filtered out by the `SDF*` pattern of the corpus kit.
pub(crate) fn asap7_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| {
        let globs = ["*x1p*_ASAP7*", "*xp*_ASAP7*"].map(str::to_owned);
        MatchLib::new(asap7_libs(), &DontUse::new(&globs).unwrap()).unwrap()
    })
}

fn note<'a>(out: &'a Mapped, code: &Code) -> &'a Diagnostic {
    let found: Vec<_> = out.notes.iter().filter(|n| n.code() == code).collect();
    assert_eq!(found.len(), 1, "{:#?}", out.notes);
    found[0]
}

pub(crate) fn on(c: &Cells, inst: &str, pin: &str) -> On {
    c[inst].1[pin].clone()
}

// ---- the mapping -------------------------------------------------------------------------------

#[test]
fn scan_on_maps_every_flop_to_a_scan_cell() {
    let ir = register(4, true, false);
    let (c, out) = map(&ir, scan(NoScanTwin::Mux, &[]));
    for i in 0..4 {
        let f = format!("q_reg[{i}]");
        assert_eq!(c[&f].0, "sdfrtp_1", "{f}");
        assert_eq!(on(&c, &f, "SCE"), On::Const(false), "{f}");
        assert_eq!(on(&c, &f, "SCD"), On::Const(false), "{f}");
        assert_eq!(on(&c, &f, "D"), On::Net(format!("d[{i}]")), "{f}");
        // The reset is active low: its inverter drives the pin.
        assert!(matches!(on(&c, &f, "RESET_B"), On::Net(_)), "{f}");
    }
    assert_eq!(out.scan.mapped, 4);
    assert_eq!(
        (out.scan.mux, out.scan.excluded_user, out.scan.no_twin),
        (0, 0, 0)
    );
    assert!(c.keys().all(|n| !n.ends_with("_scanmux")), "{:?}", c.keys());
    // The area of the report includes the larger cells.
    let (_, plain) = map(&ir, None);
    assert!(out.stats.area_um2 > plain.stats.area_um2);
}

#[test]
fn an_enable_flop_maps_to_the_scan_enable_flop_when_cheaper() {
    let ir = register(2, false, true);
    let (c, out) = map(&ir, scan(NoScanTwin::Mux, &[]));
    for i in 0..2 {
        let f = format!("q_reg[{i}]");
        assert_eq!(c[&f].0, "sedfxtp_1", "{f}");
        assert_eq!(on(&c, &f, "DE"), On::Net("en".to_owned()));
        assert_eq!(on(&c, &f, "SCE"), On::Const(false));
        assert_eq!(on(&c, &f, "SCD"), On::Const(false));
    }
    assert_eq!(out.scan.mapped, 2);
    // It is the cheaper build: a scan flop with the enable as a multiplexer costs more.
    let area = |n: &str| libs().master(cell(n)).area_um2.unwrap();
    let mux = area("mux2_1");
    assert!(area("sedfxtp_1") < area("sdfxtp_1") + mux);
}

#[test]
fn a_flop_without_scan_twin_gets_a_mux_at_mapping() {
    // ASAP7: no scan flop with an asynchronous control, and no multiplexer cell, so the
    // AND-OR cell stands in for it.
    let ir = register(1, true, false);
    let (db, out) = map_in(&ir, asap7_lib(), asap7_libs(), scan(NoScanTwin::Mux, &[])).unwrap();
    let c = cells_of(&db.snapshot().design, asap7_libs());
    assert_eq!(c["q_reg[0]"].0, "DFFASRHQNx1_ASAP7_75t_R");
    let mux = &c["q_reg[0]_scanmux"];
    assert_eq!(mux.0, "AO22x1_ASAP7_75t_R");
    // The data (through the inverter of the ASAP7 flop) on one input; the select and the second
    // input at 0; the complement of the select at 1.
    let pins: BTreeMap<_, _> = mux.1.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let consts: Vec<bool> = ["A1", "A2", "B1", "B2"]
        .iter()
        .filter_map(|p| match pins[p] {
            On::Const(v) => Some(*v),
            _ => None,
        })
        .collect();
    assert_eq!(consts.len(), 3, "{pins:?}");
    assert_eq!(consts.iter().filter(|v| **v).count(), 1, "{pins:?}");
    // The flop's data pin is on the output of the multiplexer, not on `d`.
    assert_ne!(c["q_reg[0]"].1["D"], On::Net("d".to_owned()));
    assert_eq!(out.scan.mux, 1);
    assert_eq!(out.scan.mapped, 0);
    // The area of the report includes the multiplexer.
    let (_, plain) = map_in(&ir, asap7_lib(), asap7_libs(), None).unwrap();
    let ao22 = asap7_libs()
        .master(asap7_libs().cell("AO22x1_ASAP7_75t_R").unwrap())
        .area_um2
        .unwrap();
    assert!((out.stats.area_um2 - plain.stats.area_um2 - ao22).abs() < 1e-9);
    let n = note(&out, &SYN1303);
    assert_eq!(
        n.message,
        "module top: 1 flop bits took a multiplexer in front of the data pin because no scan cell has their function; the first: q_reg[0]"
    );
}

#[test]
fn a_flop_with_a_scan_twin_on_asap7_maps_to_the_scan_cell() {
    // ASAP7 `SDFH` is found by function; its output is the complement of the state.
    let ir = register(1, false, false);
    let (db, out) = map_in(&ir, asap7_lib(), asap7_libs(), scan(NoScanTwin::Mux, &[])).unwrap();
    let c = cells_of(&db.snapshot().design, asap7_libs());
    assert_eq!(c["q_reg[0]"].0, "SDFHx1_ASAP7_75t_R");
    assert_eq!(on(&c, "q_reg[0]", "SE"), On::Const(false));
    assert_eq!(on(&c, "q_reg[0]", "SI"), On::Const(false));
    assert_eq!(out.scan.mapped, 1);
}

#[test]
fn no_scan_twin_exclude_counts_the_flop() {
    let ir = register(3, true, false);
    let (db, out) = map_in(
        &ir,
        asap7_lib(),
        asap7_libs(),
        scan(NoScanTwin::Exclude, &[]),
    )
    .unwrap();
    let c = cells_of(&db.snapshot().design, asap7_libs());
    assert_eq!(masters(&c, "q_reg"), ["DFFASRHQNx1_ASAP7_75t_R"; 3]);
    assert!(c.keys().all(|n| !n.ends_with("_scanmux")));
    assert_eq!(out.scan.no_twin, 3);
    assert_eq!(out.scan.mux, 0);
    assert_eq!(
        note(&out, &SYN1302).message,
        "module top: 3 flop bits left plain because no scan cell has their function and `dft.no_scan_twin` is `exclude`; the first: q_reg[0], q_reg[1], q_reg[2]"
    );
    assert!(out.notes.iter().all(|n| *n.code() != SYN1303));
}

#[test]
fn dft_exclude_leaves_matching_flops_plain() {
    let ir = register(4, true, false);
    let (c, out) = map(&ir, scan(NoScanTwin::Mux, &["q_reg[1]", "q_reg[3]"]));
    assert_eq!(c["q_reg[0]"].0, "sdfrtp_1");
    assert_eq!(c["q_reg[2]"].0, "sdfrtp_1");
    for f in ["q_reg[1]", "q_reg[3]"] {
        assert_eq!(c[f].0, "dfrtp_1", "{f}");
        assert!(!c[f].1.contains_key("SCE"), "{f}");
    }
    assert!(c.keys().all(|n| !n.ends_with("_scanmux")));
    assert_eq!((out.scan.mapped, out.scan.excluded_user), (2, 2));
    assert_eq!(
        note(&out, &SYN1301).message,
        "module top: 2 flop bits left plain because `dft.exclude` names them; the first: q_reg[1], q_reg[3]"
    );
}

#[test]
fn a_pattern_of_dft_exclude_has_wildcards() {
    let ir = register(4, false, false);
    let (c, out) = map(&ir, scan(NoScanTwin::Mux, &["q_reg[?]"]));
    assert_eq!(masters(&c, "q_reg"), ["dfxtp_1"; 4]);
    assert_eq!(out.scan.excluded_user, 4);
}

#[test]
fn a_bad_exclude_pattern_is_syn1305() {
    let e = ScanMap::new(&["q*".to_owned(), String::new()], NoScanTwin::Mux).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code(), &SYN1305);
    assert_eq!(
        e[0].message,
        "entry 1 of `dft.exclude`, ``, is not a valid pattern: it is empty"
    );
}

#[test]
fn a_missing_multiplexer_is_syn1304() {
    // No AND-OR cell and no multiplexer: the flop with no scan cell cannot take one.
    let globs = ["*x1p*_ASAP7*", "*xp*_ASAP7*", "AO22*"].map(str::to_owned);
    let lib = MatchLib::new(asap7_libs(), &DontUse::new(&globs).unwrap()).unwrap();
    let ir = register(2, true, false);
    let e = map_in(&ir, &lib, asap7_libs(), scan(NoScanTwin::Mux, &[])).unwrap_err();
    assert_eq!(e.len(), 1, "{e:#?}");
    assert_eq!(e[0].code(), &SYN1304);
    assert_eq!(
        e[0].message,
        "module top: 2 flop bits have no scan cell and need a multiplexer, and the libraries have no usable 2-input multiplexer; the first: q_reg[0], q_reg[1]"
    );
    // The knob at exclude maps the same design.
    map_in(&ir, &lib, asap7_libs(), scan(NoScanTwin::Exclude, &[])).unwrap();
}

#[test]
fn scan_off_maps_identical_netlist() {
    // The libraries have scan cells; with no options none is chosen, and the netlist is the
    // one the options absent give, whatever the knob says elsewhere.
    // An enable flop: the scan enable flop of the libraries is the cheaper cell for it.
    let ir = register(4, false, true);
    let text = |scan| {
        let (db, _) = map_in(&ir, match_lib(), libs(), scan).unwrap();
        sc_io::verilog::write(&db.snapshot().design).unwrap()
    };
    let off = text(None);
    assert_eq!(off, {
        let mut db = new_db();
        let mut t = db.begin();
        map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap();
        let _ = t.commit("map");
        sc_io::verilog::write(&db.snapshot().design).unwrap()
    });
    assert!(!off.contains("sdf") && !off.contains("sedf"), "{off}");
    assert!(!off.contains("scanmux"));
    // And the on case is another netlist.
    assert_ne!(off, text(scan(NoScanTwin::Mux, &[])));
    let (_, out) = map_in(&ir, match_lib(), libs(), None).unwrap();
    assert_eq!(out.scan, sc_synth::ScanCounts::default());
    assert!(
        out.notes
            .iter()
            .all(|n| ![&SYN1301, &SYN1302, &SYN1303].contains(&n.code()))
    );
}

#[test]
fn the_mapping_with_scan_does_not_depend_on_the_thread_count() {
    let ir = {
        let mut ir = register(6, true, false);
        let m2 = ir.add_module("other");
        let clk = ir.add_input(m2, "clk", 0).unwrap();
        let d = ir.add_input(m2, "d", 0).unwrap();
        let (_, q) = ir
            .dff(
                m2,
                DffSpec {
                    clk,
                    d,
                    en: None,
                    async_ctrl: None,
                    sync_ctrl: None,
                },
                "r",
                None,
            )
            .unwrap();
        ir.add_output(m2, "r_o", 0, q).unwrap();
        ir
    };
    let run = || {
        let (db, out) =
            map_in(&ir, match_lib(), libs(), scan(NoScanTwin::Mux, &["r_reg"])).unwrap();
        (
            format!("{:?}", cells_of(&db.snapshot().design, libs())),
            out.notes
                .iter()
                .map(|n| n.message.clone())
                .collect::<Vec<_>>(),
        )
    };
    let a = sc_kernel::pool(1).unwrap().install(run);
    for threads in [2, 8] {
        assert_eq!(
            sc_kernel::pool(threads).unwrap().install(run),
            a,
            "{threads} threads"
        );
    }
}

// ---- the check ---------------------------------------------------------------------------------

#[test]
fn synth_check_proves_a_test_ready_netlist() {
    let ir = design_ir(false);
    let l = lower(&ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let mut bit = l.bit;
    propagate_port_constants(&mut bit, &[], &[]).unwrap();
    let registers = |scan| {
        let (db, out) = map_in(&bit, match_lib(), libs(), scan).unwrap();
        let snap = db.snapshot();
        let c = check_golden(
            &ir.golden(),
            &snap.design,
            libs(),
            match_lib(),
            DatapathKnobs::default(),
            &opts(200_000),
            &Job::default(),
        )
        .unwrap_or_else(|d| panic!("{d:#?}"));
        assert_eq!(c.unproved, 0);
        (c.registers, out.scan.mapped)
    };
    let (plain, none) = registers(None);
    let (scanned, mapped) = registers(scan(NoScanTwin::Mux, &[]));
    assert_eq!(plain, 4);
    assert_eq!(scanned, plain, "the same registers with and without scan");
    assert_eq!((none, mapped), (0, 4));
}

#[test]
fn a_scan_netlist_with_a_mux_fallback_is_proved_too() {
    let ir = register(2, true, false);
    let (db, out) = map_in(&ir, asap7_lib(), asap7_libs(), scan(NoScanTwin::Mux, &[])).unwrap();
    assert_eq!(out.scan.mux, 2);
    let snap = db.snapshot();
    let c = sc_synth::check_netlist(&ir, &snap.design, &opts(200_000), &Job::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unproved, 0, "{:?}", c.notes);
}

// ---- the import --------------------------------------------------------------------------------

fn hand(se_live: bool) -> Result<(BitIr, BModuleId), Vec<Diagnostic>> {
    let mut db = new_db();
    let mut t: Txn<'_> = db.begin();
    let m: ModuleId = t.add_module("top");
    t.set_top(Some(m)).unwrap();
    let net = |t: &mut Txn<'_>, name: &str| t.add_net(name, m).unwrap();
    let port = |t: &mut Txn<'_>, name: &str, dir, n| {
        let p = t.add_port(m, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    };
    let (clk, d, se, q) = (
        net(&mut t, "clk"),
        net(&mut t, "d"),
        net(&mut t, "se"),
        net(&mut t, "q"),
    );
    port(&mut t, "clk", PortDir::Input, clk);
    port(&mut t, "d", PortDir::Input, d);
    port(&mut t, "se", PortDir::Input, se);
    port(&mut t, "q", PortDir::Output, q);
    let zero = t.add_const_net(m, false).unwrap();
    let i = t
        .add_inst("q_reg", m, MasterRef::LibCell(cell("sdfxtp_1")))
        .unwrap();
    for (p, n) in [
        ("CLK", clk),
        ("D", d),
        ("SCD", zero),
        ("SCE", if se_live { se } else { zero }),
        ("Q", q),
    ] {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    let _ = t.commit("hand");
    let snap = db.snapshot();
    import(&snap.design, snap.design.top.unwrap(), false)
}

#[test]
fn an_imported_scan_cell_with_a_live_enable_is_still_syn0514() {
    let e = hand(true).map(|_| ()).unwrap_err();
    assert_eq!(e.len(), 1, "{e:#?}");
    assert_eq!(e[0].code(), &SYN0514);
    assert_eq!(
        e[0].message,
        "module top: the import cannot read instance q_reg of cell sky130_fd_sc_hd__sdfxtp_1: its scan enable pin SCE is not held at its inactive value 0, so the cell shifts and is no plain flop"
    );
}

#[test]
fn an_imported_scan_cell_with_its_enable_inactive_is_the_plain_flop() {
    let (ir, top) = hand(false).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(ir.module_name(top), "top");
    assert_eq!(ir.seq_count(), 1);
}

// ---- patterns that match nothing ---------------------------------------------------------------

#[test]
fn patterns_of_dft_exclude_that_match_no_flop_are_a_note() {
    let ir = register(2, false, false);
    let (c, out) = map(&ir, scan(NoScanTwin::Mux, &["q_reg[1]", "nomatch*", "zz"]));
    assert_eq!(c["q_reg[1]"].0, "dfxtp_1");
    assert_eq!(
        note(&out, &SYN1306).message,
        "2 patterns of `dft.exclude` match no flop: nomatch*, zz"
    );
    let (_, out) = map(&ir, scan(NoScanTwin::Mux, &["q_reg[1]", "zz"]));
    assert_eq!(
        note(&out, &SYN1306).message,
        "1 pattern of `dft.exclude` matches no flop: zz"
    );
    // Every pattern matched: no note. No pattern: no note.
    let (_, out) = map(&ir, scan(NoScanTwin::Mux, &["q_reg[?]"]));
    assert!(out.notes.iter().all(|n| *n.code() != SYN1306));
    let (_, out) = map(&ir, scan(NoScanTwin::Mux, &[]));
    assert!(out.notes.iter().all(|n| *n.code() != SYN1306));
}

// ---- an active-low scan enable -----------------------------------------------------------------

/// The sky130 libraries with the scan enable of `sdfxtp_1` active low: `SCE` is
/// `test_scan_enable_inverted`, and the flop takes `SCD` while it is low.
fn active_low_libs() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let file = |p: &std::path::Path| sc_libbuild::SourceFile {
            bytes: std::fs::read(p).unwrap(),
            path: p.display().to_string(),
        };
        let mut liberty = file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"));
        let text = String::from_utf8(liberty.bytes).unwrap();
        let from = text.find("cell (\"sky130_fd_sc_hd__sdfxtp_1\")").unwrap();
        let to = from
            + text[from..]
                .find("cell (\"sky130_fd_sc_hd__sdfxtp_2\")")
                .unwrap();
        let block = text[from..to]
            .replace(
                "next_state : \"(D&!SCE) | (SCD&SCE)\";",
                "next_state : \"(D&SCE) | (SCD&!SCE)\";",
            )
            .replace(
                "signal_type : \"test_scan_enable\";",
                "signal_type : \"test_scan_enable_inverted\";",
            );
        assert_ne!(block, text[from..to], "the cell text has the expected form");
        liberty.bytes = format!("{}{}{}", &text[..from], block, &text[to..]).into_bytes();
        let inputs = sc_libbuild::LibInputs {
            liberty,
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let lib = sc_db::LoadedLib {
            path: "sky130-active-low".to_owned(),
            digest: [0; 32],
            library: std::sync::Arc::new(sc_libbuild::build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

#[test]
fn an_active_low_scan_enable_ties_to_one_and_reads_as_the_plain_flop() {
    let libs = active_low_libs();
    let roles = libs
        .master(libs.cell("sky130_fd_sc_hd__sdfxtp_1").unwrap())
        .seq
        .as_ref()
        .unwrap()
        .scan
        .clone()
        .unwrap();
    assert!(!roles.enable_active_high);
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    let ir = register(2, false, false);
    let (db, out) = map_in(&ir, &lib, libs, scan(NoScanTwin::Mux, &[])).unwrap();
    let c = cells_of(&db.snapshot().design, libs);
    for f in ["q_reg[0]", "q_reg[1]"] {
        assert_eq!(c[f].0, "sdfxtp_1", "{f}");
        // The enable is active low: inactive is the constant 1. Scan in stays 0.
        assert_eq!(on(&c, f, "SCE"), On::Const(true), "{f}");
        assert_eq!(on(&c, f, "SCD"), On::Const(false), "{f}");
    }
    assert_eq!(out.scan.mapped, 2);
    // The read-back takes the cell as the plain flop: the netlist proves against the Bit IR.
    let snap = db.snapshot();
    let checked = sc_synth::check_netlist(&ir, &snap.design, &opts(200_000), &Job::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(checked.unproved, 0);
}

// ---- the clock gates -----------------------------------------------------------------------------

/// A register on the output of a clock gate (enable `en`, no test enable).
fn gated(width: u32) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let (_, gclk) = ir
        .clock_gate(m, clk, en, sc_bit::Lit::FALSE, "icg", None)
        .unwrap();
    for i in 0..width {
        let d = ir.add_input(m, "d", i).unwrap();
        let spec = DffSpec {
            clk: gclk,
            d,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(m, spec, &format!("q[{i}]"), None).unwrap();
        ir.add_output(m, "q_o", i, q).unwrap();
    }
    ir
}

#[test]
fn scan_on_maps_clock_gates_with_a_test_pin() {
    let ir = gated(2);
    let (off, out_off) = map(&ir, None);
    let gate = |c: &Cells| {
        let hit: Vec<_> = c.iter().filter(|(_, v)| v.0.contains("dlclkp")).collect();
        assert_eq!(hit.len(), 1, "{c:?}");
        (hit[0].0.clone(), hit[0].1.0.clone(), hit[0].1.1.clone())
    };
    assert_eq!(gate(&off).1, "dlclkp_1", "{off:?}");
    assert!(out_off.notes.iter().all(|n| n.code().as_str() != "SYN1311"));
    let (on_, out) = map(&ir, scan(NoScanTwin::Mux, &[]));
    let (name, master, _) = gate(&on_);
    assert!(master.starts_with("sdlclkp"), "{master}");
    // The test pin is tied to its inactive value.
    assert_eq!(on(&on_, &name, "SCE"), On::Const(false));
    assert!(
        out.notes.iter().all(|n| n.code().as_str() != "SYN1311"),
        "{:#?}",
        out.notes
    );
}

#[test]
fn scan_on_without_a_test_gate_is_a_note() {
    let ir = gated(2);
    let globs = ["*sdlclkp*"].map(str::to_owned);
    let lib = MatchLib::new(libs(), &DontUse::new(&globs).unwrap()).unwrap();
    let (db, out) = map_in(&ir, &lib, libs(), scan(NoScanTwin::Mux, &[])).unwrap();
    let c = cells_of(&db.snapshot().design, libs());
    let gates: Vec<_> = c.values().filter(|v| v.0.contains("dlclkp")).collect();
    assert_eq!(gates.len(), 1, "{c:?}");
    assert_eq!(gates[0].0, "dlclkp_1");
    let n = note(&out, &SYN1311);
    let usable = lib.clock_gates().len();
    assert_eq!(
        n.message,
        format!(
            "1 clock gate took a cell without a test pin: none of the {usable} usable clock-gate cells of the libraries (sky130) has one, so the stage `scan` cannot wire the scan enable to the gate"
        )
    );
    // Scan off: no note.
    let (_, plain) = map_in(&ir, &lib, libs(), None).unwrap();
    assert!(plain.notes.iter().all(|n| n.code() != SYN1311));
}
