//! Tests of the self-check: pairing, simulation, encoding and sweeping.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests unwrap, widths are small, and a, b, x, y name the circuits"
)]

use craft_bit::{BModuleId, BitIr, DffSpec, Lit, SetReset};
use craft_core::id::LibCellId;
use craft_kernel::{Job, determinism_check};
use craft_sat::{BatSolver, Budget, SatSolver};
use sc_check::{
    CHK0001, CHK0002, CHK0101, CHK0102, CHK0103, CHK0104, CHK0105, CHK0106, CheckOpts, CutPoint,
    MEMBER_TRIES, OutStatus, PairIndex, Pairs, Patterns, SeqPin, SharedOpts, Stop, check_comb,
    check_comb_outputs, check_comb_shared, check_comb_stop, check_simulated, comb_cut, id_key,
    pair, simulate,
};

// ---- builders ----

fn or(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    ir.and(m, a.not(), b.not(), None).unwrap().not()
}

#[derive(Clone, Copy, PartialEq)]
enum Adder {
    Ripple,
    Sklansky,
}

/// An 8-bit adder without carry in: inputs `a[0..8]`, `b[0..8]`, outputs `s[0..8]`, `cout[0]`.
/// `or_at` replaces the sum XOR of that bit by an OR.
fn adder(kind: Adder, or_at: Option<usize>) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("add");
    let (_, cout) = add_adder(&mut ir, m, kind, or_at, "");
    ir.add_output(m, "cout", 0, cout).unwrap();
    (ir, m)
}

/// Adds an 8-bit adder with inputs `a<lane>`, `b<lane>` and outputs `s<lane>`,
/// `cout<lane>`, and gives its inputs and its carry out.
fn add_adder(
    ir: &mut BitIr,
    m: BModuleId,
    kind: Adder,
    or_at: Option<usize>,
    lane: &str,
) -> (Vec<Lit>, Lit) {
    const W: usize = 8;
    let a: Vec<Lit> = (0..W)
        .map(|i| ir.add_input(m, &format!("a{lane}"), i as u32).unwrap())
        .collect();
    let b: Vec<Lit> = (0..W)
        .map(|i| ir.add_input(m, &format!("b{lane}"), i as u32).unwrap())
        .collect();
    let p: Vec<Lit> = (0..W)
        .map(|i| ir.xor(m, a[i], b[i], None).unwrap())
        .collect();
    let g: Vec<Lit> = (0..W)
        .map(|i| ir.and(m, a[i], b[i], None).unwrap())
        .collect();
    // carry[i] is the carry into bit i; carry[W] is the carry out.
    let mut carry = [Lit::FALSE; W + 1];
    match kind {
        Adder::Ripple => {
            for i in 0..W {
                let t = ir.and(m, carry[i], p[i], None).unwrap();
                carry[i + 1] = or(ir, m, g[i], t);
            }
        }
        Adder::Sklansky => {
            let (mut gg, mut pp) = (g.clone(), p.clone());
            for l in 0..3 {
                let (og, op) = (gg.clone(), pp.clone());
                for i in 0..W {
                    if (i >> l) & 1 == 1 {
                        let j = ((i >> l) << l) - 1;
                        let t = ir.and(m, op[i], og[j], None).unwrap();
                        gg[i] = or(ir, m, og[i], t);
                        pp[i] = ir.and(m, op[i], op[j], None).unwrap();
                    }
                }
            }
            carry[1..].copy_from_slice(&gg);
        }
    }
    for i in 0..W {
        let s = if or_at == Some(i) {
            or(ir, m, p[i], carry[i])
        } else {
            ir.xor(m, p[i], carry[i], None).unwrap()
        };
        ir.add_output(m, &format!("s{lane}"), i as u32, s).unwrap();
    }
    let inputs = a.iter().chain(&b).copied().collect();
    (inputs, carry[W])
}

/// `n` 8-bit adders of `kind` side by side in one module, lane `l` with inputs `a<l>`,
/// `b<l>` and outputs `s<l>`, `cout<l>`. In each lane of `plant` the carry out is
/// complemented when all 16 inputs of the lane are 1, a difference that one word of random
/// patterns almost never sees.
fn lanes(n: usize, kind: Adder, plant: &[usize]) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("lanes");
    for l in 0..n {
        let lane = l.to_string();
        let (inputs, cout) = add_adder(&mut ir, m, kind, None, &lane);
        let cout = if plant.contains(&l) {
            let all = inputs
                .iter()
                .fold(Lit::TRUE, |acc, &x| ir.and(m, acc, x, None).unwrap());
            ir.xor(m, cout, all, None).unwrap()
        } else {
            cout
        };
        ir.add_output(m, &format!("cout{lane}"), 0, cout).unwrap();
    }
    (ir, m)
}

fn opts() -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(100_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 11,
    }
}

fn paired(a: &(BitIr, BModuleId), b: &(BitIr, BModuleId)) -> Pairs {
    let (ka, kb) = (id_key(&a.0), id_key(&b.0));
    pair(&comb_cut(&a.0, a.1), &comb_cut(&b.0, b.1), &ka, &kb).unwrap()
}

fn run(a: &(BitIr, BModuleId), b: &(BitIr, BModuleId), o: &CheckOpts) -> sc_check::CheckReport {
    let pairs = paired(a, b);
    let mut solver = BatSolver::new();
    check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        o,
        &mut solver,
        &Job::default(),
    )
    .unwrap()
}

fn status(r: &sc_check::CheckReport, p: CutPoint) -> &OutStatus {
    &r.outputs
        .iter()
        .find(|o| o.0 == p)
        .expect("output present")
        .1
}

fn port(x: &(BitIr, BModuleId), name: &str, bit: u32) -> CutPoint {
    let ir = &x.0;
    let cut = comb_cut(ir, x.1);
    cut.outputs
        .iter()
        .chain(&cut.inputs)
        .map(|o| o.0)
        .find(
            |p| matches!(p, CutPoint::Port { name: n, bit: b } if ir.str(*n) == name && *b == bit),
        )
        .expect("port present")
}

/// Whether the two outputs of `pairs` differ when the cex is replayed through `simulate`.
fn replay_differs(
    a: &(BitIr, BModuleId),
    b: &(BitIr, BModuleId),
    pairs: &Pairs,
    out: usize,
    cex: &[(CutPoint, bool)],
) -> bool {
    // The cex holds the inputs that the cones of the checked outputs read, in pair order; an
    // input it lacks is not read by them, so any value does.
    let mut next = cex.iter().peekable();
    let bits: Vec<bool> = pairs
        .inputs
        .iter()
        .map(|p| match next.peek() {
            Some(c) if c.0 == p.a.0 => next.next().is_some_and(|c| c.1),
            _ => false,
        })
        .collect();
    assert!(next.next().is_none(), "the cex names inputs in pair order");
    let pats = Patterns::from_bits(&bits);
    let cut = |side: usize| sc_check::Cut {
        inputs: pairs
            .inputs
            .iter()
            .map(|p| if side == 0 { p.a } else { p.b })
            .collect(),
        outputs: Vec::new(),
    };
    let va = simulate(&a.0, a.1, &cut(0), &pats).unwrap();
    let vb = simulate(&b.0, b.1, &cut(1), &pats).unwrap();
    va.bit(pairs.outputs[out].a.1, 0).unwrap() != vb.bit(pairs.outputs[out].b.1, 0).unwrap()
}

// ---- tests ----

#[test]
fn ripple_vs_prefix_adder_equal() {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    let r = run(&a, &b, &opts());
    assert_eq!(r.outputs.len(), 9);
    assert!(r.outputs.iter().all(|o| o.1 == OutStatus::Equal), "{r:?}");
    assert!(!r.exhausted);
    assert!(r.all_equal());
    assert_eq!(r.diagnostics(&id_key(&a.0)), Vec::new());
}

#[test]
fn one_gate_swapped_differs() {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Ripple, Some(5));
    let pairs = paired(&a, &b);
    // Few patterns, so that at least one output falls to SAT; many, so that one is found by
    // simulation. Both paths must give a replayable counterexample.
    for words in [1, 16] {
        let o = CheckOpts {
            sim_words: words,
            ..opts()
        };
        let r = run(&a, &b, &o);
        let bad = port(&a, "s", 5);
        for (k, (point, st)) in r.outputs.iter().enumerate() {
            if *point == bad {
                let OutStatus::Differs(cex) = st else {
                    panic!("s[5] should differ, got {st:?}");
                };
                assert!(replay_differs(&a, &b, &pairs, k, cex));
            } else {
                assert_eq!(*st, OutStatus::Equal, "{point:?}");
            }
        }
        let diags = r.diagnostics(&id_key(&a.0));
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code().as_str(), CHK0001.as_str());
        assert!(
            diags[0].message.contains("output `s[5]` differs"),
            "{}",
            diags[0].message
        );
        assert!(
            diags[0].message.contains("counterexample: a[0]="),
            "{}",
            diags[0].message
        );
    }
}

#[test]
fn xor_complement_edges() {
    let build = |flip_a: bool, flip_b: bool, out_flip: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("x");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let (a, b) = (
            if flip_a { a.not() } else { a },
            if flip_b { b.not() } else { b },
        );
        let y = ir.xor(m, a, b, None).unwrap();
        ir.add_output(m, "y", 0, if out_flip { y.not() } else { y })
            .unwrap();
        (ir, m)
    };
    // a ^ b == !a ^ !b == !(!a ^ b) == !(a ^ !b).
    let reference = build(false, false, false);
    for (fa, fb, fo) in [
        (true, true, false),
        (true, false, true),
        (false, true, true),
    ] {
        let r = run(&reference, &build(fa, fb, fo), &opts());
        assert!(r.all_equal(), "{fa} {fb} {fo}: {r:?}");
    }
    // One complement too many differs, and the counterexample is any input.
    for (fa, fb, fo) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let r = run(&reference, &build(fa, fb, fo), &opts());
        let y = port(&reference, "y", 0);
        assert!(
            matches!(status(&r, y), OutStatus::Differs(c) if c.len() == 2),
            "{r:?}"
        );
    }
}

#[test]
fn unpaired_point_is_chk0101() {
    let one = |extra: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = if extra {
            ir.add_input(m, "b", 0).unwrap()
        } else {
            a
        };
        let y = ir.and(m, a, b, None).unwrap();
        ir.add_output(m, "y", 0, y).unwrap();
        (ir, m)
    };
    let (a, b) = (one(true), one(false));
    let cut_a = comb_cut(&a.0, a.1);
    let cut_b = comb_cut(&b.0, b.1);
    let err = pair(&cut_a, &cut_b, &id_key(&a.0), &id_key(&b.0)).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0101.as_str());
    assert!(
        err.message.contains("input `b[0]` of the first circuit"),
        "{}",
        err.message
    );
    // Swapped, the second circuit has the extra point.
    let err = pair(&cut_b, &cut_a, &id_key(&b.0), &id_key(&a.0)).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0101.as_str());
    assert!(
        err.message.contains("input `b[0]` of the second circuit"),
        "{}",
        err.message
    );
    // A point without a key is also unpaired.
    let nokey = |_: &CutPoint| None;
    let err = pair(&cut_a, &cut_a, &nokey, &id_key(&a.0)).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0101.as_str());
    assert!(err.message.contains("has no key"), "{}", err.message);
    // Two points with one key are ambiguous: another code.
    let same = |_: &CutPoint| Some("k".to_string());
    let err = pair(&cut_a, &cut_a, &same, &same).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0104.as_str());
    assert!(err.message.contains("key `k`"), "{}", err.message);
}

fn gated(invert_enable: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("cg");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let te = ir.add_input(m, "te", 0).unwrap();
    let en = if invert_enable { en.not() } else { en };
    let (_, g) = ir.clock_gate(m, clk, en, te, "cg0", None).unwrap();
    ir.add_output(m, "gclk", 0, g).unwrap();
    (ir, m)
}

#[test]
fn clock_gate_enable_is_compared() {
    let (a, b) = (gated(false), gated(true));
    let pairs = paired(&a, &b);
    let r = run(&a, &b, &opts());
    let seq = craft_bit::SeqId::new(0);
    let pin = |p| CutPoint::Seq { seq, pin: p };
    assert!(matches!(status(&r, pin(SeqPin::Gate)), OutStatus::Differs(c) if !c.is_empty()));
    assert_eq!(*status(&r, pin(SeqPin::Clk)), OutStatus::Equal);
    assert_eq!(*status(&r, pin(SeqPin::Test)), OutStatus::Equal);
    assert_eq!(r.outputs.len(), pairs.outputs.len());
    // The gate output feeds an output port only through the free Q: the port is equal.
    assert_eq!(*status(&r, port(&a, "gclk", 0)), OutStatus::Equal);
    let diags = r.diagnostics(&id_key(&a.0));
    assert_eq!(diags.len(), 1);
    assert!(
        diags[0].message.contains("output `seq0#Gate` differs"),
        "{}",
        diags[0].message
    );
}

/// A top module with a fixed cell (input pins 0 and 1, output pin 2) and an instance of a
/// pass-through. `swap_cell` ORs instead of ANDs on cell pin 0; `swap_inst` ANDs instead of
/// XORs on the instance input.
fn pins(swap_cell: bool, swap_inst: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let i = ir.add_input(leaf, "i", 0).unwrap();
    ir.add_output(leaf, "o", 0, i).unwrap();
    let m = ir.add_module("top");
    let x = ir.add_input(m, "x", 0).unwrap();
    let y = ir.add_input(m, "y", 0).unwrap();
    let c0 = if swap_cell {
        or(&mut ir, m, x, y)
    } else {
        ir.and(m, x, y, None).unwrap()
    };
    let (_, co) = ir
        .fixed_cell(
            m,
            LibCellId::new(3),
            "u_cell",
            &[(0, c0), (1, y)],
            &[2],
            None,
        )
        .unwrap();
    let i0 = if swap_inst {
        ir.and(m, x, y, None).unwrap()
    } else {
        ir.xor(m, x, y, None).unwrap()
    };
    let (_, io) = ir.inst(m, leaf, "u_inst", &[i0]).unwrap();
    ir.add_output(m, "c", 0, co[0]).unwrap();
    ir.add_output(m, "o", 0, io[0]).unwrap();
    (ir, m)
}

#[test]
fn fixed_and_inst_inputs_are_outputs() {
    let a = pins(false, false);
    let cut = comb_cut(&a.0, a.1);
    let cell = craft_bit::CellId::new(0);
    let inst = craft_bit::BInstId::new(0);
    let outs: Vec<CutPoint> = cut.outputs.iter().map(|o| o.0).collect();
    for p in [
        CutPoint::Cell { cell, pin: 0 },
        CutPoint::Cell { cell, pin: 1 },
        CutPoint::Inst { inst, pin: 0 },
    ] {
        assert!(outs.contains(&p), "{p:?} is a cut output");
    }
    // The cell and instance outputs are cut inputs, with the master pin of the cell.
    let ins: Vec<CutPoint> = cut.inputs.iter().map(|o| o.0).collect();
    assert!(ins.contains(&CutPoint::Cell { cell, pin: 2 }));
    assert!(ins.contains(&CutPoint::Inst { inst, pin: 1 }));

    assert!(run(&a, &pins(false, false), &opts()).all_equal());
    let r = run(&a, &pins(true, true), &opts());
    assert!(matches!(
        status(&r, CutPoint::Cell { cell, pin: 0 }),
        OutStatus::Differs(_)
    ));
    assert_eq!(
        *status(&r, CutPoint::Cell { cell, pin: 1 }),
        OutStatus::Equal
    );
    assert!(matches!(
        status(&r, CutPoint::Inst { inst, pin: 0 }),
        OutStatus::Differs(_)
    ));
    // The ports read the cell and instance outputs, which are free: they stay equal.
    assert_eq!(*status(&r, port(&a, "c", 0)), OutStatus::Equal);
    // Only the cell input differs when only the cell changed.
    let r = run(&a, &pins(true, false), &opts());
    assert!(matches!(
        status(&r, CutPoint::Cell { cell, pin: 0 }),
        OutStatus::Differs(_)
    ));
    assert_eq!(
        *status(&r, CutPoint::Inst { inst, pin: 0 }),
        OutStatus::Equal
    );
}

#[test]
fn budget_zero_gives_undecided_and_exhausted() {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    let o = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let r = run(&a, &b, &o);
    assert!(r.exhausted);
    let key = id_key(&a.0);
    let undecided: Vec<String> = r
        .outputs
        .iter()
        .filter(|o| o.1 == OutStatus::Undecided)
        .map(|o| key(&o.0).unwrap())
        .collect();
    // `s[0]` to `s[3]` read carries of the same structure in both adders and are hashed;
    // every other output needs a search: none is decided by unit propagation alone.
    let want: Vec<String> = ["cout[0]", "s[4]", "s[5]", "s[6]", "s[7]"]
        .map(String::from)
        .to_vec();
    assert_eq!(undecided, want);
    assert!(
        r.outputs
            .iter()
            .all(|o| !matches!(o.1, OutStatus::Differs(_))),
        "an undecided output is never reported as different: {r:?}"
    );
    assert!(!r.all_equal());
    let diags = r.diagnostics(&id_key(&a.0));
    assert_ne!(diags, Vec::new());
    for d in &diags {
        assert_eq!(d.code().as_str(), CHK0002.as_str());
        assert!(
            d.message.contains("undecided within the conflict budget"),
            "{}",
            d.message
        );
    }
    // The same circuits are decided with a real budget.
    assert!(run(&a, &b, &opts()).all_equal());
}

#[test]
fn deterministic_at_any_thread_count() {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, Some(6));
    let r = determinism_check(|| run(&a, &b, &opts()));
    // The check is not trivial: it has both verdicts.
    assert!(r.outputs.iter().any(|o| o.1 == OutStatus::Equal));
    assert!(
        r.outputs
            .iter()
            .any(|o| matches!(o.1, OutStatus::Differs(_)))
    );
}

fn flop(reset: bool, constant_output: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("f");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let rst = ir.add_input(m, "rst", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: reset.then_some((rst, SetReset::Reset)),
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "r", None).unwrap();
    ir.add_output(m, "y", 0, if constant_output { Lit::FALSE } else { q })
        .unwrap();
    (ir, m)
}

#[test]
fn unreset_flop_is_free_not_zero() {
    // A flop without reset starts at x, so its output is a free input, never 0.
    let a = flop(false, false);
    let b = flop(false, true);
    let r = run(&a, &b, &opts());
    let y = port(&a, "y", 0);
    let OutStatus::Differs(cex) = status(&r, y) else {
        panic!("y should differ: {r:?}");
    };
    let q = CutPoint::Seq {
        seq: craft_bit::SeqId::new(0),
        pin: SeqPin::Q,
    };
    assert!(
        cex.contains(&(q, true)),
        "the free flop output is 1 in the cex: {cex:?}"
    );
    assert_eq!(cex.len(), 4);
    let k = r.outputs.iter().position(|o| o.0 == y).unwrap();
    assert!(replay_differs(&a, &b, &paired(&a, &b), k, cex));
    // The same flop on both sides is equal.
    assert!(run(&a, &flop(false, false), &opts()).all_equal());
}

/// A flop whose asynchronous control is the input `rst`, or the constant 0 when `tied`.
fn ctrl_flop(kind: SetReset, tied: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("f");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let rst = ir.add_input(m, "rst", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: Some((if tied { Lit::FALSE } else { rst }, kind)),
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "r", None).unwrap();
    ir.add_output(m, "y", 0, q).unwrap();
    (ir, m)
}

#[test]
fn set_against_reset_control_differs_when_it_can_fire() {
    let (a, b) = (
        ctrl_flop(SetReset::Reset, false),
        ctrl_flop(SetReset::Set, false),
    );
    let r = run(&a, &b, &opts());
    let pin = CutPoint::Seq {
        seq: craft_bit::SeqId::new(0),
        pin: SeqPin::Async,
    };
    let OutStatus::Differs(cex) = status(&r, pin) else {
        panic!("the control can fire: {r:?}");
    };
    // The assignment makes the control active.
    assert!(cex.contains(&(port(&a, "rst", 0), true)), "{cex:?}");
    let diags = r.diagnostics(&id_key(&a.0));
    assert_eq!(diags.len(), 1);
    assert!(
        diags[0].message.contains("counterexample: ") && diags[0].message.contains("rst[0]=1"),
        "{}",
        diags[0].message
    );
    assert!(run(&a, &ctrl_flop(SetReset::Reset, false), &opts()).all_equal());
}

#[test]
fn set_against_reset_control_tied_off_is_equal() {
    let (a, b) = (
        ctrl_flop(SetReset::Reset, true),
        ctrl_flop(SetReset::Set, true),
    );
    let r = run(&a, &b, &opts());
    assert!(r.all_equal(), "{r:?}");
    assert!(!r.exhausted);
}

/// Inputs `x[0..n]`; output `y` is the AND of the first `ky` of them and `z` the AND of the
/// first `kz` (`None` for the constant 0 in both cases).
fn wide_and(n: u32, ky: Option<u32>, kz: Option<u32>) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("w");
    let xs: Vec<Lit> = (0..n).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    let and = |ir: &mut BitIr, k: u32| {
        xs[..k as usize]
            .iter()
            .fold(Lit::TRUE, |acc, &x| ir.and(m, acc, x, None).unwrap())
    };
    let y = ky.map_or(Lit::FALSE, |k| and(&mut ir, k));
    ir.add_output(m, "y", 0, y).unwrap();
    let z = kz.map_or(Lit::FALSE, |kz| and(&mut ir, kz));
    ir.add_output(m, "z", 0, z).unwrap();
    (ir, m)
}

#[test]
fn sat_finds_what_simulation_misses() {
    // y is the AND of 16 inputs against the constant 0. One word of random patterns sees 0 on
    // both sides; only SAT finds the all-ones assignment.
    let a = wide_and(16, Some(16), None);
    let b = wide_and(16, None, None);
    let o = CheckOpts {
        sim_words: 1,
        ..opts()
    };
    let pairs = paired(&a, &b);
    let cut_a = sc_check::Cut {
        inputs: pairs.inputs.iter().map(|p| p.a).collect(),
        outputs: Vec::new(),
    };
    let pats = sc_check::patterns(o.seed, 16, 1);
    let va = simulate(&a.0, a.1, &cut_a, &pats).unwrap();
    let y = pairs.outputs.iter().find(|p| p.key == "y[0]").unwrap();
    assert!(
        (0..64).all(|p| !va.bit(y.a.1, p).unwrap()),
        "this seed must not hit all ones"
    );
    let r = run(&a, &b, &o);
    let OutStatus::Differs(cex) = status(&r, port(&a, "y", 0)) else {
        panic!("y differs: {r:?}");
    };
    assert_eq!(cex.len(), 16);
    assert!(cex.iter().all(|c| c.1), "all ones: {cex:?}");
    let k = r
        .outputs
        .iter()
        .position(|o| o.0 == port(&a, "y", 0))
        .unwrap();
    assert!(replay_differs(&a, &b, &pairs, k, cex));
    assert_eq!(*status(&r, port(&a, "z", 0)), OutStatus::Equal);
}

#[test]
fn a_false_class_candidate_is_not_merged() {
    // On one word of patterns the AND of 15 inputs and the AND of 16 inputs both read 0, like
    // the constant, so they share a class. SAT must refute the candidate: if the AND of 15
    // were merged with the constant, z would read as equal to the constant 0.
    let a = wide_and(16, Some(16), None);
    let b = wide_and(16, Some(16), Some(15));
    let o = CheckOpts {
        sim_words: 1,
        ..opts()
    };
    let r = run(&a, &b, &o);
    assert_eq!(*status(&r, port(&a, "y", 0)), OutStatus::Equal);
    let OutStatus::Differs(cex) = status(&r, port(&a, "z", 0)) else {
        panic!("z differs: {r:?}");
    };
    // Only the first 15 inputs must be 1, and x[15] is 0 or 1; z is 1 on the B side.
    let low = |c: &&(CutPoint, bool)| matches!(c.0, CutPoint::Port { bit, .. } if bit < 15);
    assert_eq!(cex.iter().filter(low).count(), 15);
    assert!(cex.iter().filter(low).all(|c| c.1), "{cex:?}");
    let pairs = paired(&a, &b);
    let k = r
        .outputs
        .iter()
        .position(|o| o.0 == port(&a, "z", 0))
        .unwrap();
    assert!(replay_differs(&a, &b, &pairs, k, cex));
}

#[test]
fn listed_twice_and_deleted_nodes_have_their_own_codes() {
    let mut ir = BitIr::new();
    let m = ir.add_module("d");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, a).unwrap();
    let cut = comb_cut(&ir, m);
    // An input listed twice.
    let mut twice = cut.clone();
    twice.inputs[1] = twice.inputs[0];
    let err = simulate(&ir, m, &twice, &Patterns::from_bits(&[true, true])).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0103.as_str());
    assert!(err.message.contains("is listed twice"), "{}", err.message);
    // A cut output on a node that has been deleted.
    ir.kill_node(g.node()).unwrap();
    let mut dead = cut.clone();
    dead.outputs.push((dead.outputs[0].0, g));
    let err = simulate(&ir, m, &dead, &Patterns::from_bits(&[true, true])).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0105.as_str());
    assert!(
        err.message.contains("uses the deleted node"),
        "{}",
        err.message
    );
    assert!(simulate(&ir, m, &cut, &Patterns::from_bits(&[true, true])).is_ok());
}

#[test]
fn tri_state_enable_and_data_are_outputs() {
    let build = |en_flip: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("t");
        let en = ir.add_input(m, "en", 0).unwrap();
        let d = ir.add_input(m, "d", 0).unwrap();
        ir.add_tri_output(
            m,
            "pad",
            0,
            if en_flip { en.not() } else { en },
            d,
            LibCellId::new(4),
        )
        .unwrap();
        (ir, m)
    };
    let (a, b) = (build(false), build(true));
    let r = run(&a, &b, &opts());
    let tri = craft_bit::TriId::new(0);
    let en = CutPoint::Tri {
        tri,
        pin: craft_bit::TriPin::En,
    };
    let data = CutPoint::Tri {
        tri,
        pin: craft_bit::TriPin::Data,
    };
    assert!(matches!(status(&r, en), OutStatus::Differs(_)));
    assert_eq!(*status(&r, data), OutStatus::Equal);
}

#[test]
fn simulate_refuses_a_loop_and_a_bad_cut() {
    let mut ir = BitIr::new();
    let m = ir.add_module("loop");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, g1, b, None).unwrap();
    ir.add_output(m, "y", 0, g2).unwrap();
    let cut = comb_cut(&ir, m);
    let pats = Patterns::from_bits(&[true, true]);
    // The cut and patterns are fine for the loop-free module.
    assert!(simulate(&ir, m, &cut, &pats).is_ok());
    // A cut with a missing input.
    let short = sc_check::Cut {
        inputs: cut.inputs[..1].to_vec(),
        outputs: Vec::new(),
    };
    let err = simulate(&ir, m, &short, &Patterns::from_bits(&[true])).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0103.as_str());
    assert!(
        err.message
            .contains("is a source of the logic and is not a cut input"),
        "{}",
        err.message
    );
    // The wrong number of rows.
    let err = simulate(&ir, m, &cut, &Patterns::from_bits(&[true])).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0103.as_str());
    assert!(
        err.message.contains("1 rows, but the cut has 2 inputs"),
        "{}",
        err.message
    );
    // Close a loop: g1 reads g2.
    ir.set_fanin(g1.node(), 0, g2).unwrap();
    let err = simulate(&ir, m, &cut, &pats).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0102.as_str());
    assert!(
        err.message.contains("is on a combinational loop"),
        "{}",
        err.message
    );
}

#[test]
fn simulation_matches_the_gates() {
    // y = (a & b) ^ !c on 64 patterns, against the same expression on the words.
    let mut ir = BitIr::new();
    let m = ir.add_module("g");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let t = ir.and(m, a, b, None).unwrap();
    let y = ir.xor(m, t, c.not(), None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let cut = comb_cut(&ir, m);
    let pats = sc_check::patterns(5, 3, 2);
    let v = simulate(&ir, m, &cut, &pats).unwrap();
    for w in 0..2 {
        let want = (pats.row(0)[w] & pats.row(1)[w]) ^ !pats.row(2)[w];
        assert_eq!(v.word(y, w as u32), Some(want));
    }
}

/// Lanes enough that the two circuits have more nodes than the solver of the sweep holds
/// before a restart, so a check restarts it several times.
const LANES: usize = 256;

#[test]
fn a_large_check_restarts_the_solver_and_proves_every_output() {
    let a = lanes(LANES, Adder::Ripple, &[]);
    let b = lanes(LANES, Adder::Sklansky, &[]);
    let pairs = paired(&a, &b);
    let mut solver = BatSolver::new();
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        &opts(),
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert_eq!(r.outputs.len(), LANES * 9);
    assert!(r.all_equal(), "{r:?}");
    assert!(!r.exhausted);
    // The solver was restarted: it holds far fewer variables than the circuits have nodes.
    let nodes = a.0.node_count() + b.0.node_count();
    assert!(
        solver.num_vars() * 2 < nodes,
        "{} variables for {nodes} nodes",
        solver.num_vars()
    );
}

#[test]
fn some_outputs_are_checked_by_their_cones_alone() {
    let plant = [1usize];
    let a = lanes(4, Adder::Ripple, &[]);
    let b = lanes(4, Adder::Sklansky, &plant);
    let pairs = paired(&a, &b);
    let key = id_key(&a.0);
    let at = |name: &str| {
        pairs
            .outputs
            .iter()
            .position(|p| key(&p.a.0).unwrap() == name)
            .unwrap()
    };
    let outs = [at("cout2[0]"), at("cout1[0]")];
    let o = CheckOpts {
        sim_words: 1,
        ..opts()
    };
    let r = check_comb_outputs(
        (&a.0, a.1),
        (&b.0, b.1),
        (&pairs, &PairIndex::new(&pairs), &outs),
        (&o, &[]),
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap();
    // The outputs come back in the order asked.
    assert_eq!(r.outputs.len(), 2);
    assert_eq!(key(&r.outputs[0].0).unwrap(), "cout2[0]");
    assert_eq!(r.outputs[0].1, OutStatus::Equal);
    assert_eq!(key(&r.outputs[1].0).unwrap(), "cout1[0]");
    // The witness holds the inputs of the cones of the two outputs (lanes 1 and 2), not the
    // module's 64.
    let OutStatus::Differs(cex) = &r.outputs[1].1 else {
        panic!("{:?}", r.outputs[1]);
    };
    assert_eq!(cex.len(), 32, "{cex:?}");
    assert!(cex.iter().all(|c| {
        let n = key(&c.0).unwrap();
        ["a1[", "b1[", "a2[", "b2["]
            .iter()
            .any(|p| n.starts_with(p))
    }));
    // An index that is no output is refused.
    let bad = check_comb_outputs(
        (&a.0, a.1),
        (&b.0, b.1),
        (&pairs, &PairIndex::new(&pairs), &[pairs.outputs.len()]),
        (&o, &[]),
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap_err();
    assert_eq!(bad.code().as_str(), CHK0103.as_str());
}

#[test]
fn a_check_of_no_output_validates_the_module_and_one_of_some_outputs_its_cones() {
    // `d` reads `b`, which has moved to the module `other`, and nothing reads `d`.
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let y = ir.and(m, a, c, None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let _d = ir.and(m, b, c, None).unwrap();
    let other = ir.add_module("other");
    let moved = craft_bit::fuzz::with_node_module(&ir, b.node(), other);
    let cut = comb_cut(&moved, m);
    let key = id_key(&moved);
    let pairs = pair(&cut, &cut, &key, &key).unwrap();
    let index = PairIndex::new(&pairs);
    let run = |outs: &[usize]| {
        check_comb_outputs(
            (&moved, m),
            (&moved, m),
            (&pairs, &index, outs),
            (&opts(), &[]),
            &mut BatSolver::new(),
            &Job::default(),
        )
    };
    let err = run(&[]).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0106.as_str(), "{}", err.message);
    // The cone of `y` does not reach `d`.
    let r = run(&[0]).unwrap();
    assert!(r.all_equal(), "{r:?}");
}

#[test]
fn planted_differences_are_found_across_restarts() {
    // Every fourth lane differs only when its 16 inputs are all 1, which one word of
    // patterns does not hit: only SAT finds it, in lanes before and after the restarts.
    // The AND chains of those lanes look constant in simulation, so the sweep refutes many
    // candidates against the constant and refines the classes by their counterexamples.
    let plant: Vec<usize> = (0..LANES).step_by(4).collect();
    let a = lanes(LANES, Adder::Ripple, &[]);
    let b = lanes(LANES, Adder::Sklansky, &plant);
    let o = CheckOpts {
        sim_words: 1,
        ..opts()
    };
    let pairs = paired(&a, &b);
    let r = run(&a, &b, &o);
    let key = id_key(&a.0);
    let of_lane =
        |n: &str, l: usize| n.starts_with(&format!("a{l}[")) || n.starts_with(&format!("b{l}["));
    let mut differs = 0;
    for (k, (point, st)) in r.outputs.iter().enumerate() {
        let name = key(point).unwrap();
        let lane = plant
            .iter()
            .find(|&&l| name == format!("cout{l}[0]"))
            .copied();
        match (lane, st) {
            (Some(l), OutStatus::Differs(cex)) => {
                assert!(replay_differs(&a, &b, &pairs, k, cex), "{name}: {cex:?}");
                // The witness sets the 16 inputs of its lane.
                let mine: Vec<bool> = cex
                    .iter()
                    .filter(|c| of_lane(&key(&c.0).unwrap(), l))
                    .map(|c| c.1)
                    .collect();
                assert_eq!(mine.len(), 16);
                assert!(mine.iter().all(|&v| v), "{name}: {cex:?}");
                differs += 1;
            }
            (None, OutStatus::Equal) => {}
            _ => panic!("{name}: {st:?}"),
        }
    }
    assert_eq!(differs, plant.len());
    let diags = r.diagnostics(&key);
    assert_eq!(diags.len(), plant.len());
    assert!(diags.iter().all(|d| d.code().as_str() == CHK0001.as_str()));
    // Simulation alone misses them: no pattern of the word sets all inputs of a lane.
    let pats = sc_check::patterns(o.seed, pairs.inputs.len() as u32, 1);
    let names: Vec<String> = pairs.inputs.iter().map(|q| key(&q.a.0).unwrap()).collect();
    let lane_hit = |l: usize| {
        let mine: Vec<u32> = (0..names.len() as u32)
            .filter(|&i| of_lane(&names[i as usize], l))
            .collect();
        (0..64).any(|p| mine.iter().all(|&i| pats.bit(i, p)))
    };
    assert!(plant.iter().all(|&l| !lane_hit(l)), "a lane is all ones");
}

#[test]
fn the_shared_check_gives_the_verdicts_of_the_check_at_any_thread_count() {
    let plant: Vec<usize> = (0..LANES).step_by(4).collect();
    let a = lanes(LANES, Adder::Ripple, &[]);
    let b = lanes(LANES, Adder::Sklansky, &plant);
    let pairs = paired(&a, &b);
    for local in [false, true] {
        let o = CheckOpts {
            sim_words: 1,
            local,
            members: if local { MEMBER_TRIES } else { 1 },
            ..opts()
        };
        let small = SharedOpts {
            pairs: 16,
            conflicts: 100,
            carries: craft_prove::Carries::None,
            ..SharedOpts::default()
        };
        let shared = determinism_check(|| {
            let (a, b) = ((&a.0, a.1), (&b.0, b.1));
            check_comb_shared(a, b, &pairs, (&o, &[], &small), &Job::default()).unwrap()
        });
        let r = run(&a, &b, &o);
        let kinds = |r: &sc_check::CheckReport| -> Vec<u8> {
            r.outputs.iter().map(|o| kind(&o.1)).collect()
        };
        assert_eq!(kinds(&shared), kinds(&r));
        assert_eq!(shared.asked, r.asked);
        for (k, (_, st)) in shared.outputs.iter().enumerate() {
            if let OutStatus::Differs(cex) = st {
                assert!(replay_differs(&a, &b, &pairs, k, cex), "{k}: {cex:?}");
            }
        }
        assert_eq!(
            shared.diagnostics(&id_key(&a.0)).len(),
            plant.len(),
            "one difference for each planted lane"
        );
    }
}

#[test]
fn complemented_input_literals_are_paired_and_reported_by_point() {
    // Every pair reads the input of the first circuit complemented: point value v is the
    // node !x in the first circuit and the node u in the second. z is the AND of !v0 and
    // !v1 on both sides, so it is equal only when the pairing keeps the complements. y is
    // the AND of all 16 x (all points 0) against the constant 0; SAT must report the points,
    // not the nodes, so the witness is all 0.
    let build = |b_side: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("c");
        let xs: Vec<Lit> = (0..16).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
        let (y, z) = if b_side {
            let z = ir.and(m, xs[0].not(), xs[1].not(), None).unwrap();
            (Lit::FALSE, z)
        } else {
            let y = xs
                .iter()
                .fold(Lit::TRUE, |acc, &x| ir.and(m, acc, x, None).unwrap());
            (y, ir.and(m, xs[0], xs[1], None).unwrap())
        };
        ir.add_output(m, "y", 0, y).unwrap();
        ir.add_output(m, "z", 0, z).unwrap();
        (ir, m)
    };
    let (a, b) = (build(false), build(true));
    let mut pairs = paired(&a, &b);
    for p in &mut pairs.inputs {
        p.a.1 = p.a.1.not();
    }
    let o = CheckOpts {
        sim_words: 1,
        ..opts()
    };
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        &o,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap();
    assert_eq!(*status(&r, port(&a, "z", 0)), OutStatus::Equal, "{r:?}");
    let OutStatus::Differs(cex) = status(&r, port(&a, "y", 0)) else {
        panic!("y differs: {r:?}");
    };
    assert!(cex.iter().all(|c| !c.1), "all points 0: {cex:?}");
    let k = r
        .outputs
        .iter()
        .position(|o| o.0 == port(&a, "y", 0))
        .unwrap();
    assert!(replay_differs(&a, &b, &pairs, k, cex));
    // Simulation alone misses y: no pattern of the word has all points 0.
    let pats = sc_check::patterns(o.seed, 16, 1);
    assert!((0..64).all(|p| (0..16).any(|i| pats.bit(i, p))));
}

#[test]
fn a_large_check_is_deterministic_at_any_thread_count() {
    // The restart path: the same report, planted differences and witnesses included.
    let plant: Vec<usize> = (0..LANES).step_by(16).collect();
    let a = lanes(LANES, Adder::Ripple, &[]);
    let b = lanes(LANES, Adder::Sklansky, &plant);
    let o = CheckOpts {
        sim_words: 1,
        ..opts()
    };
    let r = determinism_check(|| run(&a, &b, &o));
    let differs = r
        .outputs
        .iter()
        .filter(|o| matches!(o.1, OutStatus::Differs(_)))
        .count();
    assert_eq!(differs, plant.len());
}

#[test]
fn a_large_check_at_budget_zero_decides_nothing() {
    // No call gets a conflict, so nothing is merged by the solver across the restarts. The
    // sums of bits 0 to 3 read carries of the same structure in both adders and are hashed;
    // every other output is open.
    let a = lanes(LANES, Adder::Ripple, &[]);
    let b = lanes(LANES, Adder::Sklansky, &[]);
    let o = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let r = run(&a, &b, &o);
    assert!(r.exhausted);
    assert_eq!(r.outputs.len(), LANES * 9);
    let key = id_key(&a.0);
    assert_eq!(r.merged, 0, "{r:?}");
    for (point, st) in &r.outputs {
        let name = key(point).unwrap();
        let low = name.starts_with('s') && matches!(point, CutPoint::Port { bit, .. } if *bit < 4);
        let want = if low {
            OutStatus::Equal
        } else {
            OutStatus::Undecided
        };
        assert_eq!(*st, want, "{name}");
    }
    let diags = r.diagnostics(&key);
    assert_eq!(diags.len(), LANES * 5);
    assert!(diags.iter().all(|d| d.code().as_str() == CHK0002.as_str()));
}

// ---- escalation of undecided outputs ----

/// The options of a check whose calls stop at their first step (budget 0), so every output
/// that simulation does not decide is left open by the first query, with `escalation`
/// conflicts for the rounds of doubled budgets.
fn escalating(escalation: u64) -> CheckOpts {
    CheckOpts {
        budget: Budget::conflicts(0),
        escalation,
        members: MEMBER_TRIES,
        ..opts()
    }
}

/// `check_comb` of `a` and `b` and the conflicts its solver used.
fn run_counted(
    a: &(BitIr, BModuleId),
    b: &(BitIr, BModuleId),
    o: &CheckOpts,
) -> (sc_check::CheckReport, u64) {
    let pairs = paired(a, b);
    let mut solver = BatSolver::new();
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        o,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    (r, solver.stats().conflicts)
}

#[test]
fn escalation_decides_outputs_that_the_first_budget_leaves_open() {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    // Without escalation the first budget decides only the outputs that hashing proves
    // (`s[0]` to `s[3]`).
    let (r, _) = run_counted(&a, &b, &escalating(0));
    assert_eq!(r.outputs.len(), 9);
    let open = r
        .outputs
        .iter()
        .filter(|o| o.1 == OutStatus::Undecided)
        .count();
    assert_eq!(open, 5, "{r:?}");
    let diags = r.diagnostics(&id_key(&a.0));
    assert_eq!(diags.len(), 5);
    assert!(diags.iter().all(|d| d.code().as_str() == CHK0002.as_str()));
    // The rounds decide every output, as equal; the first queries were still exhausted.
    let (r, used) = run_counted(&a, &b, &escalating(1_000_000));
    assert!(r.all_equal(), "{r:?}");
    assert!(r.exhausted);
    assert!(used > 0);
    // The sweep merged nothing at budget 0; the rounds asked its open pairs again first.
    assert!(r.merged > 0, "{r:?}");
}

#[test]
fn escalation_asks_the_open_pairs_of_the_sweep_again() {
    // At budget 0 every candidate pair of the sweep is left open. After the outputs of a
    // round, the rounds ask them again in the cones of the outputs still undecided and merge
    // those proved equal: the internal carries of the two adders are equal.
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    let (r, _) = run_counted(&a, &b, &escalating(0));
    assert_eq!(r.merged, 0);
    let (r, _) = run_counted(&a, &b, &escalating(1_000_000));
    assert!(r.all_equal(), "{r:?}");
    let (sweep, _) = run_counted(
        &a,
        &b,
        &CheckOpts {
            members: MEMBER_TRIES,
            ..opts()
        },
    );
    // The rounds merged pairs of the sweep (every merge by SAT at budget 0 is theirs), at
    // least as many as a sweep with a budget large enough for each of them; hashing merges
    // the gates above them.
    assert!(sweep.merged >= 4, "{sweep:?}");
    assert!(r.merged >= sweep.merged, "{r:?} {sweep:?}");
    // The merges of the rounds are hashed into their fanouts.
    let (open, _) = run_counted(&a, &b, &escalating(0));
    assert!(r.hashed > open.hashed, "{r:?} {open:?}");
}

#[test]
fn escalation_stays_within_its_conflicts() {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    // What the whole escalation needs, and an allowance of a quarter of it.
    let (r, need) = run_counted(&a, &b, &escalating(1_000_000));
    assert!(r.all_equal(), "{r:?}");
    let allowance = need / 4;
    assert!(allowance > 8, "{need}");
    let (r, used) = run_counted(&a, &b, &escalating(allowance));
    // A call may run a few conflicts over its budget; the rounds never start a call whose
    // budget is above what is left.
    assert!(used <= allowance + 9, "{used} of {allowance}");
    assert!(
        r.outputs.iter().any(|o| o.1 == OutStatus::Undecided),
        "{r:?}"
    );
    // An allowance below the budget of the first round asks nothing again: the outputs that
    // hashing does not prove stay open.
    let (r, used) = run_counted(&a, &b, &escalating(1));
    assert_eq!(used, 0);
    let open = r
        .outputs
        .iter()
        .filter(|o| o.1 == OutStatus::Undecided)
        .count();
    assert_eq!(open, 5, "{r:?}");
}

#[test]
fn escalation_finds_a_planted_difference_with_a_witness_that_replays() {
    // Lane 1 differs only when all 16 of its inputs are 1, which the random patterns do not
    // hit, so only the solver can show it; its first query is exhausted.
    let a = lanes(2, Adder::Ripple, &[]);
    let b = lanes(2, Adder::Ripple, &[1]);
    let pairs = paired(&a, &b);
    let bad = port(&a, "cout1", 0);
    let (r, _) = run_counted(&a, &b, &escalating(0));
    assert_eq!(*status(&r, bad), OutStatus::Undecided);
    let (r, _) = run_counted(&a, &b, &escalating(1_000_000));
    let k = r.outputs.iter().position(|o| o.0 == bad).unwrap();
    let OutStatus::Differs(cex) = status(&r, bad) else {
        panic!("the planted difference is found: {r:?}");
    };
    assert!(replay_differs(&a, &b, &pairs, k, cex));
    let lane1: Vec<&(CutPoint, bool)> = cex
        .iter()
        .filter(|c| {
            let name = id_key(&a.0)(&c.0).unwrap();
            name.starts_with("a1[") || name.starts_with("b1[")
        })
        .collect();
    assert_eq!(lane1.len(), 16, "{cex:?}");
    assert!(
        lane1.iter().all(|c| c.1),
        "every input of lane 1 is 1: {cex:?}"
    );
    // Every other output is proved equal.
    for (p, st) in &r.outputs {
        if *p != bad {
            assert_eq!(*st, OutStatus::Equal, "{p:?}");
        }
    }
    let diags = r.diagnostics(&id_key(&a.0));
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code().as_str(), CHK0001.as_str());
    assert!(
        diags[0].message.contains("output `cout1[0]` differs"),
        "{}",
        diags[0].message
    );
}

#[test]
fn escalation_asks_a_set_against_a_reset_control_again() {
    let (a, b) = (
        ctrl_flop(SetReset::Reset, false),
        ctrl_flop(SetReset::Set, false),
    );
    let pin = CutPoint::Seq {
        seq: craft_bit::SeqId::new(0),
        pin: SeqPin::Async,
    };
    let (r, _) = run_counted(&a, &b, &escalating(0));
    assert_eq!(*status(&r, pin), OutStatus::Undecided);
    let (r, _) = run_counted(&a, &b, &escalating(1_000));
    let OutStatus::Differs(cex) = status(&r, pin) else {
        panic!("the control can fire: {r:?}");
    };
    assert!(cex.contains(&(port(&a, "rst", 0), true)), "{cex:?}");
}

#[test]
fn escalation_is_deterministic_at_any_thread_count() {
    let a = lanes(8, Adder::Ripple, &[]);
    let b = lanes(8, Adder::Sklansky, &[3]);
    let o = escalating(1_000_000);
    let (r, _) = determinism_check(|| run_counted(&a, &b, &o));
    let differs: Vec<CutPoint> = r
        .outputs
        .iter()
        .filter(|o| matches!(o.1, OutStatus::Differs(_)))
        .map(|o| o.0)
        .collect();
    assert_eq!(differs, vec![port(&a, "cout3", 0)], "{r:?}");
    assert_eq!(
        r.outputs
            .iter()
            .filter(|o| o.1 == OutStatus::Undecided)
            .count(),
        0
    );
}

// ---- local matching ----

/// An 8-bit ripple adder with a carry in `ci` and outputs `s[0..8]` and `cout`. With `as_ands` each XOR is built
/// from ANDs, `(x & !y) | (!x & y)`, so the circuit has the function of the plain one and
/// other nodes. With `bad` the carry of that bit is an AND of the operands only (a planted
/// difference that random patterns see).
fn ripple(as_ands: bool, bad: Option<usize>) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("r");
    let xor = |ir: &mut BitIr, x: Lit, y: Lit| {
        if as_ands {
            let l = ir.and(m, x, y.not(), None).unwrap();
            let r = ir.and(m, x.not(), y, None).unwrap();
            or(ir, m, l, r)
        } else {
            ir.xor(m, x, y, None).unwrap()
        }
    };
    let a: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let b: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "b", i).unwrap()).collect();
    let mut c = ir.add_input(m, "ci", 0).unwrap();
    for i in 0..8 {
        let p = xor(&mut ir, a[i], b[i]);
        let s = xor(&mut ir, p, c);
        ir.add_output(m, "s", i as u32, s).unwrap();
        let g = ir.and(m, a[i], b[i], None).unwrap();
        let t = ir.and(m, p, c, None).unwrap();
        c = if bad == Some(i) {
            g
        } else {
            or(&mut ir, m, g, t)
        };
    }
    ir.add_output(m, "cout", 0, c).unwrap();
    (ir, m)
}

fn local(on: bool) -> CheckOpts {
    CheckOpts {
        budget: Budget::conflicts(0),
        local: on,
        ..opts()
    }
}

#[test]
fn local_matching_proves_a_restructured_circuit_without_sat() {
    let a = ripple(false, None);
    let b = ripple(true, None);
    // At budget 0 no SAT call decides anything: without local matching every output that is
    // not the same literal stays open.
    let (r, _) = run_counted(&a, &b, &local(false));
    assert!(
        r.outputs.iter().any(|o| o.1 == OutStatus::Undecided),
        "{r:?}"
    );
    // Each XOR built from ANDs closes on merged points and matches the XOR of the first
    // circuit (16 of them), and the gates of the plain structure are hashed, so every node is
    // merged and every output is the same literal.
    let (r, used) = run_counted(&a, &b, &local(true));
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(used, 0, "no conflict was needed");
    assert_eq!(r.merged, 16, "{r:?}");
}

#[test]
fn local_matching_never_merges_a_difference() {
    // The carry of bit 3 is wrong in the second circuit: local matching must leave every
    // node that reads it alone, and the difference is found and replayed.
    let a = ripple(false, None);
    let b = ripple(true, Some(3));
    let o = CheckOpts {
        local: true,
        ..opts()
    };
    let pairs = paired(&a, &b);
    let r = run(&a, &b, &o);
    for (k, (p, st)) in r.outputs.iter().enumerate() {
        let name = id_key(&a.0)(p).unwrap();
        let low = ["s[0]", "s[1]", "s[2]", "s[3]"].contains(&name.as_str());
        if low {
            assert_eq!(*st, OutStatus::Equal, "{name}");
        } else {
            let OutStatus::Differs(cex) = st else {
                panic!("{name} differs: {r:?}");
            };
            assert!(replay_differs(&a, &b, &pairs, k, cex), "{name}");
        }
    }
}

/// Inputs `a`, `b`, `c`, `d[0..4]`; output `p` is `a & b`, and `y[i]` is `x | d[i]` where `x`
/// is `a & ((b ^ c) ^ c)`, a second node of the function of `p` built on another structure.
fn redundant() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("r");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let p = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    let t = ir.xor(m, b, c, None).unwrap();
    let u = ir.xor(m, t, c, None).unwrap();
    let x = ir.and(m, a, u, None).unwrap();
    for i in 0..4 {
        let d = ir.add_input(m, "d", i).unwrap();
        let y = or(&mut ir, m, x, d);
        ir.add_output(m, "y", i, y).unwrap();
    }
    (ir, m)
}

#[test]
fn a_copy_is_hashed_before_the_first_circuit_is_reduced() {
    // The first circuit holds `x` and `p`, two nodes of one function. The second circuit, a
    // copy, is hashed onto it gate for gate before the reduction, so it meets no class: the
    // reduction asks nothing and the check makes no SAT call. (A second circuit that reads
    // `p` where the first reads `x` needs the reduction; see the next test.)
    let (a, b) = (redundant(), redundant());
    let o = CheckOpts {
        local: true,
        members: MEMBER_TRIES,
        ..opts()
    };
    let pairs = paired(&a, &b);
    let mut solver = BatSolver::new();
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        &o,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(solver.stats().calls, 0, "{r:?}");
    assert_eq!(r.merged, 0, "{r:?}");
    assert_eq!(r.hashed, 8, "{r:?}");
}

/// [`redundant`] without its second structure: `y[i]` is `p | d[i]`.
fn plain() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("r");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    ir.add_input(m, "c", 0).unwrap();
    let p = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    for i in 0..4 {
        let d = ir.add_input(m, "d", i).unwrap();
        let y = or(&mut ir, m, p, d);
        ir.add_output(m, "y", i, y).unwrap();
    }
    (ir, m)
}

#[test]
fn only_the_classes_that_the_second_circuit_meets_are_reduced() {
    // `u` of the first circuit equals the input `b`, but no gate of the second circuit is in
    // that class, so `u` is not asked; `x` is asked against `p` (one call), and every `y[i]`
    // of the second circuit, which reads `p`, then matches the `y[i]` of the first, which
    // reads `x`, locally.
    let (a, b) = (redundant(), plain());
    let o = CheckOpts {
        local: true,
        members: MEMBER_TRIES,
        ..opts()
    };
    let pairs = paired(&a, &b);
    let mut solver = BatSolver::new();
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        &o,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(solver.stats().calls, 1, "{r:?}");
}

#[test]
fn the_class_of_the_constant_is_not_reduced() {
    // On one word of patterns the wide ANDs of the chain read 0, so they share the class of
    // the constant. That class is not reduced (its members are rarely equal and slow to
    // refute): the second circuit, the same ANDs on another structure, is matched with 1
    // SAT call, where reducing the class of the constant too asks 37.
    let (a, b) = (wide_and(16, Some(16), None), wide_and_pairs());
    let o = CheckOpts {
        sim_words: 1,
        local: true,
        members: MEMBER_TRIES,
        ..opts()
    };
    let pairs = paired(&a, &b);
    let mut solver = BatSolver::new();
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        &o,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(solver.stats().calls, 1, "{r:?}");
}

#[test]
fn outputs_left_open_with_local_matching_are_asked_again_without_it() {
    // At budget 0 the two adders are not matched locally (other structures) and their
    // outputs stay open, so a second check without the reduction and local matching asks
    // them again: the calls are those of that plain check and more.
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    let o = |local: bool| CheckOpts {
        budget: Budget::conflicts(0),
        local,
        members: MEMBER_TRIES,
        ..opts()
    };
    let calls = |o: &CheckOpts| {
        let pairs = paired(&a, &b);
        let mut solver = BatSolver::new();
        let r = check_comb(
            (&a.0, a.1),
            (&b.0, b.1),
            &pairs,
            o,
            &mut solver,
            &Job::default(),
        )
        .unwrap();
        assert!(
            r.outputs.iter().any(|x| x.1 == OutStatus::Undecided),
            "{r:?}"
        );
        solver.stats().calls
    };
    let (with, plain) = (calls(&o(true)), calls(&o(false)));
    assert!(with > plain, "{with} {plain}");
}

#[test]
fn a_difference_simulation_does_not_see_is_found_with_every_step_on() {
    // The setup of stage `map` and synth.check: 16 words, 1000 conflicts a call, the default
    // escalation, 16 members, reduction and local matching, and the second check. The carry
    // out of lane 1 differs only when all 16 inputs of the lane are 1, which no pattern
    // hits, so no step may merge it away: the difference is found by SAT and replayed.
    let a = lanes(2, Adder::Ripple, &[]);
    let b = lanes(2, Adder::Ripple, &[1]);
    let o = CheckOpts {
        sim_words: 16,
        budget: Budget::conflicts(1000),
        escalation: 4_194_304,
        members: MEMBER_TRIES,
        local: true,
        seed: 11,
    };
    let pairs = paired(&a, &b);
    let r = run(&a, &b, &o);
    let bad = port(&a, "cout1", 0);
    let k = r.outputs.iter().position(|x| x.0 == bad).unwrap();
    let OutStatus::Differs(cex) = status(&r, bad) else {
        panic!("cout1 differs: {r:?}");
    };
    assert!(replay_differs(&a, &b, &pairs, k, cex));
    let key = id_key(&a.0);
    let lane1: Vec<&(CutPoint, bool)> = cex
        .iter()
        .filter(|c| {
            let n = key(&c.0).unwrap();
            n.starts_with("a1[") || n.starts_with("b1[")
        })
        .collect();
    assert_eq!(lane1.len(), 16, "{cex:?}");
    assert!(
        lane1.iter().all(|c| c.1),
        "every input of lane 1 is 1: {cex:?}"
    );
    for (p, st) in &r.outputs {
        if *p != bad {
            assert_eq!(*st, OutStatus::Equal, "{}", key(p).unwrap());
        }
    }
    let diags = r.diagnostics(&key);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code().as_str(), CHK0001.as_str());
    assert!(
        diags[0]
            .message
            .contains("output `cout1[0]` differs; counterexample: "),
        "{}",
        diags[0].message
    );
}

#[test]
fn both_checks_share_one_escalation_allowance() {
    // At budget 0 every conflict is spent by the escalation. With local matching the first
    // check leaves outputs open and the second check runs; together they stay within the
    // allowance of the module (a call may run a few conflicts over its budget).
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    let o = |escalation: u64| CheckOpts {
        budget: Budget::conflicts(0),
        escalation,
        members: MEMBER_TRIES,
        local: true,
        ..opts()
    };
    let (r, need) = run_counted(&a, &b, &o(1_000_000));
    assert!(r.all_equal(), "{r:?}");
    let allowance = need / 3;
    let (r, used) = run_counted(&a, &b, &o(allowance));
    assert!(used <= allowance + 9, "{used} of {allowance}");
    assert!(
        r.outputs.iter().any(|x| x.1 == OutStatus::Undecided),
        "{r:?}"
    );
}

#[test]
fn a_cut_literal_of_another_module_is_chk0103() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    let other = ir.add_module("other");
    let x = ir.add_input(other, "x", 0).unwrap();
    let mut cut = comb_cut(&ir, m);
    let pats = Patterns::from_bits(&[true, false]);
    assert!(simulate(&ir, m, &cut, &pats).is_ok());
    cut.outputs.push((cut.outputs[0].0, x));
    let err = simulate(&ir, m, &cut, &pats).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0103.as_str());
    assert!(
        err.message.contains(&format!(
            "a cut output uses {}, which is in another module",
            x.node()
        )),
        "{}",
        err.message
    );
}

#[test]
fn a_gate_that_reads_another_module_is_chk0106() {
    // The builders refuse such a gate, so the value is rebuilt from tables in which the gate
    // has moved to the module `other`, as a damaged checkpoint would load.
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let other = ir.add_module("other");
    let moved = craft_bit::fuzz::with_node_module(&ir, g.node(), other);
    assert_eq!(moved.nodes_of(other), vec![g.node()]);
    let cut = comb_cut(&moved, other);
    assert!(cut.inputs.is_empty() && cut.outputs.is_empty());
    let err = simulate(&moved, other, &cut, &Patterns::from_bits(&[])).unwrap_err();
    assert_eq!(err.code().as_str(), CHK0106.as_str());
    assert!(
        err.message.contains(&format!(
            "{} uses {}, which is in another module",
            g.node(),
            a.node()
        )),
        "{}",
        err.message
    );
    // The same module in its own place simulates.
    let cut = comb_cut(&ir, m);
    assert!(simulate(&ir, m, &cut, &Patterns::from_bits(&[true, true])).is_ok());
}

// ---- early stop ----

fn run_stop(
    a: &(BitIr, BModuleId),
    b: &(BitIr, BModuleId),
    o: &CheckOpts,
    stop: Stop,
) -> sc_check::CheckReport {
    let pairs = paired(a, b);
    check_comb_stop(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        o,
        stop,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
}

const FIRST: Stop = Stop {
    first_undecided: true,
};

#[test]
fn the_check_stops_at_the_first_undecided_output() {
    // Budget 0 leaves every output open. The plain check asks all of them; the stopping
    // check asks the first and leaves the rest unasked, still not proved.
    let a = lanes(64, Adder::Ripple, &[]);
    let b = lanes(64, Adder::Sklansky, &[]);
    let o = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let full = run(&a, &b, &o);
    assert_eq!(full.asked, 64 * 9);
    assert!(!full.stopped);
    let r = run_stop(&a, &b, &o, FIRST);
    assert_eq!(r.asked, 1, "{r:?}");
    assert!(r.stopped);
    assert_eq!(r.outputs.len(), 64 * 9);
    assert!(r.outputs.iter().all(|o| o.1 == OutStatus::Undecided));
    assert!(!r.all_equal());
}

#[test]
fn a_fully_decided_check_is_the_same_with_a_stop() {
    // A planted difference in lane 3 that simulation cannot see; the budget decides every
    // output, so the stop never fires and the report equals the plain check.
    let a = lanes(8, Adder::Ripple, &[]);
    let b = lanes(8, Adder::Sklansky, &[3]);
    let o = opts();
    let full = run(&a, &b, &o);
    let r = run_stop(&a, &b, &o, FIRST);
    assert!(!r.stopped);
    assert_eq!(r.outputs, full.outputs);
    assert_eq!(r.asked, 8 * 9);
    // The equal pair is accepted, not stopped.
    let (c, d) = (lanes(8, Adder::Ripple, &[]), lanes(8, Adder::Sklansky, &[]));
    assert!(run_stop(&c, &d, &o, FIRST).all_equal());
}

#[test]
fn a_difference_shown_by_simulation_after_a_stop_is_reported() {
    // Output `s0` of two different adders needs the solver and stays open at budget 0, so the
    // check stops there. The last output, an input against its complement, differs on every
    // pattern: simulation still shows it.
    let (mut a, ma) = lanes(1, Adder::Ripple, &[]);
    let (mut b, mb) = lanes(1, Adder::Sklansky, &[]);
    let xa = a.add_input(ma, "z", 0).unwrap();
    let xb = b.add_input(mb, "z", 0).unwrap();
    a.add_output(ma, "zz", 0, xa).unwrap();
    b.add_output(mb, "zz", 0, xb.not()).unwrap();
    let o = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let r = run_stop(&(a, ma), &(b, mb), &o, FIRST);
    assert!(r.stopped);
    assert_eq!(r.asked, 1, "{r:?}");
    let (_, last) = r.outputs.last().unwrap();
    assert!(matches!(last, OutStatus::Differs(_)), "{last:?}");
    assert_eq!(r.outputs[0].1, OutStatus::Undecided);
}

// ---- structural hashing and rounds ----

/// [`ripple`] with the XOR of the operands of bit `at` built from ANDs, `(x & !y) | (!x & y)`:
/// the function of the plain adder with three other gates in one place.
fn ripple_one(at: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("r");
    let a: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let b: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "b", i).unwrap()).collect();
    let mut c = ir.add_input(m, "ci", 0).unwrap();
    for i in 0..8 {
        let p = if i == at {
            let l = ir.and(m, a[i], b[i].not(), None).unwrap();
            let r = ir.and(m, a[i].not(), b[i], None).unwrap();
            or(&mut ir, m, l, r)
        } else {
            ir.xor(m, a[i], b[i], None).unwrap()
        };
        let s = ir.xor(m, p, c, None).unwrap();
        ir.add_output(m, "s", i as u32, s).unwrap();
        let g = ir.and(m, a[i], b[i], None).unwrap();
        let t = ir.and(m, p, c, None).unwrap();
        c = or(&mut ir, m, g, t);
    }
    ir.add_output(m, "cout", 0, c).unwrap();
    (ir, m)
}

/// `check_comb` of `a` and `b` and the solver calls it made.
fn run_calls(
    a: &(BitIr, BModuleId),
    b: &(BitIr, BModuleId),
    o: &CheckOpts,
) -> (sc_check::CheckReport, u64) {
    let pairs = paired(a, b);
    let mut solver = BatSolver::new();
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        o,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    (r, solver.stats().calls)
}

#[test]
fn a_copy_is_proved_by_hashing_without_a_solver_call() {
    // Budget 0 decides nothing by SAT; every gate of the copy has the fanins of its original,
    // so every output is the same literal.
    let (a, b) = (ripple(false, None), ripple(false, None));
    let o = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let (r, calls) = run_calls(&a, &b, &o);
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(calls, 0, "{r:?}");
    assert_eq!(r.hashed, 8 * 5, "{r:?}");
    assert!(!r.exhausted);
}

#[test]
fn a_merge_proved_by_sat_is_hashed_into_its_fanouts() {
    // One XOR of bit 3 is built from ANDs. Its output is proved equal to the XOR of the first
    // circuit by one solver call; every gate above it then has the fanins of its original and
    // is merged by hashing, so the carries and sums of bits 3 to 7 need no call.
    let a = ripple(false, None);
    let b = ripple_one(3);
    let (r, calls) = run_calls(&a, &b, &opts());
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(r.merged, 1, "{r:?}");
    assert_eq!(calls, 1, "{r:?}");
    // The 39 other gates have the shape of their original.
    assert_eq!(r.hashed, 8 * 5 - 1, "{r:?}");
}

#[test]
fn hashing_moves_the_complements_of_an_xor_to_its_output() {
    // `y = !(!x0 ^ x1)` is `x0 ^ x1`, and `z = (x0 & x1) & !x0` is 0, which is not one level
    // deep: hashing proves `y` and leaves `z` to the solver.
    let build = |twisted: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("x");
        let x0 = ir.add_input(m, "x", 0).unwrap();
        let x1 = ir.add_input(m, "x", 1).unwrap();
        let y = if twisted {
            ir.xor(m, x0.not(), x1, None).unwrap().not()
        } else {
            ir.xor(m, x0, x1, None).unwrap()
        };
        ir.add_output(m, "y", 0, y).unwrap();
        let z = if twisted {
            let w = ir.and(m, x0, x1, None).unwrap();
            ir.and(m, w, x0.not(), None).unwrap()
        } else {
            Lit::FALSE
        };
        ir.add_output(m, "z", 0, z).unwrap();
        (ir, m)
    };
    let (a, b) = (build(false), build(true));
    let o = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let (r, _) = run_calls(&a, &b, &o);
    assert_eq!(*status(&r, port(&a, "y", 0)), OutStatus::Equal, "{r:?}");
    assert_eq!(r.hashed, 1, "{r:?}");
    assert_eq!(*status(&r, port(&a, "z", 0)), OutStatus::Undecided, "{r:?}");
}

/// Inputs `x[0..16]`; output `y` is the AND of all of them, as `x0`, then `x1 & x2`,
/// `x3 & x4` and so on joined in turn, and `x15` last: the node after each pair is the AND
/// of the first `2k + 1` inputs, a node of the chain of [`wide_and`] on another structure.
fn wide_and_pairs() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("w");
    let xs: Vec<Lit> = (0..16).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    let mut acc = xs[0];
    for k in (1..15).step_by(2) {
        let p = ir.and(m, xs[k], xs[k + 1], None).unwrap();
        acc = ir.and(m, acc, p, None).unwrap();
    }
    let y = ir.and(m, acc, xs[15], None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "z", 0, Lit::FALSE).unwrap();
    (ir, m)
}

#[test]
fn a_node_refuted_against_its_representative_is_asked_again_after_the_classes_split() {
    // On one word of patterns the ANDs of six or more inputs read 0, so they share the class
    // of the constant, the representative. With one member, a node refuted against the
    // constant is asked again in the next round, when the counterexamples have split the
    // class, until it meets the node of the chain it equals: every one is merged, as with the
    // member search.
    let a = wide_and(16, Some(16), None);
    let b = wide_and_pairs();
    let one = |members: u32| {
        run(
            &a,
            &b,
            &CheckOpts {
                sim_words: 1,
                members,
                ..opts()
            },
        )
    };
    let (r1, r16) = (one(1), one(MEMBER_TRIES));
    assert!(r1.all_equal(), "{r1:?}");
    assert!(r16.all_equal(), "{r16:?}");
    // The 7 nodes after a pair have an equal node in the chain; the last AND then has the
    // fanins of the last node of the chain and is hashed.
    assert_eq!(r16.merged, 7, "{r16:?}");
    assert_eq!(r1.merged, 7, "{r1:?}");
    assert_eq!(r16.rounds, 1, "{r16:?}");
    assert!(r1.rounds > 1, "{r1:?}");
}

#[test]
fn a_planted_difference_is_found_and_replayed_through_hashing() {
    // Lane 1 of the second circuit differs only when its 16 inputs are 1. Everything else is
    // the same structure and is hashed; the planted XOR is not, and SAT finds the witness.
    let a = lanes(2, Adder::Ripple, &[]);
    let b = lanes(2, Adder::Ripple, &[1]);
    let pairs = paired(&a, &b);
    let (r, _) = run_calls(&a, &b, &opts());
    assert!(r.hashed > 0, "{r:?}");
    for (k, (p, st)) in r.outputs.iter().enumerate() {
        let name = id_key(&a.0)(p).unwrap();
        if name == "cout1[0]" {
            let OutStatus::Differs(cex) = st else {
                panic!("{name} differs: {r:?}");
            };
            assert!(replay_differs(&a, &b, &pairs, k, cex), "{name}");
        } else {
            assert_eq!(*st, OutStatus::Equal, "{name}");
        }
    }
}

#[test]
fn a_gate_of_the_second_circuit_follows_an_earlier_copy_into_its_merge() {
    // The first circuit computes `x0 ^ x1` once for both outputs. The second builds it from
    // ANDs twice, as two copies of one structure that the first circuit does not have. The
    // second copy is hashed onto the first (no candidate is needed); the first copy is
    // proved equal to the XOR by one solver call, and the second follows it, so both outputs
    // are the same literal.
    let first = {
        let mut ir = BitIr::new();
        let m = ir.add_module("x");
        let x0 = ir.add_input(m, "x", 0).unwrap();
        let x1 = ir.add_input(m, "x", 1).unwrap();
        let y = ir.xor(m, x0, x1, None).unwrap();
        ir.add_output(m, "y", 0, y).unwrap();
        ir.add_output(m, "y", 1, y).unwrap();
        (ir, m)
    };
    let second = {
        let mut ir = BitIr::new();
        let m = ir.add_module("x");
        let x0 = ir.add_input(m, "x", 0).unwrap();
        let x1 = ir.add_input(m, "x", 1).unwrap();
        for k in 0..2 {
            let l = ir.and(m, x0, x1.not(), None).unwrap();
            let r = ir.and(m, x0.not(), x1, None).unwrap();
            let y = or(&mut ir, m, l, r);
            ir.add_output(m, "y", k, y).unwrap();
        }
        (ir, m)
    };
    let (r, calls) = run_calls(&first, &second, &opts());
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(r.hashed, 3, "{r:?}");
    assert_eq!(r.merged, 1, "{r:?}");
    assert_eq!(calls, 1, "{r:?}");
}

#[test]
fn hashing_and_rounds_are_deterministic() {
    let a = wide_and(16, Some(16), None);
    let b = wide_and_pairs();
    let o = CheckOpts {
        sim_words: 1,
        ..opts()
    };
    let first = run_calls(&a, &b, &o);
    assert_eq!(determinism_check(|| run_calls(&a, &b, &o)), first);
    let (c, d) = (ripple(false, None), ripple_one(5));
    let first = run_calls(&c, &d, &opts());
    assert_eq!(determinism_check(|| run_calls(&c, &d, &opts())), first);
}

// ---- decisions in the cones of the query ----

/// A solver that notes, at each call, the variables that the search may decide on and the
/// variables it holds.
struct Watching {
    inner: BatSolver,
    calls: Vec<(u32, u32)>,
}

impl SatSolver for Watching {
    fn name(&self) -> &'static str {
        "watching"
    }
    fn new_var(&mut self) -> craft_sat::Var {
        self.inner.new_var()
    }
    fn num_vars(&self) -> u32 {
        self.inner.num_vars()
    }
    fn add_clause(&mut self, lits: &[craft_sat::Lit]) {
        self.inner.add_clause(lits);
    }
    fn solve(
        &mut self,
        assumptions: &[craft_sat::Lit],
        budget: Budget,
        job: &Job,
    ) -> Result<craft_sat::SatResult, craft_api::diag::Diagnostic> {
        self.calls
            .push((self.inner.decision_vars(), self.inner.num_vars()));
        self.inner.solve(assumptions, budget, job)
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn restrict_decisions(&mut self, vars: &[craft_sat::Var]) {
        self.inner.restrict_decisions(vars);
    }
    fn decision_vars(&self) -> u32 {
        self.inner.decision_vars()
    }
    fn stats(&self) -> craft_sat::SatStats {
        self.inner.stats()
    }
}

/// The most variables the search may decide on at a call of a check of `n` independent adders,
/// the variables the solver held then, and whether every output is equal.
fn most_decision_vars(n: usize) -> (u32, u32, bool) {
    let a = lanes(n, Adder::Ripple, &[]);
    let b = lanes(n, Adder::Sklansky, &[]);
    let pairs = paired(&a, &b);
    let mut solver = Watching {
        inner: BatSolver::new(),
        calls: Vec::new(),
    };
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &pairs,
        &opts(),
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    let (dec, held) = solver
        .calls
        .iter()
        .fold((0, 0), |(d, h), c| (d.max(c.0), h.max(c.1)));
    (dec, held, r.all_equal())
}

#[test]
fn a_call_decides_on_the_variables_of_its_cones_only() {
    // The lanes share no input. A query of one lane has the cones of that lane to decide on, so
    // the most variables decided on in a check of three lanes is that of a check of one,
    // while the solver holds more of them (the other lanes, loaded by earlier queries).
    let (one, held_one, equal) = most_decision_vars(1);
    assert!(equal);
    let (three, held_three, equal) = most_decision_vars(3);
    assert!(equal);
    assert!(one > 0 && one <= held_one);
    assert_eq!(three, one);
    assert!(held_three > held_one, "{held_three} against {held_one}");
}

/// `Watching` without its `restrict_decisions` and `lift_decisions`: it takes the defaults of
/// the trait, so the search decides over every clause.
struct Plain {
    inner: BatSolver,
}

impl SatSolver for Plain {
    fn name(&self) -> &'static str {
        "plain"
    }
    fn new_var(&mut self) -> craft_sat::Var {
        self.inner.new_var()
    }
    fn num_vars(&self) -> u32 {
        self.inner.num_vars()
    }
    fn add_clause(&mut self, lits: &[craft_sat::Lit]) {
        self.inner.add_clause(lits);
    }
    fn solve(
        &mut self,
        assumptions: &[craft_sat::Lit],
        budget: Budget,
        job: &Job,
    ) -> Result<craft_sat::SatResult, craft_api::diag::Diagnostic> {
        self.inner.solve(assumptions, budget, job)
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn stats(&self) -> craft_sat::SatStats {
        self.inner.stats()
    }
}

/// The kind of a status: a witness may differ between two searches, the verdict may not.
fn kind(s: &OutStatus) -> u8 {
    match s {
        OutStatus::Equal => 0,
        OutStatus::Differs(_) => 1,
        OutStatus::Undecided => 2,
    }
}

/// A pair of circuits with the options of its check, and its name.
type Case = (
    &'static str,
    (BitIr, BModuleId),
    (BitIr, BModuleId),
    CheckOpts,
);

#[test]
fn restricting_the_decisions_does_not_change_a_verdict() {
    // The planted differences, a hashed copy, an escalation and an equal pair with local
    // matching on, each through a solver that restricts its decisions to the cones of the
    // query and through one that does not. The statuses of the outputs are the same, and every
    // witness of either replays.
    let plant: Vec<usize> = (0..LANES).step_by(4).collect();
    let cases: Vec<Case> = vec![
        (
            "planted lanes across restarts",
            lanes(LANES, Adder::Ripple, &[]),
            lanes(LANES, Adder::Sklansky, &plant),
            CheckOpts {
                sim_words: 1,
                ..opts()
            },
        ),
        (
            "planted lane through escalation",
            lanes(2, Adder::Ripple, &[]),
            lanes(2, Adder::Ripple, &[1]),
            escalating(1_000_000),
        ),
        (
            "planted lane through hashing",
            lanes(2, Adder::Ripple, &[]),
            lanes(2, Adder::Ripple, &[1]),
            opts(),
        ),
        (
            "equal pair with local matching",
            ripple(false, None),
            ripple(true, None),
            CheckOpts {
                local: true,
                ..opts()
            },
        ),
        (
            "equal adders",
            lanes(3, Adder::Ripple, &[]),
            lanes(3, Adder::Sklansky, &[]),
            opts(),
        ),
    ];
    let mut restricted_somewhere = false;
    for (name, a, b, o) in &cases {
        let pairs = paired(a, b);
        let mut watching = Watching {
            inner: BatSolver::new(),
            calls: Vec::new(),
        };
        let with = check_comb(
            (&a.0, a.1),
            (&b.0, b.1),
            &pairs,
            o,
            &mut watching,
            &Job::default(),
        )
        .unwrap();
        restricted_somewhere |= watching.calls.iter().any(|c| c.0 < c.1);
        let mut plain = Plain {
            inner: BatSolver::new(),
        };
        let without = check_comb(
            (&a.0, a.1),
            (&b.0, b.1),
            &pairs,
            o,
            &mut plain,
            &Job::default(),
        )
        .unwrap();
        let kinds = |r: &sc_check::CheckReport| -> Vec<u8> {
            r.outputs.iter().map(|x| kind(&x.1)).collect()
        };
        assert_eq!(kinds(&with), kinds(&without), "{name}");
        // Within the budget the same pairs are proved, so the same nodes are merged and hashed;
        // different decision orders may emit different counterexamples and take another round.
        assert_eq!(
            (with.merged, with.hashed, with.exhausted),
            (without.merged, without.hashed, without.exhausted),
            "{name}"
        );
        for r in [&with, &without] {
            for (k, (_, st)) in r.outputs.iter().enumerate() {
                if let OutStatus::Differs(cex) = st {
                    assert!(replay_differs(a, b, &pairs, k, cex), "{name}: output {k}");
                }
            }
        }
    }
    assert!(restricted_somewhere, "no call was restricted");
}

// ---- simulation only ----

fn simulated(
    a: &(BitIr, BModuleId),
    b: &(BitIr, BModuleId),
    o: &CheckOpts,
) -> sc_check::CheckReport {
    check_simulated((&a.0, a.1), (&b.0, b.1), &paired(a, b), o).unwrap()
}

/// Mutation: `check_simulated` reports an output `Equal` when no pattern differs: the first
/// assertion fails.
#[test]
fn simulation_only_proves_nothing_and_finds_what_the_patterns_show() {
    let a = adder(Adder::Ripple, None);
    // Equal circuits: every output stays open, none is proved and none differs.
    let r = simulated(&a, &adder(Adder::Sklansky, None), &opts());
    assert_eq!(r.outputs.len(), 9);
    assert!(
        r.outputs.iter().all(|o| o.1 == OutStatus::Undecided),
        "{r:?}"
    );
    assert_eq!((r.merged, r.hashed, r.rounds), (0, 0, 0));
    // A swapped gate that many patterns show: a replayable counterexample.
    let b = adder(Adder::Ripple, Some(5));
    let pairs = paired(&a, &b);
    let o = CheckOpts {
        sim_words: 16,
        ..opts()
    };
    let r = simulated(&a, &b, &o);
    let bad = port(&a, "s", 5);
    for (k, (point, st)) in r.outputs.iter().enumerate() {
        if *point == bad {
            let OutStatus::Differs(cex) = st else {
                panic!("s[5] should differ, got {st:?}");
            };
            assert!(replay_differs(&a, &b, &pairs, k, cex));
        } else {
            assert_eq!(*st, OutStatus::Undecided, "{point:?}");
        }
    }
}

#[test]
fn simulation_only_misses_a_difference_that_only_the_solver_finds() {
    // A carry out that is wrong when all 16 inputs are 1: four words of patterns do not see it.
    let (ok, planted) = (lanes(1, Adder::Ripple, &[]), lanes(1, Adder::Ripple, &[0]));
    let r = simulated(&ok, &planted, &opts());
    assert!(
        r.outputs.iter().all(|o| o.1 == OutStatus::Undecided),
        "{r:?}"
    );
    let r = run(&ok, &planted, &opts());
    assert!(
        r.outputs
            .iter()
            .any(|o| matches!(o.1, OutStatus::Differs(_))),
        "{r:?}"
    );
}

#[test]
fn simulation_only_is_the_same_at_any_thread_count() {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, Some(6));
    let o = CheckOpts {
        sim_words: 16,
        ..opts()
    };
    let r = determinism_check(|| simulated(&a, &b, &o));
    assert!(
        r.outputs
            .iter()
            .any(|o| matches!(o.1, OutStatus::Differs(_)))
    );
}

/// A 64-bit mux bank enabled by a 16-input rare AND: `(rare & d[k]) | (!rare & q[k])` against
/// `q[k] ^ (rare & (d[k] ^ q[k]))` with a tree-structured `rare` on the second side. With `plant`
/// set, output `k` has `d[k]` inverted on the second side so that bit differs only when `rare`
/// holds.
fn rare_enable_bank(plant: Option<usize>) -> ((BitIr, BModuleId), (BitIr, BModuleId)) {
    let build = |xor_form: bool, plant: Option<usize>| {
        let mut ir = BitIr::new();
        let m = ir.add_module("bank");
        let e: Vec<Lit> = (0..16).map(|i| ir.add_input(m, "e", i).unwrap()).collect();
        let d: Vec<Lit> = (0..64).map(|i| ir.add_input(m, "d", i).unwrap()).collect();
        let q: Vec<Lit> = (0..64).map(|i| ir.add_input(m, "q", i).unwrap()).collect();
        let rare = if xor_form {
            let mut layer = e;
            while layer.len() > 1 {
                layer = layer
                    .chunks(2)
                    .map(|c| {
                        if c.len() == 2 {
                            ir.and(m, c[0], c[1], None).unwrap()
                        } else {
                            c[0]
                        }
                    })
                    .collect();
            }
            layer[0]
        } else {
            e[1..]
                .iter()
                .fold(e[0], |acc, &x| ir.and(m, acc, x, None).unwrap())
        };
        for k in 0..64 {
            let dk = if plant == Some(k) { d[k].not() } else { d[k] };
            let y = if xor_form {
                let diff = ir.xor(m, dk, q[k], None).unwrap();
                let gated = ir.and(m, rare, diff, None).unwrap();
                ir.xor(m, q[k], gated, None).unwrap()
            } else {
                let hi = ir.and(m, rare, dk, None).unwrap();
                let lo = ir.and(m, rare.not(), q[k], None).unwrap();
                or(&mut ir, m, hi, lo)
            };
            ir.add_output(m, "y", k as u32, y).unwrap();
        }
        (ir, m)
    };
    (build(false, None), build(true, plant))
}

#[test]
fn rare_enable_bank_resimulates_counterexamples_before_more_sat_calls() {
    // One word of random patterns misses `rare`, so the muxes and intermediate gates fall into
    // the classes of `q[k]` and constant `0`. Without immediate cone resimulation each of the 64
    // bits repeats the same SAT refutation against every member (hundreds of calls).
    let (a, b) = rare_enable_bank(None);
    let o = CheckOpts {
        sim_words: 1,
        local: true,
        members: MEMBER_TRIES,
        ..opts()
    };
    let (r, calls) = run_calls(&a, &b, &o);
    assert!(r.all_equal(), "{r:?}");
    assert!(
        calls < 180,
        "expected resimulation to prune false pairs, got {calls} SAT calls"
    );

    // A planted bug inside the rare bank is still found and replayed.
    let (a, b) = rare_enable_bank(Some(42));
    let pairs = paired(&a, &b);
    let (r, _) = run_calls(&a, &b, &o);
    let bad = port(&a, "y", 42);
    for (k, (p, st)) in r.outputs.iter().enumerate() {
        if *p == bad {
            let OutStatus::Differs(cex) = st else {
                panic!("y[42] should differ: {st:?}");
            };
            assert!(replay_differs(&a, &b, &pairs, k, cex));
        } else {
            assert_eq!(*st, OutStatus::Equal, "{p:?}");
        }
    }
}

/// Balanced tree of muxes selecting among `1 << sel_bits` 1-bit data inputs.
fn mux_tree_1bit(sel_bits: u32) -> (BitIr, BModuleId) {
    let n = 1usize << sel_bits;
    let mut ir = BitIr::new();
    let m = ir.add_module("mux");
    let sel: Vec<Lit> = (0..sel_bits)
        .map(|i| ir.add_input(m, "s", i).unwrap())
        .collect();
    let mut layer: Vec<Lit> = (0..n)
        .map(|i| ir.add_input(m, "d", u32::try_from(i).unwrap()).unwrap())
        .collect();
    for s in sel {
        let mut next = Vec::with_capacity(layer.len() / 2);
        for pair in layer.as_chunks::<2>().0 {
            let t = ir.and(m, s, pair[1], None).unwrap();
            let f = ir.and(m, s.not(), pair[0], None).unwrap();
            next.push(or(&mut ir, m, t, f));
        }
        layer = next;
    }
    ir.add_output(m, "y", 0, layer[0]).unwrap();
    (ir, m)
}

/// A decoder (`sel == k`, an AND chain over the select bits, in either order) gating each of
/// `1 << sel_bits` data inputs, the terms combined by a balanced OR tree.
fn decoded_read_1bit(sel_bits: u32, reverse_decode: bool) -> (BitIr, BModuleId) {
    let n = 1usize << sel_bits;
    let mut ir = BitIr::new();
    let m = ir.add_module("dec");
    let sel: Vec<Lit> = (0..sel_bits)
        .map(|i| ir.add_input(m, "s", i).unwrap())
        .collect();
    let data: Vec<Lit> = (0..n)
        .map(|i| ir.add_input(m, "d", u32::try_from(i).unwrap()).unwrap())
        .collect();
    let mut terms = Vec::with_capacity(n);
    for (k, &d) in data.iter().enumerate() {
        let mut order: Vec<usize> = (0..sel.len()).collect();
        if reverse_decode {
            order.reverse();
        }
        let mut hit = Lit::TRUE;
        for b in order {
            let bit = if (k >> b) & 1 == 1 {
                sel[b]
            } else {
                sel[b].not()
            };
            hit = ir.and(m, hit, bit, None).unwrap();
        }
        terms.push(ir.and(m, hit, d, None).unwrap());
    }
    let mut layer = terms;
    while layer.len() > 1 {
        let mut next = Vec::with_capacity(layer.len() / 2);
        for pair in layer.as_chunks::<2>().0 {
            next.push(or(&mut ir, m, pair[0], pair[1]));
        }
        layer = next;
    }
    ir.add_output(m, "y", 0, layer[0]).unwrap();
    (ir, m)
}

#[test]
fn a_sparse_decoded_read_does_not_flood_the_solver_with_constant_class_calls() {
    // 12 select bits (4096 rows) leave thousands of decoded hits and AND terms in the class of
    // the constant. Asking each of them against the constant would take more than 10,000 calls;
    // after `CONST0_MISS_LIMIT` refutations the class is no longer probed. The output is still
    // decided by its own query and is never reported as a difference.
    let mux = mux_tree_1bit(12);
    let dec = decoded_read_1bit(12, false);
    let dec_rev = decoded_read_1bit(12, true);
    let check_case = |a: &(BitIr, BModuleId),
                      b: &(BitIr, BModuleId),
                      sim_words: u32,
                      members: u32,
                      max_calls: u64,
                      label: &str| {
        let o = CheckOpts {
            sim_words,
            budget: Budget::conflicts(200),
            escalation: 0,
            members,
            local: false,
            seed: 11,
        };
        let p = paired(a, b);
        let mut solver = BatSolver::new();
        let r = check_comb(
            (&a.0, a.1),
            (&b.0, b.1),
            &p,
            &o,
            &mut solver,
            &Job::default(),
        )
        .unwrap();
        assert!(
            !matches!(r.outputs[0].1, OutStatus::Differs(_)),
            "{label}: equal circuits must not report Differs: {r:?}"
        );
        let calls = solver.stats().calls;
        assert!(
            calls < max_calls,
            "{label}: the sweep made {calls} SAT calls probing the class of the constant"
        );
    };
    check_case(&mux, &dec, 1, MEMBER_TRIES, 500, "mux vs decoded (1 word)");
    check_case(&mux, &dec, 4, MEMBER_TRIES, 500, "mux vs decoded (4 words)");
    check_case(&dec, &dec_rev, 1, 1, 2_000, "decoded vs decoded (1 word)");
}

#[test]
fn a_check_whose_outputs_are_all_hashed_skips_the_sweep() {
    // Two copies: hashing makes every output pair one literal, so no class is built, no round
    // runs and the solver is never called.
    let a = lanes(4, Adder::Ripple, &[]);
    let b = lanes(4, Adder::Ripple, &[]);
    let o = CheckOpts {
        local: true,
        members: MEMBER_TRIES,
        ..opts()
    };
    let mut solver = BatSolver::new();
    let r = check_comb(
        (&a.0, a.1),
        (&b.0, b.1),
        &paired(&a, &b),
        &o,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(r.rounds, 0, "{r:?}");
    assert_eq!(solver.stats().calls, 0, "{r:?}");
}

// ---- the second check and the escalation allowance ----

fn adders_at_budget_zero(escalation: u64) -> sc_check::CheckReport {
    let a = adder(Adder::Ripple, None);
    let b = adder(Adder::Sklansky, None);
    let o = CheckOpts {
        budget: Budget::conflicts(0),
        escalation,
        members: MEMBER_TRIES,
        local: true,
        ..opts()
    };
    run(&a, &b, &o)
}

#[test]
fn a_spent_allowance_skips_the_second_check_and_leaves_the_outputs_open() {
    // At budget 0 the first rung of the escalation asks 2 conflicts a call; an allowance of 1
    // cannot pay it, so the second check does not run: it is counted, and the outputs stay
    // undecided (never equal).
    let r = adders_at_budget_zero(1);
    assert_eq!(r.second_skipped, 1, "{r:?}");
    assert!(
        r.outputs.iter().any(|x| x.1 == OutStatus::Undecided),
        "{r:?}"
    );
    assert!(
        r.outputs
            .iter()
            .all(|x| !matches!(x.1, OutStatus::Differs(_))),
        "{r:?}"
    );
    assert!(r.exhausted);
}

#[test]
fn an_allowance_that_is_off_or_left_runs_the_second_check() {
    // Escalation 0 is off, not spent: the second check runs and asks the open outputs again.
    let off = adders_at_budget_zero(0);
    assert_eq!(off.second_skipped, 0, "{off:?}");
    // The skipped check is the one that the run of the same check with the allowance off
    // does more of: the solver is asked more by the run that does not skip.
    let calls = |escalation: u64| {
        let a = adder(Adder::Ripple, None);
        let b = adder(Adder::Sklansky, None);
        let o = CheckOpts {
            budget: Budget::conflicts(0),
            escalation,
            members: MEMBER_TRIES,
            local: true,
            ..opts()
        };
        let pairs = paired(&a, &b);
        let mut solver = BatSolver::new();
        check_comb(
            (&a.0, a.1),
            (&b.0, b.1),
            &pairs,
            &o,
            &mut solver,
            &Job::default(),
        )
        .unwrap();
        solver.stats().calls
    };
    assert!(calls(0) > calls(1), "{} {}", calls(0), calls(1));
    // An allowance that is left after the first check pays the first rung (2 conflicts here): at 20 conflicts
    // the second check is skipped, at 30 it runs and asks the solver more.
    let (spent, left) = (adders_at_budget_zero(20), adders_at_budget_zero(30));
    assert_eq!((spent.second_skipped, left.second_skipped), (1, 0));
    assert!(calls(30) > calls(20), "{} {}", calls(30), calls(20));
    // A large allowance decides every output, and nothing is skipped.
    let all = adders_at_budget_zero(1_000_000);
    assert!(all.all_equal() && all.second_skipped == 0, "{all:?}");
}
