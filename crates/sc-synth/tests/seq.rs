//! The mapping of flops, latches and clock gates to library cells.
//!
//! Every rule is checked by simulation: the cell is evaluated from its Liberty description
//! (clock condition, clear, preset and next-state function over its pins and its state) with
//! the pins driven by the literals of the binding, and its stored value is compared with the
//! semantics of the Bit IR element over every valuation of its control nets, in every polarity.
//! The model of the cell reads the library only; the reference reads the element only.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::print_stdout,
    reason = "tests; the nets are named by their role, and the measurement prints"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use sc_api::diag::{Diagnostic, Severity};
use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeId, NodeKind, SeqId, SeqInfo, SetReset};
use sc_core::id::LibCellId;
use sc_db::library::{FnVar, Function, GateEdge};
use sc_db::{Db, DpRegionTable, LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::codes::{SYN0402, SYN0403, SYN0404, SYN0406};
use sc_synth::{
    DontUse, LowerOpts, MatchLib, SeqBinding, SeqMap, cover_demands, enumerate_priced, lower,
    map_seq,
};
use sc_word::{
    Bits, OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, VerifyOptions, WModuleId, WordIr,
};

// ---- the libraries ---------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130_inputs() -> LibInputs {
    let dir = sc_io::testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    }
}

fn libset(library: sc_db::library::Library) -> LibSet {
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| libset(build(&sky130_inputs(), "test").unwrap().library))
}

/// The library with every clock-gate cell of the falling edge.
fn falling_gates() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let mut library = build(&sky130_inputs(), "test").unwrap().library;
        for m in &mut library.masters {
            if let Some(cg) = m.seq.as_mut().and_then(|s| s.clock_gate.as_mut()) {
                cg.edge = GateEdge::Falling;
            }
        }
        libset(library)
    })
}

fn mlib(libs: &LibSet, globs: &[&str]) -> MatchLib {
    let globs: Vec<String> = globs.iter().map(|g| (*g).to_owned()).collect();
    MatchLib::new(libs, &DontUse::new(&globs).unwrap()).unwrap()
}

/// The library with the low-power cells of `sky130_fd_sc_hd` kept out, as a flow does with
/// `synth.dont_use`. `lpflow_inputisolatch_1` is smaller than any other latch.
fn full() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| without(&["*__lpflow_*"]))
}

fn without(globs: &[&str]) -> MatchLib {
    let mut all = vec!["*__lpflow_*"];
    all.extend_from_slice(globs);
    mlib(sky130(), &all)
}

fn name_of(cell: LibCellId) -> &'static str {
    &sky130().master(cell).name
}

fn short(cell: LibCellId) -> &'static str {
    name_of(cell).strip_prefix("sky130_fd_sc_hd__").unwrap()
}

/// The literal that drives the pin called `pin` of the binding.
fn pin(b: &SeqBinding, pin: &str) -> Lit {
    let m = sky130().master(b.cell);
    b.pins
        .iter()
        .find(|p| m.pins[usize::from(p.pin)].name == pin)
        .unwrap_or_else(|| panic!("{} has no bound pin {pin}", m.name))
        .lit
}

fn regions() -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

fn assert_valid(ir: &BitIr) {
    let report = sc_bit::verify(ir, &regions());
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
}

// ---- evaluation ------------------------------------------------------------------------------

type Vals = BTreeMap<u32, bool>;

fn ev(ir: &BitIr, l: Lit, vals: &Vals) -> bool {
    let n = l.node();
    let v = match ir.node_kind(n) {
        NodeKind::Const0 => false,
        NodeKind::And => {
            let [a, b] = ir.fanins(n);
            ev(ir, a, vals) && ev(ir, b, vals)
        }
        NodeKind::Xor => {
            let [a, b] = ir.fanins(n);
            ev(ir, a, vals) ^ ev(ir, b, vals)
        }
        _ => vals[&n.raw()],
    };
    v ^ l.is_compl()
}

/// The value of a Liberty function over the pin values and the stored value.
fn eval_fn(f: &Function, pins: &BTreeMap<u16, bool>, q: bool) -> bool {
    let Function::TruthTable { vars, bits } = f else {
        panic!("not a table");
    };
    let mut row = 0u32;
    for (i, v) in vars.iter().enumerate() {
        let b = match v {
            FnVar::Pin(p) => pins[p],
            FnVar::State(0) => q,
            FnVar::State(_) => panic!("state 1"),
        };
        row |= u32::from(b) << i;
    }
    bits >> row & 1 == 1
}

fn pin_values(ir: &BitIr, b: &SeqBinding, vals: &Vals) -> BTreeMap<u16, bool> {
    b.pins
        .iter()
        .map(|p| (p.pin, ev(ir, p.lit, vals)))
        .collect()
}

fn seq_cell(lib: &MatchLib, cell: LibCellId) -> sc_synth::matchlib::SeqCell {
    [lib.flops(), lib.latches(), lib.clock_gates()]
        .into_iter()
        .flatten()
        .find(|c| c.cell == cell)
        .unwrap()
        .clone()
}

// ---- flops: the reference and the model of the cell ------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Cfg {
    clk_n: bool,
    d_n: bool,
    en: Option<bool>,
    asy: Option<(bool, SetReset)>,
    syn: Option<(bool, SetReset)>,
}

struct Fix {
    ir: BitIr,
    m: BModuleId,
    seq: SeqId,
    node: NodeId,
    nets: [NodeId; 5],
}

fn lit(n: NodeId, compl: bool) -> Lit {
    Lit::new(n, compl)
}

fn make_dff(cfg: Cfg) -> Fix {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let nets: Vec<NodeId> = ["clk", "d", "en", "ar", "sr"]
        .iter()
        .map(|n| ir.add_input(m, n, 0).unwrap().node())
        .collect();
    let nets: [NodeId; 5] = nets.try_into().unwrap();
    let spec = DffSpec {
        clk: lit(nets[0], cfg.clk_n),
        d: lit(nets[1], cfg.d_n),
        en: cfg.en.map(|c| lit(nets[2], c)),
        async_ctrl: cfg.asy.map(|(c, k)| (lit(nets[3], c), k)),
        sync_ctrl: cfg.syn.map(|(c, k)| (lit(nets[4], c), k)),
    };
    let (seq, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    Fix {
        ir,
        m,
        seq,
        node: q.node(),
        nets,
    }
}

/// The value after the edge, by the semantics of the element.
fn ref_dff(ir: &BitIr, i: &SeqInfo, v0: &Vals, v1: &Vals, q: bool) -> bool {
    if let Some((a, k)) = i.async_ctrl
        && ev(ir, a, v1)
    {
        return k == SetReset::Set;
    }
    let clk = i.clk.unwrap();
    if ev(ir, clk, v0) || !ev(ir, clk, v1) {
        return q;
    }
    if let Some((s, k)) = i.sync_ctrl
        && ev(ir, s, v1)
    {
        return k == SetReset::Set;
    }
    if i.en.is_none_or(|e| ev(ir, e, v1)) {
        ev(ir, i.data, v1)
    } else {
        q
    }
}

/// The value after the edge, by the description of the cell.
fn cell_dff(lib: &MatchLib, ir: &BitIr, b: &SeqBinding, v0: &Vals, v1: &Vals, q: bool) -> bool {
    let s = seq_cell(lib, b.cell).seq;
    let (p0, p1) = (pin_values(ir, b, v0), pin_values(ir, b, v1));
    if s.clear.as_ref().is_some_and(|f| eval_fn(f, &p1, q)) {
        return false;
    }
    if s.preset.as_ref().is_some_and(|f| eval_fn(f, &p1, q)) {
        return true;
    }
    let clocked = s.clocked_on.as_ref().unwrap();
    if !eval_fn(clocked, &p0, q) && eval_fn(clocked, &p1, q) {
        eval_fn(s.next_state.as_ref().unwrap(), &p1, q)
    } else {
        q
    }
}

/// Maps the register, simulates it against the element and returns the binding. The scenarios
/// are every value of the five nets and the stored value, with the clock literal rising,
/// falling or still.
fn check_dff(lib: &MatchLib, cfg: Cfg) -> (Fix, SeqMap) {
    let mut f = make_dff(cfg);
    let before = f.ir.node_count();
    let map = map_seq(&mut f.ir, f.m, lib).unwrap_or_else(|d| panic!("{cfg:?}: {d:#?}"));
    assert_valid(&f.ir);
    assert!(f.ir.node_count() >= before);
    let info = f.ir.seq_info(f.seq);
    let b = map.binding(f.seq).unwrap();
    let clk_lit = info.clk.unwrap();
    for bits in 0..32u32 {
        let q = bits >> 4 & 1 == 1;
        for (l0, l1) in [(false, true), (false, false), (true, true), (true, false)] {
            let net = |l: bool| l ^ clk_lit.is_compl();
            let mut base = Vals::new();
            for (k, n) in f.nets.iter().enumerate().skip(1) {
                base.insert(n.raw(), bits >> (k - 1) & 1 == 1);
            }
            base.insert(f.node.raw(), q);
            let (mut v0, mut v1) = (base.clone(), base);
            v0.insert(f.nets[0].raw(), net(l0));
            v1.insert(f.nets[0].raw(), net(l1));
            let want = ref_dff(&f.ir, &info, &v0, &v1, q);
            let got = cell_dff(lib, &f.ir, b, &v0, &v1, q);
            assert_eq!(
                got,
                want,
                "{cfg:?} on {}: nets {bits:05b} clock {l0}->{l1}",
                name_of(b.cell)
            );
        }
    }
    (f, map)
}

fn all_cfgs() -> Vec<Cfg> {
    let ctl = [
        None,
        Some((false, SetReset::Reset)),
        Some((true, SetReset::Reset)),
        Some((false, SetReset::Set)),
        Some((true, SetReset::Set)),
    ];
    let mut v = Vec::new();
    for clk_n in [false, true] {
        for d_n in [false, true] {
            for en in [None, Some(false), Some(true)] {
                for asy in ctl {
                    for syn in ctl {
                        v.push(Cfg {
                            clk_n,
                            d_n,
                            en,
                            asy,
                            syn,
                        });
                    }
                }
            }
        }
    }
    v
}

const PLAIN: Cfg = Cfg {
    clk_n: false,
    d_n: false,
    en: None,
    asy: None,
    syn: None,
};

// ---- the rules -------------------------------------------------------------------------------

#[test]
fn dff_kinds_map() {
    let lib = full();
    // Plain.
    let (f, map) = check_dff(lib, PLAIN);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dfxtp_1");
    assert_eq!(pin(b, "CLK"), lit(f.nets[0], false));
    assert_eq!(pin(b, "D"), lit(f.nets[1], false));
    assert_eq!(b.pins.len(), 2);
    assert_eq!(f.ir.node_count(), 7, "a plain flop adds no logic");

    // Asynchronous reset, active low: the net drives the active-low pin as it is.
    let low = Cfg {
        asy: Some((true, SetReset::Reset)),
        ..PLAIN
    };
    let (f, map) = check_dff(lib, low);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dfrtp_1");
    assert_eq!(pin(b, "RESET_B"), lit(f.nets[3], false));
    // Active high: the pin takes the complement, the inverter.
    let high = Cfg {
        asy: Some((false, SetReset::Reset)),
        ..PLAIN
    };
    let (f, map) = check_dff(lib, high);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dfrtp_1");
    assert_eq!(pin(b, "RESET_B"), lit(f.nets[3], true));

    // Asynchronous set, active low and high.
    for (c, want) in [(true, false), (false, true)] {
        let set = Cfg {
            asy: Some((c, SetReset::Set)),
            ..PLAIN
        };
        let (f, map) = check_dff(lib, set);
        let b = map.binding(f.seq).unwrap();
        assert_eq!(short(b.cell), "dfstp_1");
        assert_eq!(pin(b, "SET_B"), lit(f.nets[3], want));
    }

    // Enable: the flop with an enable pin, active high or low.
    for c in [false, true] {
        let en = Cfg {
            en: Some(c),
            ..PLAIN
        };
        let (f, map) = check_dff(lib, en);
        let b = map.binding(f.seq).unwrap();
        assert_eq!(short(b.cell), "edfxtp_1");
        assert_eq!(pin(b, "DE"), lit(f.nets[2], c));
        assert_eq!(pin(b, "D"), lit(f.nets[1], false));
        assert_eq!(f.ir.node_count(), 7, "an enable flop adds no logic");
    }

    // Falling edge: a plain flop with an inverted clock, as there is no falling-edge flop
    // without a clear.
    let fall = Cfg {
        clk_n: true,
        ..PLAIN
    };
    let (f, map) = check_dff(lib, fall);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dfxtp_1");
    assert_eq!(pin(b, "CLK"), lit(f.nets[0], true));
    // The same with a reset: the falling-edge flop takes the net as it is.
    let fall_reset = Cfg {
        clk_n: true,
        asy: Some((true, SetReset::Reset)),
        ..PLAIN
    };
    let (f, map) = check_dff(lib, fall_reset);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dfrtn_1");
    assert_eq!(pin(b, "CLK_N"), lit(f.nets[0], false));
    assert_eq!(pin(b, "RESET_B"), lit(f.nets[3], false));
}

#[test]
fn dff_equivalence_over_all_controls() {
    let cfgs = all_cfgs();
    assert_eq!(cfgs.len(), 300);
    let libs: [(&str, MatchLib); 4] = [
        ("full", full().clone()),
        ("no enable flop", without(&["*__edfx*", "*__sedfx*"])),
        (
            "no falling edge flop",
            without(&["*__dfrtn*", "*__dfbbn*", "*__sdfrtn*", "*__sdfbbn*"]),
        ),
        (
            "only the flop with set and clear",
            without(&[
                "*__dfxtp*",
                "*__dfxbp*",
                "*__dfrtp*",
                "*__dfrtn*",
                "*__dfstp*",
                "*__dfrbp*",
                "*__dfsbp*",
                "*__edfx*",
                "*__sdf*",
                "*__sedf*",
                "*__dfbbn*",
            ]),
        ),
    ];
    for (name, lib) in &libs {
        for cfg in &cfgs {
            let _ = check_dff(lib, *cfg);
        }
        println!("{name}: {} registers equal", cfgs.len());
    }
    // The last library has one flop; every register uses it and ties what it does not need.
    let (f, map) = check_dff(
        &libs[3].1,
        Cfg {
            asy: Some((false, SetReset::Set)),
            ..PLAIN
        },
    );
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dfbbp_1");
    assert_eq!(
        pin(b, "RESET_B"),
        Lit::TRUE,
        "the unused clear is tied inactive"
    );
    assert_eq!(pin(b, "SET_B"), lit(f.nets[3], true));
}

#[test]
fn enable_without_enable_flop_uses_mux() {
    let lib = without(&["*__edfx*", "*__sedfx*"]);
    let en = Cfg {
        en: Some(false),
        ..PLAIN
    };
    let (f, map) = check_dff(&lib, en);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dfxtp_1");
    // The multiplexer is three AND nodes (two products and the sum) on the 7 nodes of the
    // module: 5 inputs, the flop and the output has no node.
    assert_eq!(f.ir.node_count(), 7 + 3);
    let d = pin(b, "D");
    assert_eq!(f.ir.node_kind(d.node()), NodeKind::And);
    // The data of the element is untouched: the reference still holds the enable.
    assert_eq!(f.ir.seq_info(f.seq).en, Some(lit(f.nets[2], false)));
    // With a synchronous set there is one more node.
    let both = Cfg {
        en: Some(true),
        syn: Some((false, SetReset::Set)),
        ..PLAIN
    };
    let (f, _) = check_dff(&lib, both);
    assert_eq!(f.ir.node_count(), 7 + 4);
}

#[test]
fn sync_reset_is_logic_before_the_flop() {
    let lib = full();
    for kind in [SetReset::Reset, SetReset::Set] {
        let cfg = Cfg {
            syn: Some((false, kind)),
            ..PLAIN
        };
        let (f, map) = check_dff(lib, cfg);
        let b = map.binding(f.seq).unwrap();
        assert_eq!(
            short(b.cell),
            "dfxtp_1",
            "no sky130 flop resets synchronously"
        );
        assert_eq!(f.ir.node_count(), 8);
        assert_eq!(f.ir.node_kind(pin(b, "D").node()), NodeKind::And);
    }
    // With an enable flop, the synchronous control also opens the enable.
    let cfg = Cfg {
        en: Some(false),
        syn: Some((false, SetReset::Reset)),
        ..PLAIN
    };
    let (f, map) = check_dff(lib, cfg);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "edfxtp_1");
    assert_eq!(f.ir.node_count(), 9);
    let sr = lit(f.nets[4], false);
    let de = pin(b, "DE");
    let mut fanins = f.ir.fanins(de.node());
    fanins.sort();
    let mut want = [lit(f.nets[2], true), sr.not()];
    want.sort();
    assert!(de.is_compl(), "an OR is the complement of an AND");
    assert_eq!(
        fanins, want,
        "the enable is ORed with the synchronous control"
    );
}

#[test]
fn dont_use_flop_is_never_chosen() {
    let lib = without(&["*__dfxtp_1"]);
    let (f, map) = check_dff(&lib, PLAIN);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_2");
    let lib = without(&["*__dfxtp*", "*__dfxbp*"]);
    let (f, map) = check_dff(&lib, PLAIN);
    // The next smallest flop that loads plain data.
    let c = short(map.binding(f.seq).unwrap().cell);
    assert!(!c.starts_with("dfxtp") && !c.starts_with("dfxbp"), "{c}");
}

#[test]
fn no_flop_is_syn0404() {
    // No flop at all.
    let lib = without(&["*__df*", "*__sdf*", "*__edf*", "*__sedf*"]);
    assert_eq!(lib.flops().len(), 0);
    let mut f = make_dff(PLAIN);
    let before = f.ir.clone();
    let errs = map_seq(&mut f.ir, f.m, &lib).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code().as_str(), "SYN0404");
    assert_eq!(errs[0].severity(), Severity::Error);
    let msg = &errs[0].message;
    assert!(
        msg.contains("module top") && msg.contains("register q"),
        "{msg}"
    );
    assert!(msg.contains("no usable flop"), "{msg}");
    assert!(
        f.ir.content_eq(&before),
        "an error leaves the Bit IR as it was"
    );

    // Flops with a clear but none with a preset: a register that sets asynchronously.
    let lib = without(&[
        "*__dfstp*",
        "*__dfsbp*",
        "*__dfbb*",
        "*__sdfst*",
        "*__sdfsb*",
        "*__sdfbb*",
    ]);
    let set = Cfg {
        asy: Some((false, SetReset::Set)),
        ..PLAIN
    };
    let mut f = make_dff(set);
    let errs = map_seq(&mut f.ir, f.m, &lib).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "SYN0404");
    assert!(
        errs[0].message.contains("asynchronously") && errs[0].message.contains("preset"),
        "{}",
        errs[0].message
    );
    // The same library maps a reset.
    let reset = Cfg {
        asy: Some((false, SetReset::Reset)),
        ..PLAIN
    };
    let _ = check_dff(&lib, reset);
    let _: Diagnostic = errs[0].clone();
    assert_eq!(SYN0404.as_str(), "SYN0404");
}

// ---- latches ---------------------------------------------------------------------------------

fn make_latch(en_n: bool, d_n: bool) -> (BitIr, BModuleId, SeqId, [NodeId; 2], NodeId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let en = ir.add_input(m, "en", 0).unwrap().node();
    let d = ir.add_input(m, "d", 0).unwrap().node();
    let (seq, q) = ir.latch(m, lit(en, en_n), lit(d, d_n), "l", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    (ir, m, seq, [en, d], q.node())
}

fn check_latch(lib: &MatchLib, en_n: bool, d_n: bool) -> (BitIr, SeqMap, SeqId, [NodeId; 2]) {
    let (mut ir, m, seq, nets, qn) = make_latch(en_n, d_n);
    let map = map_seq(&mut ir, m, lib).unwrap();
    assert_valid(&ir);
    let b = map.binding(seq).unwrap();
    let info = ir.seq_info(seq);
    let s = seq_cell(lib, b.cell).seq;
    for bits in 0..8u32 {
        let (en, d, q) = (bits & 1 == 1, bits >> 1 & 1 == 1, bits >> 2 & 1 == 1);
        let mut v = Vals::new();
        v.insert(nets[0].raw(), en);
        v.insert(nets[1].raw(), d);
        v.insert(qn.raw(), q);
        let want = if ev(&ir, info.en.unwrap(), &v) {
            ev(&ir, info.data, &v)
        } else {
            q
        };
        let p = pin_values(&ir, b, &v);
        let got = if eval_fn(s.clocked_on.as_ref().unwrap(), &p, q) {
            eval_fn(s.next_state.as_ref().unwrap(), &p, q)
        } else {
            q
        };
        assert_eq!(got, want, "latch on {} nets {bits:03b}", name_of(b.cell));
    }
    (ir, map, seq, nets)
}

#[test]
fn latch_polarity() {
    let lib = full();
    // Transparent while the net is high: the active-high latch.
    let (_, map, seq, nets) = check_latch(lib, false, false);
    let b = map.binding(seq).unwrap();
    assert_eq!(short(b.cell), "dlxtp_1");
    assert_eq!(pin(b, "GATE"), lit(nets[0], false));
    assert_eq!(map.notes.len(), 0);
    // Transparent while the net is low: the active-low latch, no inverter.
    let (_, map, seq, nets) = check_latch(lib, true, true);
    let b = map.binding(seq).unwrap();
    assert_eq!(short(b.cell), "dlxtn_1");
    assert_eq!(pin(b, "GATE_N"), lit(nets[0], false));
    assert_eq!(map.notes.len(), 0);

    // No active-low latch: the active-high one behind an inverter, and the note.
    let no_low = without(&["*__dlxtn*", "*__dlxbn*", "*__dlrtn*", "*__dlrbn*"]);
    let (_, map, seq, nets) = check_latch(&no_low, true, false);
    let b = map.binding(seq).unwrap();
    assert_eq!(short(b.cell), "dlxtp_1");
    assert_eq!(pin(b, "GATE"), lit(nets[0], true));
    assert_eq!(map.notes.len(), 1);
    let n = &map.notes[0];
    assert_eq!(n.code().as_str(), "SYN0402");
    assert_eq!(n.severity(), Severity::Note);
    assert!(
        n.message.contains("latch l")
            && n.message.contains("module top")
            && n.message.contains("low")
            && n.message.contains("active-high"),
        "{}",
        n.message
    );
    // The other way round.
    let no_high = without(&["*__dlxtp*", "*__dlxbp*", "*__dlrtp*", "*__dlrbp*"]);
    let (_, map, seq, nets) = check_latch(&no_high, false, true);
    let b = map.binding(seq).unwrap();
    assert_eq!(short(b.cell), "dlxtn_1");
    assert_eq!(pin(b, "GATE_N"), lit(nets[0], true));
    assert_eq!(map.notes[0].code().as_str(), "SYN0402");
    assert!(
        map.notes[0].message.contains("high"),
        "{}",
        map.notes[0].message
    );
    assert_eq!(SYN0402.as_str(), "SYN0402");

    // A latch with a clear is never used: the data is plain and no control is tied.
    let c = short(map.binding(seq).unwrap().cell);
    assert!(!c.contains("dlr"), "{c}");
}

#[test]
fn no_latch_is_syn0406() {
    let lib = without(&["*__dl*", "*__lpflow_inputisolatch*"]);
    assert_eq!(lib.latches().len(), 0);
    let (mut ir, m, _, _, _) = make_latch(false, false);
    let before = ir.clone();
    let errs = map_seq(&mut ir, m, &lib).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code().as_str(), "SYN0406");
    assert!(
        errs[0].message.contains("latch l") && errs[0].message.contains("module top"),
        "{}",
        errs[0].message
    );
    assert!(ir.content_eq(&before));
    assert_eq!(SYN0406.as_str(), "SYN0406");
}

// ---- clock gates -----------------------------------------------------------------------------

struct GateFix {
    ir: BitIr,
    m: BModuleId,
    seq: SeqId,
    nets: [NodeId; 3],
}

fn make_gate(clk_n: bool, en_n: bool, te: Option<bool>) -> GateFix {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap().node();
    let en = ir.add_input(m, "en", 0).unwrap().node();
    let te_n = ir.add_input(m, "te", 0).unwrap().node();
    let te_lit = te.map_or(Lit::FALSE, |c| lit(te_n, c));
    let (seq, g) = ir
        .clock_gate(m, lit(clk, clk_n), lit(en, en_n), te_lit, "g", None)
        .unwrap();
    ir.add_output(m, "g", 0, g).unwrap();
    GateFix {
        ir,
        m,
        seq,
        nets: [clk, en, te_n],
    }
}

/// `clk & latch(en | te)` by the element, and by the cell from its pin roles.
fn check_gate(lib: &MatchLib, clk_n: bool, en_n: bool, te: Option<bool>) -> (GateFix, SeqMap) {
    let mut f = make_gate(clk_n, en_n, te);
    let map = map_seq(&mut f.ir, f.m, lib).unwrap();
    assert_valid(&f.ir);
    let b = map.binding(f.seq).unwrap();
    let info = f.ir.seq_info(f.seq);
    let cg = seq_cell(lib, b.cell).seq.clock_gate.unwrap();
    assert_eq!(b.q, cg.out);
    for bits in 0..8u32 {
        let mut v = Vals::new();
        for (k, n) in f.nets.iter().enumerate() {
            v.insert(n.raw(), bits >> k & 1 == 1);
        }
        let want = ev(&f.ir, info.clk.unwrap(), &v)
            && (ev(&f.ir, info.en.unwrap(), &v) || ev(&f.ir, info.data, &v));
        let p = pin_values(&f.ir, b, &v);
        let test = cg.test_pin.is_some_and(|t| p[&t]);
        let got = p[&cg.clock] && (p[&cg.enable] || test);
        assert_eq!(got, want, "{} nets {bits:03b}", name_of(b.cell));
    }
    (f, map)
}

#[test]
fn clock_gate_maps_to_icg() {
    let lib = full();
    // The test enable is constant 0: the smallest gate, whose test pin (if any) is tied.
    for (clk_n, en_n) in [(false, false), (false, true), (true, false)] {
        let (f, map) = check_gate(lib, clk_n, en_n, None);
        let b = map.binding(f.seq).unwrap();
        assert_eq!(short(b.cell), "dlclkp_1");
        assert_eq!(pin(b, "CLK"), lit(f.nets[0], clk_n));
        assert_eq!(pin(b, "GATE"), lit(f.nets[1], en_n));
        assert_eq!(b.pins.len(), 2);
    }
    // A live test enable goes to the test pin of a gate that has one.
    for c in [false, true] {
        let (f, map) = check_gate(lib, false, false, Some(c));
        let b = map.binding(f.seq).unwrap();
        assert_eq!(short(b.cell), "sdlclkp_1");
        assert_eq!(pin(b, "SCE"), lit(f.nets[2], c));
        assert_eq!(f.ir.node_count(), 5, "no logic is added");
    }
    // A library with no gate with a test pin: the test enable is ORed to the enable.
    let plain = without(&["*__sdlclkp*"]);
    let (f, map) = check_gate(&plain, false, false, Some(false));
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "dlclkp_1");
    assert_eq!(f.ir.node_count(), 5 + 1);
    assert_eq!(f.ir.node_kind(pin(b, "GATE").node()), NodeKind::And);
    // With a test pin that is tied while the enable is not folded.
    let only_sd = without(&["*__dlclkp*"]);
    let (f, map) = check_gate(&only_sd, false, false, None);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "sdlclkp_1");
    assert_eq!(pin(b, "SCE"), Lit::FALSE, "the test pin is tied inactive");
    assert_eq!(f.ir.node_count(), 5);
}

#[test]
fn no_clock_gate_is_syn0403() {
    let lib = without(&["*__dlclkp*", "*__sdlclkp*"]);
    assert_eq!(lib.clock_gates().len(), 0);
    let mut f = make_gate(false, false, None);
    let before = f.ir.clone();
    let errs = map_seq(&mut f.ir, f.m, &lib).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code().as_str(), "SYN0403");
    assert_eq!(errs[0].severity(), Severity::Error);
    let msg = &errs[0].message;
    assert!(
        msg.contains("clock gate g") && msg.contains("module top"),
        "{msg}"
    );
    assert!(msg.contains("0 usable clock gates"), "{msg}");
    assert!(f.ir.content_eq(&before));

    // Gates of the falling edge compute the complement of the Bit IR gate: not used.
    let lib = mlib(falling_gates(), &["*__lpflow_*"]);
    assert_ne!(lib.clock_gates().len(), 0);
    let mut f = make_gate(false, false, None);
    let errs = map_seq(&mut f.ir, f.m, &lib).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "SYN0403");
    assert!(
        errs[0].message.contains(&format!(
            "{} usable clock gates, 0 of them",
            lib.clock_gates().len()
        )),
        "{}",
        errs[0].message
    );
    assert_eq!(SYN0403.as_str(), "SYN0403");
}

// ---- several elements, the cover, determinism -------------------------------------------------

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap();
}

fn reg(
    ir: &mut WordIr,
    m: WModuleId,
    name: &str,
    clk: ValueId,
    d: ValueId,
    en: Option<ValueId>,
    reset: Option<Reset>,
) -> ValueId {
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name,
                clk,
                d,
                en,
                reset,
            },
            None,
            None,
        )
        .unwrap();
    value(ir, op)
}

/// Four 8-bit registers (asynchronous reset and enable, synchronous reset, enable only,
/// plain), a 4-bit latch and a clock gate, with an adder between them.
fn design() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let en = input(&mut ir, m, "en", 1);
    let te = input(&mut ir, m, "te", 1);
    let d = input(&mut ir, m, "d", 8);
    let init = {
        let bits = Bits::from_u64(8, 0xA5).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let gate = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "g",
                clk,
                en,
                te,
            },
            None,
            None,
        )
        .unwrap();
    let gclk = value(&ir, gate);
    let a = reg(
        &mut ir,
        m,
        "a[7:0]",
        gclk,
        d,
        Some(en),
        Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: init,
        }),
    );
    let sum = {
        let op = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Add,
                    args: &[a, d],
                },
                None,
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    let b = reg(
        &mut ir,
        m,
        "b[7:0]",
        clk,
        sum,
        None,
        Some(Reset {
            kind: ResetKind::Sync,
            signal: rst,
            value: init,
        }),
    );
    let c = reg(&mut ir, m, "c[7:0]", clk, b, Some(en), None);
    let e = reg(&mut ir, m, "e[7:0]", clk, c, None, None);
    let lat = {
        let low = ir
            .add_op(
                m,
                OpSpec::Slice {
                    a: e,
                    low: 0,
                    width: 4,
                },
                None,
                None,
            )
            .unwrap();
        let dd = value(&ir, low);
        let op = ir
            .add_op(
                m,
                OpSpec::Latch {
                    name: "l[3:0]",
                    en,
                    d: dd,
                },
                None,
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    output(&mut ir, m, "e", e);
    output(&mut ir, m, "l", lat);
    ir
}

fn lowered_top() -> (BitIr, BModuleId) {
    let w = design();
    let l = lower(&w, sky130(), full(), &LowerOpts::default()).unwrap();
    let m = l
        .bit
        .modules()
        .into_iter()
        .find(|m| l.bit.module_name(*m) == "top")
        .unwrap();
    (l.bit, m)
}

#[test]
fn lowered_design_maps_and_covers() {
    let (mut ir, m) = lowered_top();
    let lib = full();
    let seqs = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| ir.node_kind(*n).is_seq())
        .count();
    assert_eq!(seqs, 4 * 8 + 4 + 1);
    let map = map_seq(&mut ir, m, lib).unwrap();
    assert_valid(&ir);
    assert_eq!(map.bindings.len(), seqs);
    assert!(
        map.bindings
            .windows(2)
            .all(|w| w[0].seq.raw() < w[1].seq.raw())
    );
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for b in &map.bindings {
        *counts.entry(short(b.cell)).or_default() += 1;
    }
    println!("cells: {counts:?}");
    println!("sequential area: {:.4} um2", map.area());
    // The asynchronous reset value 0xA5 resets four bits and sets four.
    assert_eq!(counts["dfrtp_1"], 4);
    assert_eq!(counts["dfstp_1"], 4);
    assert_eq!(counts["edfxtp_1"], 8);
    assert_eq!(counts["dlxtp_1"], 4);
    assert_eq!(counts["sdlclkp_1"], 1, "the test enable is a live input");

    // The cover implements every literal that drives a pin, so the netlist can connect it.
    let cuts = enumerate_priced(&ir, m, 6, 8, lib);
    let demands = map.demands(&ir, m);
    let cover = cover_demands(&ir, m, &cuts, lib, 2, &demands).unwrap();
    println!(
        "combinational area {:.4} um2, {} cells",
        cover.area,
        cover.gates.len()
    );
    for b in &map.bindings {
        for p in &b.pins {
            let d = cover.driver(p.lit);
            let source = matches!(
                ir.node_kind(d.node()),
                NodeKind::Const0
                    | NodeKind::Input
                    | NodeKind::Dff
                    | NodeKind::Latch
                    | NodeKind::ClockGate
            ) && !(d.is_compl() && d.node() != NodeId::new(0));
            assert!(
                source || cover.gates.iter().any(|g| g.root == d),
                "pin {} of {} is driven by {d:?}, which nothing implements",
                p.pin,
                name_of(b.cell)
            );
        }
    }
    // The pins of a mapped element are not demanded twice: the enable of a register with an
    // enable pin is not read by the cover, only the literal of the pin is.
    let cut = sc_check::comb_cut(&ir, m);
    let seq_outputs = cut
        .outputs
        .iter()
        .filter(|o| matches!(o.0, sc_check::CutPoint::Seq { .. }))
        .count();
    let pins: usize = map.bindings.iter().map(|b| b.pins.len()).sum();
    let ports = cut.outputs.len() - seq_outputs;
    assert_eq!(demands.len(), ports + pins);
}

#[test]
fn mapping_is_deterministic() {
    let run = || {
        let (mut ir, m) = lowered_top();
        let map = map_seq(&mut ir, m, full()).unwrap();
        (map, ir)
    };
    let (a, ia) = run();
    let (b, ib) = run();
    assert_eq!(a, b);
    assert!(ia.content_eq(&ib));
    // Every register of the design has its own cell and the names of the elements are kept.
    let names: Vec<String> = a
        .bindings
        .iter()
        .map(|x| ia.str(ia.seq_name(x.seq)).to_owned())
        .collect();
    assert!(names.contains(&"a[0]".to_owned()) && names.contains(&"e[7]".to_owned()));
    assert!(names.contains(&"l[3]".to_owned()) && names.contains(&"g".to_owned()));
}

#[test]
fn dont_use_cells_are_not_chosen_in_a_design() {
    let (mut ir, m) = lowered_top();
    let lib = without(&["*__edfx*", "*__dfrtp*", "*__dlclkp*"]);
    let map = map_seq(&mut ir, m, &lib).unwrap();
    for b in &map.bindings {
        let n = short(b.cell);
        assert!(
            !n.starts_with("edfx") && !n.starts_with("dfrtp") && !n.starts_with("dlclkp"),
            "{n}"
        );
    }
    assert_valid(&ir);
    let _ = (SYN0402, SYN0403, SYN0404, SYN0406);
}

#[test]
fn verify_options_are_structural() {
    // The design is a valid Word IR: the tests above rely on it.
    let w = design();
    let report = sc_word::verify(&w, &regions(), &VerifyOptions::structural(1000));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
}
