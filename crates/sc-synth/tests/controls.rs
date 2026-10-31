//! The register controls that `take_controls` finds in the data of a register.
//!
//! Each test builds a Word IR, takes the controls, reads the register shape of the result and
//! lowers it. The lowering is then self-checked against the Word IR before the pass, as
//! `synth.lower` does, so a rewrite that changes the next state of a register fails here.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    reason = "tests; c, e, q, x are the roles of the nets, and the counts are small"
)]

use std::sync::{Arc, OnceLock};

use sc_api::diag::Severity;
use sc_bit::{BitIr, Lit, SeqInfo, SetReset};
use sc_db::{Db, DpRegionTable, LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::lower::check::self_check;
use sc_synth::{
    Carriers, ControlCounts, DontUse, FlopKind, LowerOpts, Lowered, MatchLib, carriers, lower,
    take_controls,
};
use sc_word::{
    Bits, OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, VerifyOptions, WModuleId, WordIr, verify,
};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_io::testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(sky130(), &DontUse::none()).unwrap())
}

fn regions() -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap();
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
}

fn mux(ir: &mut WordIr, m: WModuleId, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
    let op = ir.add_op(m, OpSpec::Mux { sel, t, f }, None, None).unwrap();
    value(ir, op)
}

fn slice(ir: &mut WordIr, m: WModuleId, a: ValueId, low: u32, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Slice { a, low, width }, None, None)
        .unwrap();
    value(ir, op)
}

/// A register whose data `next(q)` may read its own output `q`.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per part of a register"
)]
fn fed_reg(
    ir: &mut WordIr,
    m: WModuleId,
    name: &str,
    clk: ValueId,
    width: u32,
    en: Option<ValueId>,
    reset: Option<Reset>,
    next: impl FnOnce(&mut WordIr, ValueId) -> ValueId,
) -> ValueId {
    let seed = konst(ir, m, width, 0);
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name,
                clk,
                d: seed,
                en,
                reset,
            },
            None,
            None,
        )
        .unwrap();
    let q = value(ir, op);
    let d = next(ir, q);
    ir.set_arg(op, 1, d).unwrap();
    q
}

/// The controls of the register with output `q`: data, enable and reset.
struct Shape {
    d: ValueId,
    en: Option<ValueId>,
    reset: Option<(ResetKind, ValueId, ValueId)>,
}

fn shape(ir: &WordIr, q: ValueId) -> Shape {
    let op = ir.value_op(q);
    let s = ir.reg_shape(op).unwrap();
    let a = ir.op_args(op);
    let mut at = 2;
    let en = s.enable.then(|| {
        at = 3;
        a[2]
    });
    Shape {
        d: a[1],
        en,
        reset: s.reset.map(|k| (k, a[at], a[at + 1])),
    }
}

/// `v` is `not x`.
fn is_not(ir: &WordIr, v: ValueId, x: ValueId) -> bool {
    let op = ir.value_op(v);
    ir.op_kind(op) == OpKind::Not && ir.op_args(op) == [x]
}

/// `v` is the AND of `want`, in that order.
fn is_and(ir: &WordIr, v: ValueId, want: &[ValueId]) -> bool {
    let op = ir.value_op(v);
    ir.op_kind(op) == OpKind::And && ir.op_args(op) == want
}

/// Takes the controls, lowers the result and self-checks it against `ir`, the Word IR before
/// the pass.
fn take(ir: &WordIr) -> (WordIr, ControlCounts, Lowered) {
    let table = regions();
    let (out, counts) = take_controls(ir, &Carriers::all()).unwrap();
    let report = verify(&out, &table, &VerifyOptions::structural(1000));
    let errs: Vec<_> = report
        .diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "{errs:#?}");
    let l = lower(&out, sky130(), match_lib(), &LowerOpts::default()).unwrap();
    assert_eq!(sc_bit::verify(&l.bit, &table).diags, []);
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    (out, counts, l)
}

fn flop(l: &Lowered, q: ValueId, k: usize) -> SeqInfo {
    let lit = l.map.get(q).unwrap()[k];
    l.bit.seq_info(l.bit.seq_of(lit.node()).unwrap())
}

fn lit(l: &Lowered, v: ValueId) -> Lit {
    l.map.get(v).unwrap()[0]
}

fn fanins(bit: &BitIr, l: Lit) -> [Lit; 2] {
    let mut f = bit.fanins(l.node());
    f.sort();
    f
}

#[test]
fn a_hold_in_either_phase_is_the_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, x) = (input(&mut ir, m, "c", 1), input(&mut ir, m, "x", 2));
    let on = fed_reg(&mut ir, m, "on[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, x, q)
    });
    let off = fed_reg(&mut ir, m, "off[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, q, x)
    });
    output(&mut ir, m, "on", on);
    output(&mut ir, m, "off", off);
    let (out, counts, l) = take(&ir);
    let s = shape(&out, on);
    assert_eq!((s.d, s.en, s.reset.is_none()), (x, Some(c), true));
    let s = shape(&out, off);
    assert_eq!(s.d, x);
    assert!(is_not(&out, s.en.unwrap(), c));
    assert_eq!(
        counts,
        ControlCounts {
            registers: 2,
            holds: 2,
            resets: 0,
            resets_under_enable: 0,
            bits: 4,
        }
    );
    for k in 0..2 {
        assert_eq!(flop(&l, on, k).en, Some(lit(&l, c)));
        assert_eq!(flop(&l, off, k).en, Some(lit(&l, c).not()));
        assert_eq!(flop(&l, on, k).data, l.map.get(x).unwrap()[k]);
    }
}

#[test]
fn nested_holds_and_an_enable_of_the_register_are_one_conjunction() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c1, c2, e, x) = (
        input(&mut ir, m, "c1", 1),
        input(&mut ir, m, "c2", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 1),
    );
    // c1 ? (c2 ? x : q) : q loads when c1 and c2.
    let nested = fed_reg(&mut ir, m, "nested", clk, 1, None, None, |ir, q| {
        let inner = mux(ir, m, c2, x, q);
        mux(ir, m, c1, inner, q)
    });
    // c1 ? q : (c2 ? x : q) loads when !c1 and c2.
    let mixed = fed_reg(&mut ir, m, "mixed", clk, 1, None, None, |ir, q| {
        let inner = mux(ir, m, c2, x, q);
        mux(ir, m, c1, q, inner)
    });
    // The register's own enable comes first.
    let both = fed_reg(&mut ir, m, "both", clk, 1, Some(e), None, |ir, q| {
        mux(ir, m, c1, x, q)
    });
    for (n, v) in [("nested", nested), ("mixed", mixed), ("both", both)] {
        output(&mut ir, m, n, v);
    }
    let (out, counts, l) = take(&ir);
    let s = shape(&out, nested);
    assert!(s.d == x && is_and(&out, s.en.unwrap(), &[c1, c2]));
    let s = shape(&out, mixed);
    let en = out.op_args(out.value_op(s.en.unwrap()));
    assert!(s.d == x && is_not(&out, en[0], c1) && en[1] == c2);
    let s = shape(&out, both);
    assert!(s.d == x && is_and(&out, s.en.unwrap(), &[e, c1]));
    assert_eq!((counts.registers, counts.holds), (3, 5));
    let want = {
        let mut w = [lit(&l, c1).not(), lit(&l, c2)];
        w.sort();
        w
    };
    assert_eq!(fanins(&l.bit, flop(&l, mixed, 0).en.unwrap()), want);
}

#[test]
fn an_arm_that_is_part_of_the_register_or_another_value_stays_data() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, x, y) = (
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "x", 2),
        input(&mut ir, m, "y", 2),
    );
    // A slice of the register is another value: a partial hold stays data.
    let part = fed_reg(&mut ir, m, "part[1:0]", clk, 2, None, None, |ir, q| {
        let s = slice(ir, m, q, 0, 2);
        mux(ir, m, c, x, s)
    });
    let other = fed_reg(&mut ir, m, "other[1:0]", clk, 2, None, None, |ir, _| {
        mux(ir, m, c, x, y)
    });
    // Both arms the register: no load to take out.
    let same = fed_reg(&mut ir, m, "same[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, q, q)
    });
    for (n, v) in [("part", part), ("other", other), ("same", same)] {
        output(&mut ir, m, n, v);
    }
    let (out, counts, _) = take(&ir);
    assert_eq!(counts, ControlCounts::default());
    for q in [part, other, same] {
        let s = shape(&out, q);
        assert!(s.en.is_none() && s.reset.is_none());
    }
}

#[test]
fn a_reset_outside_the_holds_wins_over_the_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (r, e, x) = (
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 2),
    );
    let five = konst(&mut ir, m, 2, 0b10);
    // if (r) q <= 2; else if (e) q <= x;
    let high = fed_reg(&mut ir, m, "high[1:0]", clk, 2, None, None, |ir, q| {
        let hold = mux(ir, m, e, x, q);
        mux(ir, m, r, five, hold)
    });
    // if (!r) ... else q <= 2: the reset is active low.
    let low = fed_reg(&mut ir, m, "low[1:0]", clk, 2, None, None, |ir, q| {
        let hold = mux(ir, m, e, x, q);
        mux(ir, m, r, hold, five)
    });
    output(&mut ir, m, "high", high);
    output(&mut ir, m, "low", low);
    let (out, counts, l) = take(&ir);
    let s = shape(&out, high);
    assert_eq!((s.d, s.en), (x, Some(e)));
    assert_eq!(s.reset, Some((ResetKind::Sync, r, five)));
    let s = shape(&out, low);
    let (kind, sig, val) = s.reset.unwrap();
    assert!(kind == ResetKind::Sync && is_not(&out, sig, r) && val == five);
    assert_eq!((counts.resets, counts.resets_under_enable), (2, 0));
    // Bit 0 of the value is 0, bit 1 is 1: a reset and a set, on the reset signal.
    assert_eq!(
        flop(&l, high, 0).sync_ctrl,
        Some((lit(&l, r), SetReset::Reset))
    );
    assert_eq!(
        flop(&l, high, 1).sync_ctrl,
        Some((lit(&l, r), SetReset::Set))
    );
    assert_eq!(flop(&l, high, 1).en, Some(lit(&l, e)));
}

#[test]
fn a_reset_inside_the_holds_acts_under_the_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (r, e, c, x) = (
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "x", 1),
    );
    let zero = konst(&mut ir, m, 1, 0);
    // if (e) begin if (r) q <= 0; else q <= x; end
    let under = fed_reg(&mut ir, m, "under", clk, 1, None, None, |ir, q| {
        let load = mux(ir, m, r, zero, x);
        mux(ir, m, e, load, q)
    });
    // A hold below that reset stays data: taking it would gate the reset too.
    let deeper = fed_reg(&mut ir, m, "deeper", clk, 1, None, None, |ir, q| {
        let hold = mux(ir, m, c, x, q);
        let load = mux(ir, m, r, zero, hold);
        mux(ir, m, e, load, q)
    });
    // The register's own enable counts as a hold above the reset.
    let own = fed_reg(&mut ir, m, "own", clk, 1, Some(e), None, |ir, _| {
        mux(ir, m, r, zero, x)
    });
    for (n, v) in [("under", under), ("deeper", deeper), ("own", own)] {
        output(&mut ir, m, n, v);
    }
    let (out, counts, l) = take(&ir);
    let s = shape(&out, under);
    assert_eq!((s.d, s.en), (x, Some(e)));
    assert_eq!(s.reset, Some((ResetKind::SyncEn, r, zero)));
    let s = shape(&out, deeper);
    assert_eq!(
        (s.en, s.reset),
        (Some(e), Some((ResetKind::SyncEn, r, zero)))
    );
    assert_eq!(out.op_kind(out.value_op(s.d)), OpKind::Mux);
    let s = shape(&out, own);
    assert_eq!((s.d, s.en), (x, Some(e)));
    assert_eq!(s.reset, Some((ResetKind::SyncEn, r, zero)));
    assert_eq!((counts.resets, counts.resets_under_enable), (0, 3));
    // In the Bit IR the reset under the enable is the synchronous control `r & e`.
    let f = flop(&l, under, 0);
    let (ctl, kind) = f.sync_ctrl.unwrap();
    assert_eq!(kind, SetReset::Reset);
    let mut want = [lit(&l, r), lit(&l, e)];
    want.sort();
    assert!(!ctl.is_compl());
    assert_eq!(fanins(&l.bit, ctl), want);
}

#[test]
fn an_asynchronous_register_takes_its_holds_but_no_second_reset() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (a, r, c, x) = (
        input(&mut ir, m, "a", 1),
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "x", 1),
    );
    let zero = konst(&mut ir, m, 1, 0);
    let areset = || {
        Some(Reset {
            kind: ResetKind::Async,
            signal: a,
            value: zero,
        })
    };
    let held = fed_reg(&mut ir, m, "held", clk, 1, None, areset(), |ir, q| {
        mux(ir, m, c, x, q)
    });
    let branch = fed_reg(&mut ir, m, "branch", clk, 1, None, areset(), |ir, q| {
        let hold = mux(ir, m, c, x, q);
        mux(ir, m, r, zero, hold)
    });
    output(&mut ir, m, "held", held);
    output(&mut ir, m, "branch", branch);
    let (out, counts, _) = take(&ir);
    let s = shape(&out, held);
    assert_eq!((s.d, s.en), (x, Some(c)));
    assert_eq!(s.reset, Some((ResetKind::Async, a, zero)));
    let s = shape(&out, branch);
    assert!(s.en.is_none());
    assert_eq!(s.reset, Some((ResetKind::Async, a, zero)));
    assert_eq!(counts.registers, 1);
}

#[test]
fn a_wrong_rewrite_is_found_by_the_check_against_the_input() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, x) = (input(&mut ir, m, "c", 1), input(&mut ir, m, "x", 1));
    let q = fed_reg(&mut ir, m, "q", clk, 1, None, None, |ir, q| {
        mux(ir, m, c, x, q)
    });
    output(&mut ir, m, "q", q);
    let (mut out, _) = take_controls(&ir, &Carriers::all()).unwrap();
    // The enable in the wrong phase: the register loads while c is 0.
    let op = out.value_op(q);
    let not = out
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[c],
            },
            None,
            None,
        )
        .unwrap();
    out.set_reg_controls(op, x, Some(value(&out, not)), None)
        .unwrap();
    let l = lower(&out, sky130(), match_lib(), &LowerOpts::default()).unwrap();
    let found = self_check(&ir, &l, 8, 7).unwrap();
    assert_ne!(found, []);
    assert_eq!(found[0].code().as_str(), "CHK0001");
    assert!(
        found[0].message.contains("next state of q"),
        "{}",
        found[0].message
    );
}

/// `SplitMix64`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn random_chains_of_holds_and_branches_keep_the_next_state() {
    // Chains of holds, constant branches and other multiplexers in random order and phase,
    // on registers with and without an enable and a reset of each kind. The self-check
    // against the input decides; the counts show that each kind of step was taken.
    let mut total = ControlCounts::default();
    for seed in 0..300u64 {
        let mut rng = Rng(seed);
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let clk = input(&mut ir, m, "clk", 1);
        let w = 1 + u32::try_from(rng.below(3)).unwrap();
        let sels: Vec<ValueId> = (0..4)
            .map(|i| input(&mut ir, m, &format!("s{i}"), 1))
            .collect();
        let data: Vec<ValueId> = (0..2)
            .map(|i| input(&mut ir, m, &format!("x{i}"), w))
            .collect();
        let consts: Vec<ValueId> = (0..2)
            .map(|i| konst(&mut ir, m, w, (seed + i) % (1 << w)))
            .collect();
        let en = (rng.below(3) == 0).then_some(sels[3]);
        let reset = match rng.below(4) {
            0 => Some(ResetKind::Sync),
            1 => Some(ResetKind::Async),
            2 if en.is_some() => Some(ResetKind::SyncEn),
            _ => None,
        }
        .map(|kind| Reset {
            kind,
            signal: sels[2],
            value: consts[0],
        });
        let depth = 1 + rng.below(4);
        let mut picks = Vec::new();
        for _ in 0..depth {
            picks.push((rng.below(5), rng.below(2) == 0, rng.below(4) as usize));
        }
        let name = if w == 1 {
            "q".to_owned()
        } else {
            format!("q[{}:0]", w - 1)
        };
        let q = fed_reg(&mut ir, m, &name, clk, w, en, reset, |ir, q| {
            let mut d = data[0];
            for (kind, flip, s) in picks.iter().rev() {
                let s = sels[*s];
                let (a, b) = match kind {
                    0 | 1 => (d, q),
                    2 | 3 => (consts[1], d),
                    _ => (data[1], d),
                };
                d = if *flip {
                    mux(ir, m, s, b, a)
                } else {
                    mux(ir, m, s, a, b)
                };
            }
            d
        });
        output(&mut ir, m, "q", q);
        let (_, c, _) = take(&ir);
        total.registers += c.registers;
        total.holds += c.holds;
        total.resets += c.resets;
        total.resets_under_enable += c.resets_under_enable;
    }
    assert!(total.holds > 100, "{total:?}");
    assert!(total.resets > 20, "{total:?}");
    assert!(total.resets_under_enable > 20, "{total:?}");
}

#[test]
fn a_control_is_taken_only_where_a_flop_can_carry_it() {
    // sky130 has a flop with an enable pin and no asynchronous control, and no flop with an
    // enable and an asynchronous reset or with a synchronous control.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (a, r, e, x) = (
        input(&mut ir, m, "a", 1),
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 1),
    );
    let zero = konst(&mut ir, m, 1, 0);
    let one = konst(&mut ir, m, 1, 1);
    let areset = Reset {
        kind: ResetKind::Async,
        signal: a,
        value: zero,
    };
    let held = fed_reg(&mut ir, m, "held", clk, 1, None, None, |ir, q| {
        mux(ir, m, e, x, q)
    });
    let asy = fed_reg(&mut ir, m, "asy", clk, 1, None, Some(areset), |ir, q| {
        mux(ir, m, e, x, q)
    });
    // The reset over a hold is taken, so the hold below it is reachable.
    let over = fed_reg(&mut ir, m, "over", clk, 1, None, None, |ir, q| {
        let hold = mux(ir, m, e, x, q);
        mux(ir, m, r, zero, hold)
    });
    // A reset alone, and a reset under the enable, stay data; the hold above is taken.
    let alone = fed_reg(&mut ir, m, "alone", clk, 1, None, None, |ir, _| {
        mux(ir, m, r, zero, x)
    });
    let under = fed_reg(&mut ir, m, "under", clk, 1, None, None, |ir, q| {
        let load = mux(ir, m, r, zero, x);
        mux(ir, m, e, load, q)
    });
    let set = fed_reg(&mut ir, m, "set", clk, 1, None, None, |ir, _| {
        mux(ir, m, r, one, x)
    });
    for (n, v) in [
        ("held", held),
        ("asy", asy),
        ("over", over),
        ("alone", alone),
        ("under", under),
        ("set", set),
    ] {
        output(&mut ir, m, n, v);
    }
    let sky = carriers(match_lib());
    let (out, counts) = take_controls(&ir, &sky).unwrap();
    assert_eq!(shape(&out, held).en, Some(e));
    assert!(shape(&out, asy).en.is_none());
    let s = shape(&out, over);
    assert_eq!((s.d, s.en), (x, Some(e)));
    assert_eq!(s.reset, Some((ResetKind::Sync, r, zero)));
    let s = shape(&out, alone);
    assert!(s.en.is_none() && s.reset.is_none());
    let s = shape(&out, under);
    assert_eq!(s.en, Some(e));
    assert!(s.reset.is_none());
    assert_eq!((counts.registers, counts.resets), (3, 1));
    // A library with a flop that has a synchronous reset takes the resets too, and a set needs
    // a flop with a set.
    let with_reset = Carriers::new(vec![FlopKind {
        enable: true,
        sync_reset: true,
        ..FlopKind::default()
    }]);
    let (out, _) = take_controls(&ir, &with_reset).unwrap();
    assert_eq!(shape(&out, alone).reset, Some((ResetKind::Sync, r, zero)));
    assert_eq!(shape(&out, under).reset, Some((ResetKind::SyncEn, r, zero)));
    assert!(shape(&out, asy).en.is_none());
    assert!(shape(&out, set).reset.is_none());
}
