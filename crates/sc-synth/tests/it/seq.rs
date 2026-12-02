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

use sc_api::diag::Severity;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeId, NodeKind, SeqId, SeqInfo, SetReset};
use sc_core::id::LibCellId;
use sc_db::library::{FnVar, Function, GateEdge, Master, SpecialRole};
use sc_db::{Db, DpRegionTable, LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::codes::{SYN0402, SYN0403, SYN0404, SYN0406, SYN0409};
use sc_synth::{
    DFF_NODES, DontUse, GATE_NODES, LowerOpts, MatchLib, SeqBinding, SeqMap, cover_demands,
    enumerate_priced, lower, map_seq,
};
use sc_word::{Bits, OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

// ---- the libraries ---------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130_inputs() -> LibInputs {
    let dir = sc_testdata::sky130_hd();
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

/// The library with the default `synth.dont_use` (empty): the special-purpose low-power cells
/// are kept out by what the Liberty file says about them.
fn full() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| mlib(sky130(), &[]))
}

fn without(globs: &[&str]) -> MatchLib {
    mlib(sky130(), globs)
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
    /// The live nodes of the module before the mapping.
    base: usize,
    /// The rows of the Bit IR before the mapping, dead or alive.
    rows: u32,
}

/// The live nodes that the mapping added to the module of `f`.
fn added(f: &Fix) -> usize {
    f.ir.nodes_of(f.m).len() - f.base
}

/// The inputs of the long path that the fixtures add to their module.
const DEEP: usize = 64;

/// An output that is an AND of `DEEP` inputs in a chain: the longest path of the module, far
/// longer than the data path of any build of a register, so the area decides.
fn deep_path(ir: &mut BitIr, m: BModuleId) -> Lit {
    let mut l = ir.add_input(m, "x0", 0).unwrap();
    for i in 1..DEEP {
        let x = ir.add_input(m, &format!("x{i}"), 0).unwrap();
        l = ir.and(m, l, x, None).unwrap();
    }
    ir.add_output(m, "deep", 0, l).unwrap();
    l
}

fn lit(n: NodeId, compl: bool) -> Lit {
    Lit::new(n, compl)
}

fn make_dff(cfg: Cfg) -> Fix {
    make_dff_through(cfg, None)
}

/// As [`make_dff`]; with `through` net 1 (the data) or net 2 (the enable) is the AND with the
/// long path, so the register is on the longest path of the module. Such a fixture is mapped,
/// not simulated.
fn make_dff_through(cfg: Cfg, through: Option<usize>) -> Fix {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let nets: Vec<NodeId> = ["clk", "d", "en", "ar", "sr"]
        .iter()
        .map(|n| ir.add_input(m, n, 0).unwrap().node())
        .collect();
    let nets: [NodeId; 5] = nets.try_into().unwrap();
    let deep = deep_path(&mut ir, m);
    let net = |ir: &mut BitIr, i: usize, c: bool| {
        let l = lit(nets[i], c);
        if through == Some(i) {
            ir.and(m, l, deep, None).unwrap()
        } else {
            l
        }
    };
    let spec = DffSpec {
        clk: lit(nets[0], cfg.clk_n),
        d: net(&mut ir, 1, cfg.d_n),
        en: cfg.en.map(|c| net(&mut ir, 2, c)),
        async_ctrl: cfg.asy.map(|(c, k)| (lit(nets[3], c), k)),
        sync_ctrl: cfg.syn.map(|(c, k)| (lit(nets[4], c), k)),
    };
    let (seq, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    let base = ir.nodes_of(m).len();
    let rows = ir.node_count();
    Fix {
        ir,
        m,
        seq,
        node: q.node(),
        nets,
        base,
        rows,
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
    check_fix(lib, make_dff(cfg), &format!("{cfg:?}"))
}

/// As [`check_dff`], for any fixture whose controls read its five nets.
fn check_fix(lib: &MatchLib, mut f: Fix, cfg: &str) -> (Fix, SeqMap) {
    let map = map_seq(&mut f.ir, f.m, lib).unwrap_or_else(|d| panic!("{cfg}: {d:#?}"));
    assert_valid(&f.ir);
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
                "{cfg} on {}: nets {bits:05b} clock {l0}->{l1}",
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
    assert_eq!(added(&f), 0, "a plain flop adds no logic");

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

    // Enable, active high: the flop with an enable pin.
    let en = Cfg {
        en: Some(false),
        ..PLAIN
    };
    let (f, map) = check_dff(lib, en);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "edfxtp_1");
    assert_eq!(pin(b, "DE"), lit(f.nets[2], false));
    assert_eq!(pin(b, "D"), lit(f.nets[1], false));
    assert_eq!(added(&f), 0, "an enable flop adds no logic");
    // Enable, active low: the enable pin would need an inverter, which costs more than the
    // multiplexer (its select takes either polarity), so the plain flop and the multiplexer win.
    let low = Cfg {
        en: Some(true),
        ..PLAIN
    };
    let (f, map) = check_dff(lib, low);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_1");
    assert_eq!(added(&f), 3);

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
fn asap7_flops_store_the_complement_of_their_data() {
    // Every ASAP7 flop has `next_state : "!D"`: the D pin takes the complement of the data, and
    // the simulation of the cell function against the register checks the polarity.
    let lib = crate::common::fixture::asap7_match_lib();
    let name = |c: LibCellId| crate::common::fixture::asap7_libs().master(c).name.as_str();
    for cfg in all_cfgs() {
        let (f, map) = check_dff(lib, cfg);
        let b = map.binding(f.seq).unwrap();
        assert!(name(b.cell).starts_with("DFF"), "{cfg:?}: {}", name(b.cell));
    }
    let (f, map) = check_dff(lib, PLAIN);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(name(b.cell), "DFFHQNx1_ASAP7_75t_R");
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
    let mut widest = 0;
    for (name, lib) in &libs {
        for cfg in &cfgs {
            let (f, _) = check_dff(lib, *cfg);
            // Every build makes its logic, and the builds that lose are removed again: the
            // rows count both.
            widest = widest.max(f.ir.node_count() - f.rows);
        }
        println!("{name}: {} registers equal", cfgs.len());
    }
    // An enable and a synchronous control seen as they are: the multiplexer, the control on
    // the data in two places and the OR on the enable. The view of a control under the enable
    // adds one more, up to `DFF_NODES` (`a_control_under_the_enable_has_its_own_view`).
    assert_eq!(widest, 6);
    assert!(widest <= DFF_NODES);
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
    assert_eq!(added(&f), 3);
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
    assert_eq!(added(&f), 4);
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
        assert_eq!(added(&f), 1);
        assert_eq!(f.ir.node_kind(pin(b, "D").node()), NodeKind::And);
    }
    // With an enable flop, the synchronous control also opens the enable. Flops with an enable
    // pin are made cheap, because `en | s` costs a gate that the plain flop does not need.
    let cfg = Cfg {
        en: Some(false),
        syn: Some((false, SetReset::Reset)),
        ..PLAIN
    };
    let (f, map) = check_dff(&mlib(cheap_enable(), &[]), cfg);
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "edfxtp_1");
    assert_eq!(added(&f), 2);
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
    assert_eq!(*errs[0].code(), SYN0404);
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
    assert_eq!(*errs[0].code(), SYN0404);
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
    assert_eq!(*n.code(), SYN0402);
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
    assert_eq!(*map.notes[0].code(), SYN0402);
    assert!(
        map.notes[0].message.contains("high"),
        "{}",
        map.notes[0].message
    );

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
    assert_eq!(*errs[0].code(), SYN0406);
    assert!(
        errs[0].message.contains("latch l") && errs[0].message.contains("module top"),
        "{}",
        errs[0].message
    );
    assert!(ir.content_eq(&before));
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
    assert_eq!(
        f.ir.node_count(),
        5 + GATE_NODES,
        "the OR of the test enable"
    );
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
    assert_eq!(*errs[0].code(), SYN0403);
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
    assert_eq!(*errs[0].code(), SYN0403);
    assert!(
        errs[0].message.contains(&format!(
            "{} usable clock gates, 0 of them",
            lib.clock_gates().len()
        )),
        "{}",
        errs[0].message
    );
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
                OpSpec::Extract {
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
    assert!(
        cover
            .gates
            .iter()
            .all(|g| !name_of(g.cell).contains("__lpflow_")),
        "the cover uses no low-power cell"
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
}

// ---- the price of the enable, the second clock, shared logic ------------------------------------

/// The sky130 library with `edit` applied to every cell.
fn edited(edit: impl Fn(&mut Master)) -> LibSet {
    let mut library = build(&sky130_inputs(), "test").unwrap().library;
    library.masters.iter_mut().for_each(edit);
    libset(library)
}

/// The sky130 library with the flops that have an enable pin at half their area.
fn cheap_enable() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        edited(|m| {
            if m.name.contains("edfx") {
                m.area_um2 = m.area_um2.map(|a| a / 2.0);
            }
        })
    })
}

fn area_of(name: &str) -> f64 {
    let libs = sky130();
    let id = libs.cell(&format!("sky130_fd_sc_hd__{name}")).unwrap();
    libs.master(id).area_um2.unwrap()
}

#[test]
fn enable_flop_or_multiplexer_by_price() {
    let en = Cfg {
        en: Some(false),
        ..PLAIN
    };
    // sky130: the flop with an enable pin is cheaper than a plain flop and the multiplexer.
    assert!(area_of("edfxtp_1") < area_of("dfxtp_1") + area_of("mux2_1"));
    let (f, map) = check_dff(full(), en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "edfxtp_1");
    assert_eq!(added(&f), 0);

    // Make the flops with an enable pin twice as large: the plain flop and the multiplexer win.
    let pricey = edited(|m| {
        if m.name.contains("edfx") {
            m.area_um2 = m.area_um2.map(|a| a * 2.0);
        }
    });
    let lib = mlib(&pricey, &[]);
    assert!(2.0 * area_of("edfxtp_1") > area_of("dfxtp_1") + area_of("mux2_1"));
    let (f, map) = check_dff(&lib, en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_1");
    assert_eq!(added(&f), 3, "the multiplexer is three nodes");
    // The break-even is the price of the multiplexer, not a rule: at 1.03 times the flop with
    // an enable pin is still cheaper than the plain flop and the multiplexer would be.
    let near = edited(|m| {
        if m.name.contains("edfx") {
            m.area_um2 = m.area_um2.map(|a| a * 1.03);
        }
    });
    let (f, map) = check_dff(&mlib(&near, &[]), en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "edfxtp_1");
    assert_eq!(added(&f), 0);
}

#[test]
fn flops_with_a_second_clock_are_refused() {
    // Give the smallest flop a second clock condition: it is never chosen, there is no guess
    // of one edge.
    let two_stage = edited(|m| {
        if m.name == "sky130_fd_sc_hd__dfxtp_1" {
            let s = m.seq.as_mut().unwrap();
            s.clocked_on_also = s.clocked_on.clone();
        }
    });
    let lib = mlib(&two_stage, &[]);
    let (f, map) = check_dff(&lib, PLAIN);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_2");
    // With every flop of that kind, the register has no cell.
    let all = edited(|m| {
        if let Some(s) = m.seq.as_mut() {
            s.clocked_on_also = s.clocked_on.clone();
        }
    });
    let lib = mlib(&all, &[]);
    let mut f = make_dff(PLAIN);
    let errs = map_seq(&mut f.ir, f.m, &lib).unwrap_err();
    assert_eq!(*errs[0].code(), SYN0404);
    assert!(
        errs[0].message.contains("no usable flop"),
        "{}",
        errs[0].message
    );
}

/// A 32-bit register with an enable and a synchronous reset to 0.
fn wide_register() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 32);
    let zero = {
        let bits = Bits::from_u64(32, 0).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let r = reg(
        &mut ir,
        m,
        "r[31:0]",
        clk,
        d,
        Some(en),
        Some(Reset {
            kind: ResetKind::Sync,
            signal: rst,
            value: zero,
        }),
    );
    output(&mut ir, m, "r", r);
    ir
}

#[test]
fn enable_or_reset_is_built_once_per_register() {
    let lowered = |lib: &MatchLib| {
        let opts = LowerOpts {
            carriers: Some(sc_synth::Carriers::all()),
            ..LowerOpts::default()
        };
        let l = lower(&wide_register(), sky130(), lib, &opts).unwrap();
        let m = l.bit.modules()[0];
        (l.bit, m)
    };
    // The flop with an enable pin: one AND per bit forces the data, and `en | rst` is one
    // node for the 32 bits, not 32.
    let cheap = mlib(cheap_enable(), &[]);
    let (mut ir, m) = lowered(&cheap);
    let before = ir.nodes_of(m).len();
    let map = map_seq(&mut ir, m, &cheap).unwrap();
    assert_eq!(map.bindings.len(), 32);
    assert_eq!(ir.nodes_of(m).len() - before, 32 + 1);
    let enables: std::collections::BTreeSet<Lit> =
        map.bindings.iter().map(|b| pin(b, "DE")).collect();
    assert_eq!(enables.len(), 1, "every bit has the same enable literal");
    // Without the flop with an enable pin: the multiplexer and the reset of each bit are
    // their own nodes, four per bit, and the sums stay inside the budget.
    let plain = without(&["*__edfx*", "*__sedfx*"]);
    let (mut ir, m) = lowered(&plain);
    let before = ir.nodes_of(m).len();
    let _ = map_seq(&mut ir, m, &plain).unwrap();
    assert_eq!(ir.nodes_of(m).len() - before, 32 * 4);
}

// ---- special-purpose cells -------------------------------------------------------------------

#[test]
fn default_library_maps_latches_to_a_plain_latch() {
    // The smallest latch of sky130 is a low-power isolation latch: the Liberty file marks it
    // always-on with a backup supply pin, and the default `synth.dont_use` is empty.
    let libs = sky130();
    let iso = libs
        .cell("sky130_fd_sc_hd__lpflow_inputisolatch_1")
        .unwrap();
    assert!(libs.master(iso).area_um2.unwrap() < area_of("dlxtp_1"));
    assert_ne!(libs.master(iso).special.len(), 0);
    let (_, map, seq, _) = check_latch(full(), false, false);
    assert_eq!(short(map.binding(seq).unwrap().cell), "dlxtp_1");
}

#[test]
fn default_library_has_no_special_purpose_cells() {
    let libs = sky130();
    let none = DontUse::none();
    let mut special = 0;
    for i in 0..libs.cell_count() {
        let id = LibCellId::new(i);
        let m = libs.master(id);
        if !m.special.is_empty() {
            special += 1;
            assert!(m.name.contains("__lpflow_"), "{}", m.name);
            assert_eq!(
                sc_synth::matchlib::unusable_reason(m, &none),
                Some(sc_synth::Reason::Special),
                "{}",
                m.name
            );
        }
    }
    // 33 of the 34 low-power cells say what they are; the bleeder says nothing and is no
    // gate, flop or latch, so no index below holds it.
    assert_eq!(special, 33);
    let lib = full();
    let lp = |c: LibCellId| name_of(c).contains("__lpflow_");
    assert!(!lp(lib.inverter().0));
    for c in lib.matchable() {
        assert!(!lp(c), "{}", name_of(c));
    }
    for c in lib
        .flops()
        .iter()
        .chain(lib.latches())
        .chain(lib.clock_gates())
    {
        assert!(!lp(c.cell), "{}", name_of(c.cell));
    }
    assert!(lib.tristates().iter().all(|t| !lp(t.cell)));
    assert!(lib.ties().iter().all(|t| !lp(t.cell)));
    // The functions of the cover: the inverter, the 2-input AND, and every 2-input function.
    for f in 0..16u64 {
        for m in lib.matches(f, 2) {
            assert!(!lp(m.cell), "{}", name_of(m.cell));
        }
    }
    let and2 = lib.matches(0b1000, 2);
    assert_ne!(and2.len(), 0);

    // The test can fail: with the special purposes forgotten, the low-power cells are used.
    let forgotten = edited(|m| m.special.clear());
    let lib = mlib(&forgotten, &[]);
    assert!(lib.matchable().into_iter().any(lp));
    assert!(lib.latches().iter().any(|c| lp(c.cell)));
}

#[test]
fn every_special_role_keeps_a_cell_out() {
    let roles = [
        SpecialRole::Isolation,
        SpecialRole::ClockIsolation,
        SpecialRole::LevelShifter(Some("HL".to_owned())),
        SpecialRole::AlwaysOn,
        SpecialRole::Retention(None),
        SpecialRole::Switch("coarse_grain".to_owned()),
        SpecialRole::BackupSupply,
    ];
    for role in roles {
        let libs = edited(|m| {
            if m.name == "sky130_fd_sc_hd__dfxtp_1" {
                m.special = vec![role.clone()];
            }
        });
        let lib = mlib(&libs, &[]);
        assert!(
            lib.flops()
                .iter()
                .all(|c| libs.master(c.cell).name != "sky130_fd_sc_hd__dfxtp_1"),
            "{role:?}"
        );
        let (f, map) = check_dff(&lib, PLAIN);
        assert_eq!(
            short(map.binding(f.seq).unwrap().cell),
            "dfxtp_2",
            "{role:?}"
        );
        // A cell the RTL instantiates stays, with the note.
        let id = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
        let note = DontUse::none()
            .fixed_cell_note(libs.master(id), "u_flop")
            .unwrap();
        assert_eq!(*note.code(), sc_synth::codes::SYN0305);
        assert!(note.message.contains("special-purpose"), "{}", note.message);
    }
}

// ---- the node budget, the OR of the enable --------------------------------------------------

#[test]
fn a_nearly_full_ir_is_refused_before_any_edit() {
    // A register with an enable and a synchronous control on a plain flop: the worst case is
    // `DFF_NODES` new nodes.
    let cfg = Cfg {
        en: Some(true),
        syn: Some((false, SetReset::Reset)),
        ..PLAIN
    };
    let lib = full();
    let mut f = make_dff(cfg);
    let before = f.ir.clone();
    let count = f.ir.node_count();
    let errs = sc_synth::map_seq_within(&mut f.ir, f.m, lib, count + DFF_NODES - 1).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(*errs[0].code(), sc_bit::BIT0002);
    assert!(
        errs[0]
            .message
            .contains(&format!("up to {DFF_NODES} more nodes"))
            && errs[0].message.contains(&format!("it has {count}")),
        "{}",
        errs[0].message
    );
    assert!(f.ir.content_eq(&before), "the Bit IR is as it was");
    // One more node of room and the same call maps, adding at most the budget.
    let map = sc_synth::map_seq_within(&mut f.ir, f.m, lib, count + DFF_NODES).unwrap();
    assert_eq!(map.bindings.len(), 1);
    assert!(f.ir.node_count() <= count + DFF_NODES);
    assert!(!f.ir.content_eq(&before));
}

#[test]
fn the_enable_or_is_charged_only_with_an_enable() {
    // Flops with an enable pin are cheaper than the plain flop. A register with a synchronous
    // reset and no enable has nothing to OR the reset with, so the enable pin is tied active
    // and the cheap flop wins; with an enable the OR is charged and the plain flop wins.
    let cheap = edited(|m| {
        if m.name.contains("edfx") {
            m.area_um2 = Some(19.9);
        }
    });
    let lib = mlib(&cheap, &[]);
    let no_en = Cfg {
        syn: Some((false, SetReset::Reset)),
        ..PLAIN
    };
    let (f, map) = check_dff(&lib, no_en);
    let b = map.binding(f.seq).unwrap();
    assert!(short(b.cell).starts_with("edfx"), "{}", short(b.cell));
    assert_eq!(pin(b, "DE"), Lit::TRUE);
    assert_eq!(added(&f), 1, "only the forced data");
    // The same register with a synchronous reset and an enable pays for the OR: the plain
    // flop and its multiplexer cost 20.02 + 11.26, the flop with an enable pin 28.0 + 3.75.
    let slower = edited(|m| {
        if m.name.contains("edfx") {
            m.area_um2 = Some(28.0);
        }
    });
    let en = Cfg {
        en: Some(false),
        ..no_en
    };
    let (f, map) = check_dff(&mlib(&slower, &[]), en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_1");
}

#[test]
fn sky130_delay_estimate() {
    // The numbers of the technology mapping page, from the Liberty data.
    let lib = full();
    let d = lib.delays();
    assert!((d.level_ps - 121.2).abs() < 0.1, "{}", d.level_ps);
    assert!((d.mux_ps - 411.6).abs() < 0.1, "{}", d.mux_ps);
    let setup = |cell: &str, pin: &str| {
        let c = lib
            .flops()
            .iter()
            .find(|c| name_of(c.cell).ends_with(cell))
            .unwrap();
        let m = sky130().master(c.cell);
        let p = m.pins.iter().position(|p| p.name == pin).unwrap();
        c.setup(u16::try_from(p).unwrap())
    };
    assert!((setup("dfxtp_1", "D") - 115.3).abs() < 0.1);
    assert!((setup("edfxtp_1", "D") - 251.4).abs() < 0.1);
    assert!((setup("edfxtp_1", "DE") - 276.9).abs() < 0.1);
    // A multiplexer is slower than a level, and the clock has no setup time.
    assert!(d.mux_ps > d.level_ps);
    assert_eq!(setup("dfxtp_1", "CLK"), 0.0);
}

#[test]
fn equal_areas_keep_the_tie_break_of_the_area() {
    // Two plain flops of equal area: the one with the shorter setup time wins on area (its
    // delay breaks the tie), and the delay does not choose again.
    let equal = edited(|m| {
        if m.name.ends_with("dfxtp_2") || m.name.ends_with("dfxtp_4") {
            m.area_um2 = Some(19.0);
        }
    });
    let lib = mlib(&equal, &[]);
    let en = Cfg {
        en: Some(true),
        ..PLAIN
    };
    let (f, map) = check_dff(&lib, en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_4");
    assert_eq!(map.builds.by_delay, 0);
}

// ---- matching by function, the views and the choice by delay ---------------------------------

/// A register whose synchronous reset is `x & en`, with `x` on net 4: a reset under the
/// enable as the lowering builds it. The nets are clk, d, en, an unused one and x.
fn make_gated() -> Fix {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let nets: Vec<NodeId> = ["clk", "d", "en", "ar", "x"]
        .iter()
        .map(|n| ir.add_input(m, n, 0).unwrap().node())
        .collect();
    let nets: [NodeId; 5] = nets.try_into().unwrap();
    let s = ir
        .and(m, lit(nets[4], false), lit(nets[2], false), None)
        .unwrap();
    let spec = DffSpec {
        clk: lit(nets[0], false),
        d: lit(nets[1], false),
        en: Some(lit(nets[2], false)),
        async_ctrl: None,
        sync_ctrl: Some((s, SetReset::Reset)),
    };
    let (seq, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    deep_path(&mut ir, m);
    let base = ir.nodes_of(m).len();
    let rows = ir.node_count();
    Fix {
        ir,
        m,
        seq,
        node: q.node(),
        nets,
        base,
        rows,
    }
}

/// The sky130 library in which the four-pin flop `dfbbp_1` has no clear and preset and the
/// next state `RESET_B ? (SET_B ? D : 0) : Q` (`en_first`) or `!SET_B ? 0 : (RESET_B ? D : Q)`:
/// an enable on `RESET_B` and an active-low synchronous reset on `SET_B`, at a small area. The
/// pins keep their names, so only the function tells what they do.
fn sync_reset_flop(en_first: bool) -> LibSet {
    edited(|m| {
        if m.name != "sky130_fd_sc_hd__dfbbp_1" {
            return;
        }
        let pin =
            |n: &str| u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
        let (d, e, r) = (pin("D"), pin("RESET_B"), pin("SET_B"));
        let vars = vec![FnVar::Pin(d), FnVar::Pin(e), FnVar::Pin(r), FnVar::State(0)];
        let mut bits = 0u64;
        for row in 0..16u64 {
            let (dv, ev, rv, q) = (row & 1 == 1, row & 2 == 2, row & 4 == 4, row & 8 == 8);
            let next = if en_first {
                if ev { rv && dv } else { q }
            } else if !rv {
                false
            } else if ev {
                dv
            } else {
                q
            };
            bits |= u64::from(next) << row;
        }
        m.area_um2 = Some(15.0);
        let s = m.seq.as_mut().unwrap();
        s.next_state = Some(Function::TruthTable { vars, bits });
        s.clear = None;
        s.preset = None;
    })
}

#[test]
fn a_synchronous_reset_flop_is_found_by_its_function() {
    for en_first in [false, true] {
        let lib = mlib(&sync_reset_flop(en_first), &[]);
        // A register with an enable and a synchronous reset that wins over the enable.
        let cfg = Cfg {
            en: Some(false),
            syn: Some((false, SetReset::Reset)),
            ..PLAIN
        };
        let (f, map) = check_dff(&lib, cfg);
        let b = map.binding(f.seq).unwrap();
        assert_eq!(short(b.cell), "dfbbp_1", "en_first {en_first}");
        assert_eq!(pin(b, "D"), lit(f.nets[1], false));
        // The reset pin is active low: it takes the complement of the reset net.
        assert_eq!(pin(b, "SET_B"), lit(f.nets[4], true));
        if en_first {
            // The cell lets the enable win, so the reset opens the enable: `en | sr`.
            let de = pin(b, "RESET_B");
            assert!(de.is_compl());
            let mut fanins = f.ir.fanins(de.node());
            fanins.sort();
            let mut want = [lit(f.nets[2], true), lit(f.nets[4], true)];
            want.sort();
            assert_eq!(fanins, want);
            assert_eq!(map.builds.sync_pin, 1);
        } else {
            assert_eq!(pin(b, "RESET_B"), lit(f.nets[2], false));
            assert_eq!(added(&f), 0, "the cell has both controls");
        }
        assert_eq!((map.builds.enable_pin, map.builds.sync_pin), (1, 1));
        // A synchronous set does not fit a reset pin: the set goes into the data.
        let set = Cfg {
            syn: Some((false, SetReset::Set)),
            ..cfg
        };
        let (f, map) = check_dff(&lib, set);
        assert_eq!(map.builds.sync_data, 1);
        assert_eq!(map.builds.sync_pin, 0);
        let _ = f;
    }
}

#[test]
fn a_control_under_the_enable_has_its_own_view() {
    // The reset `x & en` acts under the enable. A flop that lets the enable win takes `x`
    // on its reset pin; one that lets the reset win takes `x & en` itself.
    for en_first in [true, false] {
        let lib = mlib(&sync_reset_flop(en_first), &[]);
        let (f, map) = check_fix(&lib, make_gated(), "gated");
        let b = map.binding(f.seq).unwrap();
        assert_eq!(short(b.cell), "dfbbp_1");
        assert_eq!(pin(b, "RESET_B"), lit(f.nets[2], false));
        let want = if en_first {
            lit(f.nets[4], true)
        } else {
            f.ir.seq_info(f.seq).sync_ctrl.unwrap().0.not()
        };
        assert_eq!(pin(b, "SET_B"), want, "en_first {en_first}");
        assert_eq!(added(&f), 0, "no logic: both controls on pins");
    }
    // In sky130 there is no synchronous reset flop: the reset goes into the data. With the
    // flops that have an enable pin at half their area, the view of the reset under the enable
    // needs no OR on the enable pin: `x` forces the data.
    let (f, map) = check_fix(&mlib(cheap_enable(), &[]), make_gated(), "gated");
    let b = map.binding(f.seq).unwrap();
    assert_eq!(short(b.cell), "edfxtp_1");
    assert_eq!(pin(b, "DE"), lit(f.nets[2], false));
    let dp = pin(b, "D");
    let mut fanins = f.ir.fanins(dp.node());
    fanins.sort();
    let mut want = [lit(f.nets[1], false), lit(f.nets[4], true)];
    want.sort();
    assert_eq!(fanins, want);
    assert_eq!(added(&f), 1);
    // Every build is made before the choice, the two views of the register included: the
    // budget is reached exactly.
    assert_eq!(f.ir.node_count() - f.rows, DFF_NODES);
}

#[test]
fn the_delay_of_the_data_path_decides_on_the_longest_path() {
    let en = Cfg {
        en: Some(false),
        ..PLAIN
    };
    // The flop with an enable pin made larger than the plain flop and the multiplexer: off the
    // longest path the area wins, on it the delay (the multiplexer is on the data path of the
    // plain flop and inside the flop with an enable pin).
    let pricey = edited(|m| {
        if m.name.contains("edfx") {
            m.area_um2 = Some(if m.name.ends_with("edfxtp_1") {
                40.0
            } else {
                45.0
            });
        }
    });
    let lib = mlib(&pricey, &[]);
    let (f, map) = check_dff(&lib, en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_1");
    assert_eq!(map.builds.by_delay, 0);
    let mut f = make_dff_through(en, Some(1));
    let map = map_seq(&mut f.ir, f.m, &lib).unwrap();
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "edfxtp_1");
    assert_eq!((map.builds.enable_pin, map.builds.by_delay), (1, 1));
    // The other way: the flop with an enable pin is the smaller one, but its enable pin needs
    // ten times its setup time. With the enable on the longest path the plain flop and the
    // multiplexer win by delay; with the data on it the enable flop still wins.
    let slow_enable = edited(|m| {
        if !m.name.contains("edfx") {
            return;
        }
        m.area_um2 = Some(if m.name.ends_with("edfxtp_1") {
            19.0
        } else {
            25.0
        });
        let de = m.pins.iter().position(|p| p.name == "DE").unwrap();
        for a in &mut m.arcs {
            if usize::from(a.to) == de {
                let t = std::sync::Arc::make_mut(&mut a.tables);
                for tab in [&mut t.rise_constraint, &mut t.fall_constraint]
                    .into_iter()
                    .flatten()
                {
                    tab.values.iter_mut().for_each(|v| *v *= 10.0);
                }
            }
        }
    });
    let lib = mlib(&slow_enable, &[]);
    let (f, map) = check_dff(&lib, en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "edfxtp_1");
    let mut f = make_dff_through(en, Some(2));
    let map = map_seq(&mut f.ir, f.m, &lib).unwrap();
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_1");
    assert_eq!((map.builds.enable_data, map.builds.by_delay), (1, 1));
    let mut f = make_dff_through(en, Some(1));
    let map = map_seq(&mut f.ir, f.m, &lib).unwrap();
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "edfxtp_1");
    assert_eq!(map.builds.by_delay, 0);
}

#[test]
fn the_builds_of_a_module_are_one_note() {
    let en = Cfg {
        en: Some(false),
        syn: Some((false, SetReset::Reset)),
        ..PLAIN
    };
    let (_, map) = check_dff(full(), en);
    let notes: Vec<_> = map.notes.iter().filter(|n| *n.code() == SYN0409).collect();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(
        notes[0].message.contains("module top")
            && notes[0]
                .message
                .contains("enable on a pin 0, in the data 1")
            && notes[0]
                .message
                .contains("control on a pin 0, in the data 1"),
        "{}",
        notes[0].message
    );
    // A plain register has nothing to choose and no note.
    let (_, map) = check_dff(full(), PLAIN);
    assert_eq!(map.notes, []);
}

#[test]
fn the_area_of_a_multiplexer_counts_its_phase() {
    // Without `mux2_*` the only multiplexer cell has an inverted output, so the multiplexer in
    // front of a plain flop costs that cell and an inverter, or three NAND2 (an inverter on the
    // select is shared with the other phase). The flop with an enable pin at 11 um2 more than the
    // plain flop costs less than either and more than the inverting cell alone.
    let mid = edited(|m| {
        if m.name.ends_with("edfxtp_1") {
            m.area_um2 = Some(area_of("dfxtp_1") + 11.0);
        }
    });
    let lib = mlib(&mid, &["*__mux2_*", "*__edfxbp*"]);
    let (mux2i, nand2) = (area_of("mux2i_1"), area_of("nand2_1"));
    assert!(mux2i < 11.0 && 3.0 * nand2 > 11.0, "{mux2i} {nand2}");
    let en = Cfg {
        en: Some(false),
        ..PLAIN
    };
    let (f, map) = check_dff(&lib, en);
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "edfxtp_1");
}

#[test]
fn the_cuts_count_no_reader_of_a_build_that_lost() {
    // The enable flop wins, and the multiplexer of the plain flop is removed: the cuts that
    // the cover gets count the data net once, for the flop.
    let en = Cfg {
        en: Some(false),
        ..PLAIN
    };
    let mut f = make_dff(en);
    let (map, cuts) = sc_synth::map_seq_cuts(
        &mut f.ir,
        f.m,
        full(),
        sc_bit::MAX_NODES,
        6,
        8,
        &sc_synth::MinArea::new(full()),
    )
    .unwrap();
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "edfxtp_1");
    assert_eq!(cuts.fanout(f.nets[1]), 1);
    assert_eq!(cuts.fanout(f.nets[2]), 1);
}

// ---- origins ----------------------------------------------------------------------------------

#[test]
fn the_logic_built_for_a_register_has_its_origin() {
    // The flops with an enable pin are twice as large: the multiplexer is built from ANDs.
    let pricey = edited(|m| {
        if m.name.contains("edfx") {
            m.area_um2 = m.area_um2.map(|a| a * 2.0);
        }
    });
    let lib = mlib(&pricey, &[]);
    let mut f = make_dff(Cfg {
        en: Some(false),
        ..PLAIN
    });
    f.ir.set_module_scopes(f.m, 4).unwrap();
    f.ir.set_node_origin(f.node, 3).unwrap();
    let before: Vec<(NodeId, u32)> =
        f.ir.nodes_of(f.m)
            .into_iter()
            .map(|n| (n, f.ir.node_origin(n)))
            .collect();
    let (f, map) = check_fix(&lib, f, "origin");
    assert_eq!(short(map.binding(f.seq).unwrap().cell), "dfxtp_1");
    assert_eq!(added(&f), 3);
    // The register and the old nodes keep their origins; each new node has the register's.
    for (n, o) in &before {
        assert_eq!(f.ir.node_origin(*n), *o);
    }
    let new: Vec<NodeId> =
        f.ir.nodes_of(f.m)
            .into_iter()
            .filter(|n| !before.iter().any(|(b, _)| b == n))
            .collect();
    assert_eq!(new.len(), 3);
    for n in new {
        assert_eq!(f.ir.node_origin(n), 3);
    }
    assert_valid(&f.ir);
}

#[test]
fn a_clock_gate_made_from_a_latch_keeps_the_origin_of_the_latch() {
    // `take_clock_gates` is exercised by the mapping of a design; here the expansion that
    // undoes it (`expand_clock_gates` is crate-private) is checked through the check path.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 3).unwrap();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let (_, lq) = ir.latch(m, clk.not(), en, "g", None).unwrap();
    let g = ir.and(m, clk, lq, None).unwrap();
    ir.set_node_origin(lq.node(), 2).unwrap();
    ir.set_node_origin(g.node(), 2).unwrap();
    ir.add_output(m, "gclk", 0, g).unwrap();
    let notes = sc_synth::take_clock_gates(&mut ir, full()).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    let gate = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.is_alive(*n) && ir.node_kind(*n) == NodeKind::ClockGate)
        .unwrap();
    assert_eq!(ir.node_origin(gate), 2);
    assert_valid(&ir);
}

/// The clock gate of a latch whose data is `en | test_en`, the enable a gate of logic and the
/// test enable an input with the lower literal (the AND sorts its fanins, so the source order
/// is lost): the enable stays the enable and the test enable stays the test enable.
#[test]
fn a_latch_clock_gate_keeps_the_test_enable_apart_from_the_enable() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let te = ir.add_input(m, "test_en_i", 0).unwrap();
    let clk = ir.add_input(m, "clk_i", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let en = ir.and(m, a, b, None).unwrap();
    let data = ir.and(m, en.not(), te.not(), None).unwrap().not();
    let (_, q) = ir.latch(m, clk.not(), data, "u_cg.clk_en", None).unwrap();
    let g = ir.and(m, clk, q, None).unwrap();
    ir.add_output(m, "gclk", 0, g).unwrap();
    let notes = sc_synth::take_clock_gates(&mut ir, full()).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    let gate = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.is_alive(*n) && ir.node_kind(*n) == NodeKind::ClockGate)
        .unwrap();
    let info = ir.seq_info(ir.seq_of(gate).unwrap());
    assert_eq!(info.en, Some(en), "the enable is the logic");
    assert_eq!(info.data, te, "the test enable is the port");
}
