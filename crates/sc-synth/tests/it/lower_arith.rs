//! Why this file is Rust: exhaustive sweeps against the evaluator, SAT width sweeps and adder depth measures, which text cannot say.
//!
//! The lowering of `add`, `sub`, `neg`, `icmp` and the shifts: exhaustive against the reference
//! evaluator at small widths, against a ripple-carry reference by SAT sweeping at wide widths,
//! the depth of the Brent-Kung adder and the out-of-range rule of the shifts.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::expect_used,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "tests; a, b, x are operands, shl, shru and shrs are the ops, and widths are small"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use craft_api::diag::{Diagnostic, Severity};
use craft_bit::{BModuleId, BitIr, Lit, NodeKind, name_key};
use craft_core::id::DpRegionId;
use craft_db::{Db, DpRegionTable, LibSet, LoadedLib};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use craft_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, ValueId, VerifyOptions, WModuleId, WordIr, verify,
};
use sc_check::{CheckOpts, Patterns, Values, check_comb, comb_cut, pair, simulate};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::lower::check::self_check;
use sc_synth::{DontUse, LowerOpts, Lowered, MatchLib, lower};

// ---- the library ------------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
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
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(sky130(), &DontUse::none()).unwrap())
}

// ---- building Word IR -------------------------------------------------------------------------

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

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

fn icmp(ir: &mut WordIr, m: WModuleId, pred: Pred, a: ValueId, b: ValueId) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Icmp { pred, a, b }, None, None)
        .unwrap();
    value(ir, op)
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
}

const PREDS: [(&str, Pred); 10] = [
    ("eq", Pred::Eq),
    ("ne", Pred::Ne),
    ("ult", Pred::Ult),
    ("ule", Pred::Ule),
    ("ugt", Pred::Ugt),
    ("uge", Pred::Uge),
    ("slt", Pred::Slt),
    ("sle", Pred::Sle),
    ("sgt", Pred::Sgt),
    ("sge", Pred::Sge),
];

/// Which ops `alu` has.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Group {
    /// `add`, `sub`, `neg` (of `a`) and the ten compares.
    Arith,
    /// `shl`, `shru` and `shrs`.
    Shift,
    /// Both.
    All,
}

/// One module `top` with the inputs `a` and `b` of `width` bits and an output for each op of
/// the group. Returns the module, `a`, `b` and the outputs by name.
fn alu(width: u32, group: Group) -> (WordIr, ValueId, ValueId, Vec<(String, ValueId)>) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", width);
    let b = input(&mut ir, m, "b", width);
    let mut outs = Vec::new();
    if group != Group::Shift {
        for (name, kind) in [("add", OpKind::Add), ("sub", OpKind::Sub)] {
            outs.push((name.to_owned(), nary(&mut ir, m, kind, &[a, b])));
        }
        outs.push(("neg".to_owned(), nary(&mut ir, m, OpKind::Neg, &[a])));
        for (name, pred) in PREDS {
            outs.push((name.to_owned(), icmp(&mut ir, m, pred, a, b)));
        }
    }
    if group != Group::Arith {
        for (name, kind) in [
            ("shl", OpKind::Shl),
            ("shru", OpKind::ShrU),
            ("shrs", OpKind::ShrS),
        ] {
            outs.push((name.to_owned(), nary(&mut ir, m, kind, &[a, b])));
        }
    }
    for (name, v) in &outs {
        output(&mut ir, m, name, *v);
    }
    (ir, a, b, outs)
}

fn regions(n: u32) -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

fn errors(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
    diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect()
}

/// Lowers `ir` and verifies both IRs, without the self-check: the tests that use it assert the
/// values themselves.
fn lowered_plain(ir: &WordIr) -> Lowered {
    let table = regions(4);
    let report = verify(ir, &table, &VerifyOptions::structural(1000));
    assert!(errors(&report.diags).is_empty(), "{:#?}", report.diags);
    let l = lower(ir, sky130(), match_lib(), &LowerOpts::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let report = craft_bit::verify(&l.bit, &table);
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    l
}

/// As `lowered_plain`, and runs the random self-check against the evaluator.
fn lowered(ir: &WordIr) -> Lowered {
    let l = lowered_plain(ir);
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l
}

fn top(bit: &BitIr) -> BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == "top")
        .unwrap()
}

// ---- simulating the Bit IR --------------------------------------------------------------------

/// Simulates module `top` of `l` on the patterns `cases`: `cases[p][j]` is the value of
/// `ins[j]` in pattern `p`.
fn sim(l: &Lowered, ins: &[ValueId], cases: &[Vec<u64>]) -> Values {
    let bit = &l.bit;
    let m = top(bit);
    let cut = comb_cut(bit, m);
    let words = cases.len().div_ceil(64).max(1);
    let mut rows = Vec::new();
    for (_, lit) in &cut.inputs {
        let (j, k) = ins
            .iter()
            .enumerate()
            .find_map(|(j, v)| {
                l.map
                    .get(*v)
                    .unwrap()
                    .iter()
                    .position(|x| x.node() == lit.node())
                    .map(|k| (j, k))
            })
            .expect("a cut input that is not an input value");
        let mut row = vec![0u64; words];
        for (p, case) in cases.iter().enumerate() {
            if case[j] >> k & 1 == 1 {
                row[p / 64] |= 1 << (p % 64);
            }
        }
        rows.extend(row);
    }
    let pats = Patterns::from_rows(words as u32, rows).unwrap();
    simulate(bit, m, &cut, &pats).unwrap()
}

/// The value of `v` in pattern `p` of `vals`.
fn read(l: &Lowered, vals: &Values, v: ValueId, p: usize) -> u64 {
    l.map
        .get(v)
        .unwrap()
        .iter()
        .enumerate()
        .fold(0, |acc, (k, lit)| {
            acc | u64::from(vals.bit(*lit, p as u32).unwrap()) << k
        })
}

/// The result `out` of one pattern.
fn run(l: &Lowered, ins: &[ValueId], values: &[u64], out: ValueId) -> u64 {
    let vals = sim(l, ins, &[values.to_vec()]);
    read(l, &vals, out, 0)
}

// ---- exhaustive against the evaluator ---------------------------------------------------------

/// Every pair `(a, b)` of `width` bits, every output of `alu`, against `craft_word::Evaluator`.
/// Returns the number of values compared.
fn exhaustive(width: u32) -> usize {
    let (ir, a, b, outs) = alu(width, Group::All);
    let l = lowered(&ir);
    let n = 1u64 << (2 * width);
    let mask = (1u64 << width) - 1;
    let cases: Vec<Vec<u64>> = (0..n).map(|p| vec![p & mask, p >> width]).collect();
    let vals = sim(&l, &[a, b], &cases);
    let ev = Evaluator::new(&ir, ir.modules()[0]).unwrap();
    let mut compared = 0;
    for (p, case) in cases.iter().enumerate() {
        let free = [
            (a, Bits::from_u64(width, case[0]).unwrap()),
            (b, Bits::from_u64(width, case[1]).unwrap()),
        ];
        let got = ev.eval(&free).unwrap();
        for (name, v) in &outs {
            let val = &got.iter().find(|(x, _)| x == v).unwrap().1;
            let w = ir.value_width(*v);
            for k in 0..w {
                assert!(val.care.bit(k), "{name} bit {k} is a don't-care");
                let want = val.bits.bit(k);
                let have = vals
                    .bit(l.map.get(*v).unwrap()[k as usize], p as u32)
                    .unwrap();
                assert_eq!(
                    have, want,
                    "width {width}: {name}(a = {}, b = {}) bit {k}",
                    case[0], case[1]
                );
                compared += 1;
            }
        }
    }
    compared
}

#[test]
fn exhaustive_widths_1_to_6() {
    for width in 1..=6u32 {
        let compared = exhaustive(width);
        // Per pair: add, sub, shl, shru, shrs and neg have `width` bits each, the ten
        // compares one bit each.
        let per_pair = 6 * width as usize + 10;
        assert_eq!(compared, per_pair << (2 * width), "width {width}");
    }
}

// ---- the adder ---------------------------------------------------------------------------------

/// The depth of every node below the outputs of `top`, in AND and XOR nodes, memoised.
fn depths(bit: &BitIr, m: BModuleId) -> BTreeMap<String, u32> {
    fn go(bit: &BitIr, l: Lit, memo: &mut BTreeMap<u32, u32>) -> u32 {
        let n = l.node();
        if let Some(d) = memo.get(&n.raw()) {
            return *d;
        }
        let d = match bit.node_kind(n) {
            NodeKind::And | NodeKind::Xor => {
                let [a, b] = bit.fanins(n);
                1 + go(bit, a, memo).max(go(bit, b, memo))
            }
            _ => 0,
        };
        memo.insert(n.raw(), d);
        d
    }
    let mut memo = BTreeMap::new();
    let mut out: BTreeMap<String, u32> = BTreeMap::new();
    for p in bit.ports_of(m) {
        let i = bit.port_info(p);
        if i.dir == craft_bit::BitPortDir::Out {
            let d = go(bit, Lit::from_raw(i.driver), &mut memo);
            let e = out.entry(bit.str(i.name).to_owned()).or_insert(0);
            *e = (*e).max(d);
        }
    }
    out
}

fn single_op(width: u32, kind: OpKind) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", width);
    let b = input(&mut ir, m, "b", width);
    let v = nary(&mut ir, m, kind, &[a, b]);
    output(&mut ir, m, "y", v);
    ir
}

#[test]
fn brent_kung_depth() {
    // The depth in AND and XOR nodes of the deepest sum bit: one level for the generate and
    // propagate, two levels for each prefix operator (AND, then OR) and one XOR. Brent-Kung
    // puts at most 2 * ceil(log2 m) - 1 operators on a carry path, so the depth is at most
    // 4 * ceil(log2 n) for n >= 2 and grows by 4 for each doubling of the width. A ripple adder
    // is 2 * n deep. `sub` has the carry-in as one more position, and its propagate of bit 0
    // folds away.
    let want = [
        (2u32, 2u32, 3u32),
        (4, 6, 5),
        (8, 10, 9),
        (16, 14, 13),
        (32, 18, 17),
        (64, 22, 21),
    ];
    for (width, add, sub) in want {
        let bound = 4 * width.next_power_of_two().trailing_zeros();
        let l = lowered_plain(&single_op(width, OpKind::Add));
        let got = depths(&l.bit, top(&l.bit))["y"];
        assert_eq!(got, add, "add of {width} bits");
        assert!(got <= bound, "add of {width} bits: {got} > {bound}");
        assert!(
            got < 2 * width || width < 4,
            "add of {width} bits is a ripple"
        );
        let l = lowered_plain(&single_op(width, OpKind::Sub));
        let got = depths(&l.bit, top(&l.bit))["y"];
        assert_eq!(got, sub, "sub of {width} bits");
        assert!(got <= bound + 1, "sub of {width} bits: {got} > {bound} + 1");
    }
}

#[test]
fn add_node_count_is_linear() {
    // Brent-Kung makes about 2n prefix operators: far fewer than a Kogge-Stone tree.
    let nodes = |width: u32| {
        let l = lowered(&single_op(width, OpKind::Add));
        l.bit
            .nodes_of(top(&l.bit))
            .into_iter()
            .filter(|n| matches!(l.bit.node_kind(*n), NodeKind::And | NodeKind::Xor))
            .count()
    };
    let (n32, n64) = (nodes(32), nodes(64));
    assert!(n64 <= 2 * n32 + 32, "{n32} gates at 32 bits, {n64} at 64");
    assert!(n64 < 64 * 8, "{n64} gates at 64 bits");
}

#[test]
fn neg_and_constant_operands_fold() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let zero = konst(&mut ir, m, 8, 0);
    let one = konst(&mut ir, m, 8, 1);
    let plus0 = nary(&mut ir, m, OpKind::Add, &[a, zero]);
    let plus1 = nary(&mut ir, m, OpKind::Add, &[a, one]);
    let neg = nary(&mut ir, m, OpKind::Neg, &[a]);
    output(&mut ir, m, "plus0", plus0);
    output(&mut ir, m, "plus1", plus1);
    output(&mut ir, m, "neg", neg);
    let l = lowered(&ir);
    let bit = &l.bit;
    let t = top(bit);
    // `a + 0` is `a`: no gate, and the outputs are the input bits themselves.
    for k in 0..8 {
        let lit = l.map.get(plus0).unwrap()[k];
        assert_eq!(bit.node_kind(lit.node()), NodeKind::Input, "bit {k}");
        assert!(!lit.is_compl());
    }
    // `a + 1` carries through the trailing ones of `a` only: AND and XOR per bit.
    let d = depths(bit, t);
    assert!(d["plus1"] <= 5, "a + 1 is {} deep", d["plus1"]);
    assert!(d["neg"] <= 6, "neg is {} deep", d["neg"]);
}

#[test]
fn arithmetic_nodes_carry_the_region_tag() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let r = |i: u32| Some(DpRegionId::new(i));
    let mut add = |kind: OpKind, args: &[ValueId], region| {
        let op = ir
            .add_op(m, OpSpec::Nary { kind, args }, region, None)
            .unwrap();
        value(&ir, op)
    };
    let s = add(OpKind::Sub, &[a, b], r(1));
    let h = add(OpKind::Shl, &[a, b], r(2));
    let c = {
        let op = ir
            .add_op(
                m,
                OpSpec::Icmp {
                    pred: Pred::Slt,
                    a,
                    b,
                },
                r(3),
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    output(&mut ir, m, "s", s);
    output(&mut ir, m, "h", h);
    output(&mut ir, m, "c", c);
    let l = lowered(&ir);
    let t = top(&l.bit);
    let mut per_region: BTreeMap<Option<u32>, usize> = BTreeMap::new();
    for n in l.bit.nodes_of(t) {
        if matches!(l.bit.node_kind(n), NodeKind::And | NodeKind::Xor) {
            *per_region
                .entry(l.bit.node_dp_region(n).map(DpRegionId::raw))
                .or_default() += 1;
        }
    }
    assert!(!per_region.contains_key(&None), "{per_region:?}");
    for region in [1, 2, 3] {
        assert!(per_region[&Some(region)] > 4, "{per_region:?}");
    }
}

// ---- the shifts --------------------------------------------------------------------------------

fn shift_module(width: u32) -> (WordIr, ValueId, ValueId, [ValueId; 3]) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", width);
    let b = input(&mut ir, m, "b", width);
    let shl = nary(&mut ir, m, OpKind::Shl, &[a, b]);
    let shru = nary(&mut ir, m, OpKind::ShrU, &[a, b]);
    let shrs = nary(&mut ir, m, OpKind::ShrS, &[a, b]);
    output(&mut ir, m, "shl", shl);
    output(&mut ir, m, "shru", shru);
    output(&mut ir, m, "shrs", shrs);
    (ir, a, b, [shl, shru, shrs])
}

#[test]
fn shift_amount_wider_than_width() {
    // Width 5: three stages (1, 2, 4) and two more amount bits. Every amount from 5 up to 31
    // is out of range and gives 0, whichever bits it sets: bit 3 or 4 alone, a stage bit with
    // them, and the amounts 5, 6 and 7 that the stages alone would reach.
    let (ir, a, b, [shl, shru, shrs]) = shift_module(5);
    let l = lowered_plain(&ir);
    let ins = [a, b];
    for amount in 5..32u64 {
        for x in [0b10111u64, 0b11111, 0b00001, 0b10000] {
            assert_eq!(run(&l, &ins, &[x, amount], shl), 0, "{x:05b} << {amount}");
            assert_eq!(run(&l, &ins, &[x, amount], shru), 0, "{x:05b} >> {amount}");
            let fill = if x >> 4 == 1 { 0b11111 } else { 0 };
            assert_eq!(
                run(&l, &ins, &[x, amount], shrs),
                fill,
                "{x:05b} >>s {amount}"
            );
        }
    }
    // In range, for contrast.
    assert_eq!(run(&l, &ins, &[0b10111, 4], shl), 0b10000);
    assert_eq!(run(&l, &ins, &[0b10111, 4], shru), 0b00001);
    assert_eq!(run(&l, &ins, &[0b10111, 1], shl), 0b01110);
    assert_eq!(run(&l, &ins, &[0b10111, 3], shru), 0b00010);
    assert_eq!(run(&l, &ins, &[0b10111, 3], shrs), 0b11110);
}

#[test]
fn shrs_amount_at_width_sign_fills() {
    for width in [1u32, 2, 3, 4, 5, 8, 9, 16] {
        let (ir, a, b, [_, _, shrs]) = shift_module(width);
        let l = lowered_plain(&ir);
        let ins = [a, b];
        let ones = (1u64 << width) - 1;
        let negative = 1u64 << (width - 1);
        let positive = if width == 1 { 0 } else { negative - 1 };
        // The amount equals the width, then is above it, then has a high bit set.
        for amount in [
            u64::from(width),
            u64::from(width) + 1,
            ones,
            1 << (width - 1),
        ] {
            if amount < u64::from(width) {
                continue;
            }
            assert_eq!(
                run(&l, &ins, &[negative, amount], shrs),
                ones,
                "width {width}: negative >>s {amount}"
            );
            assert_eq!(
                run(&l, &ins, &[positive, amount], shrs),
                0,
                "width {width}: positive >>s {amount}"
            );
        }
        // Just below the width the value is shifted: the sign bit is copied down.
        if width > 1 {
            let below = u64::from(width) - 1;
            assert_eq!(
                run(&l, &ins, &[negative, below], shrs),
                ones,
                "width {width}: most negative >>s {below}"
            );
            assert_eq!(
                run(&l, &ins, &[negative, 1], shrs),
                negative | negative >> 1,
                "width {width}: most negative >>s 1"
            );
            assert_eq!(
                run(&l, &ins, &[ones, 1], shrs),
                ones,
                "width {width}: -1 >>s 1"
            );
        }
    }
}

// ---- wide: SAT sweeping against a ripple-carry reference ------------------------------------

/// The reference gates, written without any prefix structure.
struct Ref {
    ir: BitIr,
    m: BModuleId,
}

impl Ref {
    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        self.ir.and(self.m, a, b, None).unwrap()
    }
    fn or(&mut self, a: Lit, b: Lit) -> Lit {
        self.and(a.not(), b.not()).not()
    }
    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        self.ir.xor(self.m, a, b, None).unwrap()
    }
    fn output(&mut self, name: &str, bits: &[Lit]) {
        for (k, l) in bits.iter().enumerate() {
            self.ir.add_output(self.m, name, k as u32, *l).unwrap();
        }
    }

    /// Ripple-carry `a + b + cin`: a chain of full adders. Returns the sum.
    fn ripple(&mut self, a: &[Lit], b: &[Lit], cin: Lit) -> Vec<Lit> {
        let mut carry = cin;
        let mut sum = Vec::new();
        for (x, y) in a.iter().zip(b) {
            let p = self.xor(*x, *y);
            sum.push(self.xor(p, carry));
            let g = self.and(*x, *y);
            let t = self.and(p, carry);
            carry = self.or(g, t);
        }
        sum
    }

    /// A ripple comparator, from the least significant bit: `a < b`, signed or unsigned.
    fn less(&mut self, a: &[Lit], b: &[Lit], signed: bool) -> Lit {
        let mut lt = Lit::FALSE;
        for (k, (x, y)) in a.iter().zip(b).enumerate() {
            let msb = signed && k + 1 == a.len();
            let (x, y) = if msb { (y, x) } else { (x, y) };
            let below = self.and(x.not(), *y);
            let same = self.xor(*x, *y).not();
            let carry = self.and(same, lt);
            lt = self.or(below, carry);
        }
        lt
    }

    fn equal(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        let mut eq = Lit::TRUE;
        for (x, y) in a.iter().zip(b) {
            let same = self.xor(*x, *y).not();
            eq = self.and(eq, same);
        }
        eq
    }

    /// A shifter by decoding the amount: output bit `i` is the OR over the amounts `s` of
    /// `(amount == s) & x[i -/+ s]`. An amount at or above the width selects nothing.
    fn shift(&mut self, x: &[Lit], amount: &[Lit], kind: OpKind) -> Vec<Lit> {
        let w = x.len();
        let mut sel = Vec::new();
        for s in 0..w {
            let mut hit = Lit::TRUE;
            for (k, bit) in amount.iter().enumerate() {
                let want = if k < 64 && (s >> k) & 1 == 1 {
                    *bit
                } else {
                    bit.not()
                };
                hit = self.and(hit, want);
            }
            sel.push(hit);
        }
        let mut any = Lit::FALSE;
        for s in &sel {
            any = self.or(any, *s);
        }
        let sign = x[w - 1];
        let mut out = Vec::new();
        for i in 0..w {
            let mut acc = Lit::FALSE;
            for (s, hit) in sel.iter().enumerate() {
                let src = match kind {
                    OpKind::Shl => (i >= s).then(|| x[i - s]),
                    OpKind::ShrU => (i + s < w).then(|| x[i + s]),
                    _ => Some(if i + s < w { x[i + s] } else { sign }),
                };
                if let Some(src) = src {
                    let t = self.and(*hit, src);
                    acc = self.or(acc, t);
                }
            }
            if kind == OpKind::ShrS {
                let t = self.and(any.not(), sign);
                acc = self.or(acc, t);
            }
            out.push(acc);
        }
        out
    }
}

/// The reference module `top` for `alu(width)`.
fn reference(width: u32, group: Group) -> (BitIr, BModuleId) {
    let mut r = Ref {
        ir: BitIr::new(),
        m: BModuleId::new(0),
    };
    r.m = r.ir.add_module("top");
    let a: Vec<Lit> = (0..width)
        .map(|k| r.ir.add_input(r.m, "a", k).unwrap())
        .collect();
    let b: Vec<Lit> = (0..width)
        .map(|k| r.ir.add_input(r.m, "b", k).unwrap())
        .collect();
    let nb: Vec<Lit> = b.iter().map(|l| l.not()).collect();
    let na: Vec<Lit> = a.iter().map(|l| l.not()).collect();
    if group != Group::Shift {
        let zero = vec![Lit::FALSE; width as usize];
        let sum = r.ripple(&a, &b, Lit::FALSE);
        r.output("add", &sum);
        let diff = r.ripple(&a, &nb, Lit::TRUE);
        r.output("sub", &diff);
        let neg = r.ripple(&zero, &na, Lit::TRUE);
        r.output("neg", &neg);
        let eq = r.equal(&a, &b);
        let ult = r.less(&a, &b, false);
        let ugt = r.less(&b, &a, false);
        let slt = r.less(&a, &b, true);
        let sgt = r.less(&b, &a, true);
        let le = |r: &mut Ref, lt: Lit| r.or(lt, eq);
        let (ule, uge, sle, sge) = (
            le(&mut r, ult),
            le(&mut r, ugt),
            le(&mut r, slt),
            le(&mut r, sgt),
        );
        for (name, l) in [
            ("eq", eq),
            ("ne", eq.not()),
            ("ult", ult),
            ("ule", ule),
            ("ugt", ugt),
            ("uge", uge),
            ("slt", slt),
            ("sle", sle),
            ("sgt", sgt),
            ("sge", sge),
        ] {
            r.output(name, &[l]);
        }
    }
    if group != Group::Arith {
        for (name, kind) in [
            ("shl", OpKind::Shl),
            ("shru", OpKind::ShrU),
            ("shrs", OpKind::ShrS),
        ] {
            let out = r.shift(&a, &b, kind);
            r.output(name, &out);
        }
    }
    (r.ir, r.m)
}

/// Checks `lowered` against `reference` by SAT sweeping. Returns the number of outputs proved
/// equal.
fn sweep(l: &Lowered, reference: &(BitIr, BModuleId)) -> usize {
    let m = top(&l.bit);
    let (ka, kb) = (name_key(&l.bit, m), name_key(&reference.0, reference.1));
    let pairs = pair(
        &comb_cut(&l.bit, m),
        &comb_cut(&reference.0, reference.1),
        &ka,
        &kb,
    )
    .unwrap();
    let opts = CheckOpts {
        sim_words: 8,
        budget: Budget::conflicts(2_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = BatSolver::new();
    let report = check_comb(
        (&l.bit, m),
        (&reference.0, reference.1),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    for (point, status) in &report.outputs {
        assert_eq!(status, &sc_check::OutStatus::Equal, "{point:?}");
    }
    report.outputs.len()
}

#[test]
fn wide_arithmetic_matches_ripple_reference() {
    for width in [16u32, 32, 64] {
        let (ir, _, _, _) = alu(width, Group::Arith);
        let l = lowered(&ir);
        let r = reference(width, Group::Arith);
        let proved = sweep(&l, &r);
        // add, sub and neg have `width` bits; ten compares one each.
        assert_eq!(proved, 3 * width as usize + 10, "width {width}");
    }
}

#[test]
fn wide_shifts_match_decoder_reference() {
    // The decoder reference selects each amount by comparing all its bits, which a SAT sweep
    // proves against the barrel shifter at 16 and 32 bits; 64 bits are covered by the native
    // model below.
    for width in [16u32, 32] {
        let (ir, _, _, _) = alu(width, Group::Shift);
        let l = lowered(&ir);
        let r = reference(width, Group::Shift);
        let proved = sweep(&l, &r);
        assert_eq!(proved, 3 * width as usize, "width {width}");
    }
}

/// `x` shifted by `amount` at `width` bits, with native integers.
fn native_shift(width: u32, kind: OpKind, x: u64, amount: u64) -> u64 {
    let mask = if width == 64 {
        u64::MAX
    } else {
        (1 << width) - 1
    };
    let signed = ((x << (64 - width)) as i64) >> (64 - width);
    match kind {
        OpKind::Shl => {
            if amount >= u64::from(width) {
                0
            } else {
                (x << amount) & mask
            }
        }
        OpKind::ShrU => {
            if amount >= u64::from(width) {
                0
            } else {
                x >> amount
            }
        }
        _ => (signed >> amount.min(u64::from(width) - 1)) as u64 & mask,
    }
}

#[test]
fn wide_shifts_match_native_model() {
    // Every amount from 0 to twice the width, the amounts with one high bit, and 64 values of
    // `x` for each, against native integer shifts.
    for width in [16u32, 32, 64] {
        let (ir, a, b, outs) = alu(width, Group::Shift);
        let l = lowered(&ir);
        let mask = if width == 64 {
            u64::MAX
        } else {
            (1 << width) - 1
        };
        let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ u64::from(width);
        let mut next = || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut amounts: Vec<u64> = (0..2 * u64::from(width)).collect();
        amounts.extend((0..width).map(|k| 1u64 << k));
        amounts.push(mask);
        let mut cases = Vec::new();
        for amount in &amounts {
            for k in 0..64 {
                let x = match k {
                    0 => mask,
                    1 => 1 << (width - 1),
                    2 => 1,
                    _ => next() & mask,
                };
                cases.push(vec![x, *amount]);
            }
        }
        let vals = sim(&l, &[a, b], &cases);
        let mut checked = 0;
        for (p, case) in cases.iter().enumerate() {
            for (name, v) in &outs {
                let kind = match name.as_str() {
                    "shl" => OpKind::Shl,
                    "shru" => OpKind::ShrU,
                    _ => OpKind::ShrS,
                };
                assert_eq!(
                    read(&l, &vals, *v, p),
                    native_shift(width, kind, case[0], case[1]),
                    "width {width}: {name}({:#x}, {})",
                    case[0],
                    case[1]
                );
                checked += 1;
            }
        }
        assert_eq!(checked, cases.len() * 3);
    }
}

#[test]
fn wide_adder_with_a_wrong_carry_is_found() {
    // The reference with a carry-in of 1 on the add differs from the lowering: the sweep
    // reports a difference, so the test above can fail.
    let width = 16;
    let (ir, _, _, _) = alu(width, Group::Arith);
    let l = lowered_plain(&ir);
    let mut r = Ref {
        ir: BitIr::new(),
        m: BModuleId::new(0),
    };
    r.m = r.ir.add_module("top");
    let a: Vec<Lit> = (0..width)
        .map(|k| r.ir.add_input(r.m, "a", k).unwrap())
        .collect();
    let b: Vec<Lit> = (0..width)
        .map(|k| r.ir.add_input(r.m, "b", k).unwrap())
        .collect();
    let sum = r.ripple(&a, &b, Lit::TRUE);
    r.output("add", &sum);
    let m = top(&l.bit);
    let (ka, kb) = (name_key(&l.bit, m), name_key(&r.ir, r.m));
    // Compare only the `add` outputs: pair the cut of the reference with the `add` ports.
    let mut cut_a = comb_cut(&l.bit, m);
    cut_a
        .outputs
        .retain(|(p, _)| ka(p).is_some_and(|k| k.starts_with("add[")));
    let pairs = pair(&cut_a, &comb_cut(&r.ir, r.m), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(100_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 3,
    };
    let mut solver = BatSolver::new();
    let report = check_comb(
        (&l.bit, m),
        (&r.ir, r.m),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert!(
        report
            .outputs
            .iter()
            .any(|(_, s)| matches!(s, sc_check::OutStatus::Differs(_))),
        "{:?}",
        report.outputs
    );
}

// ---- the arithmetic mark ----------------------------------------------------------------------

/// As `lowered_plain`, with the lowering asked to open a region for each adder and carry chain
/// after the `base` regions that the design has.
fn lowered_marked(ir: &WordIr, base: u32) -> (Lowered, DpRegionTable) {
    let opts = LowerOpts {
        arith_regions: Some(base),
        ..LowerOpts::default()
    };
    let l = lower(ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let table = regions(base + l.regions.len() as u32);
    let report = craft_bit::verify(&l.bit, &table);
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    (l, table)
}

fn roles_of(l: &Lowered, k: usize, base: u32) -> Vec<(craft_db::Role, Lit)> {
    let t = top(&l.bit);
    l.bit
        .arith_ports(t, DpRegionId::new(base + k as u32))
        .to_vec()
}

#[test]
fn every_adder_call_opens_a_region_with_its_roles() {
    let (ir, ..) = alu(4, Group::Arith);
    let base = 3;
    let (l, _) = lowered_marked(&ir, base);
    let t = top(&l.bit);
    let adds: Vec<usize> = (0..l.regions.len())
        .filter(|&k| l.regions[k].1.kind == craft_db::ArithKind::Add)
        .collect();
    let carries = l.regions.len() - adds.len();
    // `add`, `sub` and `neg` are one adder each; the ordering compares are carry chains, and a
    // compare over the operands of an adder reads that adder's gates (they are shared).
    assert_eq!(adds.len(), 3, "{:?}", l.regions);
    assert!(carries >= 1, "{:?}", l.regions);
    for (k, (name, rec)) in l.regions.iter().enumerate() {
        assert_eq!(rec.width, 4, "{name}");
        assert_eq!(rec.parent, None, "{name}");
        let roles = roles_of(&l, k, base);
        let of = |f: fn(&craft_db::Role) -> bool| roles.iter().filter(|r| f(&r.0)).count();
        assert_eq!(of(|r| matches!(r, craft_db::Role::A(_))), 4, "{name}");
        assert_eq!(of(|r| matches!(r, craft_db::Role::B(_))), 4, "{name}");
        assert_eq!(of(|r| matches!(r, craft_db::Role::Cin)), 1, "{name}");
        match rec.kind {
            craft_db::ArithKind::Add => {
                assert_eq!(of(|r| matches!(r, craft_db::Role::Sum(_))), 4, "{name}");
                assert_eq!(of(|r| matches!(r, craft_db::Role::Cout)), 0, "{name}");
            }
            craft_db::ArithKind::CarryOut => {
                assert_eq!(of(|r| matches!(r, craft_db::Role::Sum(_))), 0, "{name}");
                assert_eq!(of(|r| matches!(r, craft_db::Role::Cout)), 1, "{name}");
            }
            craft_db::ArithKind::ArrayRead | craft_db::ArithKind::Sum => {
                panic!("{name}: no array read or sum region in an adder module")
            }
        }
        // Sorted by role, and every literal names a live node of the module.
        assert!(roles.windows(2).all(|w| w[0].0 < w[1].0), "{name}");
        assert!(roles.iter().all(|(_, l2)| l.bit.is_alive(l2.node())));
    }
    // Every tagged gate carries the tag of a region of the lowering, and there are many.
    let n = l.regions.len() as u32;
    let mut tagged = 0;
    for node in l.bit.nodes_of(t) {
        if matches!(l.bit.node_kind(node), NodeKind::And | NodeKind::Xor)
            && let Some(r) = l.bit.node_dp_region(node)
        {
            assert!((base..base + n).contains(&r.raw()));
            tagged += 1;
        }
    }
    assert!(tagged > 20, "{tagged}");
}

#[test]
fn sub_records_inverted_b_and_cin_true() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let s = nary(&mut ir, m, OpKind::Sub, &[a, b]);
    output(&mut ir, m, "s", s);
    let (l, _) = lowered_marked(&ir, 0);
    assert_eq!(l.regions.len(), 1);
    let roles = roles_of(&l, 0, 0);
    let get = |r: craft_db::Role| roles.iter().find(|x| x.0 == r).unwrap().1;
    assert_eq!(get(craft_db::Role::Cin), Lit::TRUE);
    let (la, lb) = (l.map.get(a).unwrap(), l.map.get(b).unwrap());
    for i in 0..4u32 {
        assert_eq!(get(craft_db::Role::A(i)), la[i as usize]);
        assert_eq!(get(craft_db::Role::B(i)), lb[i as usize].not());
    }
}

#[test]
fn comparator_has_no_sum_roles() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let c = icmp(&mut ir, m, Pred::Ult, a, b);
    output(&mut ir, m, "c", c);
    let (l, _) = lowered_marked(&ir, 0);
    assert_eq!(l.regions.len(), 1);
    assert_eq!(l.regions[0].1.kind, craft_db::ArithKind::CarryOut);
    let roles = roles_of(&l, 0, 0);
    assert!(
        roles
            .iter()
            .all(|(r, _)| !matches!(r, craft_db::Role::Sum(_)))
    );
    let cout = roles
        .iter()
        .find(|x| x.0 == craft_db::Role::Cout)
        .unwrap()
        .1;
    assert_eq!(cout.not(), l.map.get(c).unwrap()[0]);
}

#[test]
fn an_adder_of_constants_opens_no_region() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = konst(&mut ir, m, 4, 5);
    let y = konst(&mut ir, m, 4, 6);
    let s = nary(&mut ir, m, OpKind::Add, &[x, y]);
    output(&mut ir, m, "s", s);
    let (l, _) = lowered_marked(&ir, 0);
    assert!(l.regions.is_empty(), "{:?}", l.regions);
}

#[test]
fn the_sum_region_of_a_product_has_the_region_of_the_op_as_parent_and_holds_its_final_adder() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let op = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Mul,
                args: &[a, b],
            },
            Some(DpRegionId::new(0)),
            None,
        )
        .unwrap();
    let p = value(&ir, op);
    output(&mut ir, m, "p", p);
    let (l, _) = lowered_marked(&ir, 4);
    // The product is a sum region in the region of the op, and its final adder is an adder
    // region in the sum region (base 4: the sum region is region 4).
    assert_eq!(l.regions.len(), 2, "{:?}", l.regions);
    let kinds: Vec<_> = l.regions.iter().map(|(_, r)| (r.kind, r.parent)).collect();
    assert_eq!(
        kinds,
        vec![
            (craft_db::ArithKind::Sum, Some(DpRegionId::new(0))),
            (craft_db::ArithKind::Add, Some(DpRegionId::new(4))),
        ]
    );
}

#[test]
fn without_the_option_nothing_is_marked() {
    let (ir, ..) = alu(4, Group::Arith);
    let l = lowered_plain(&ir);
    assert_eq!(l.regions.len(), 0);
    assert_eq!(l.bit.arith_regions().count(), 0);
}

/// Two adders over distinct operands: two regions open, no gate is shared or folded.
fn two_adders() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let c = input(&mut ir, m, "c", 4);
    let s = nary(&mut ir, m, OpKind::Add, &[a, b]);
    let t = nary(&mut ir, m, OpKind::Add, &[b, c]);
    output(&mut ir, m, "s", s);
    output(&mut ir, m, "t", t);
    ir
}

/// Lowers `two_adders` with the region numbering at `base` as if `already` regions were open
/// (`LowerOpts::region_offset`, the way to reach the exits of the region number with real
/// input sizes: a number past the tag limit, a sum that overflows `u32`, a count that does not
/// fit `u32`). Returns the notes `SYN0138`.
fn unopened_notes(base: u32, already: usize) -> (Lowered, Vec<Diagnostic>) {
    unopened_notes_of(&two_adders(), base, already)
}

fn unopened_notes_of(ir: &WordIr, base: u32, already: usize) -> (Lowered, Vec<Diagnostic>) {
    let opts = LowerOpts {
        arith_regions: Some(base),
        region_offset: already,
        ..LowerOpts::default()
    };
    let l = lower(ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let notes = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0138")
        .cloned()
        .collect();
    (l, notes)
}

fn assert_two_unopened(base: u32, already: usize) {
    let (l, notes) = unopened_notes(base, already);
    assert_eq!(l.regions.len(), 0, "no region may open");
    assert_eq!(notes.len(), 1, "one note for the run: {notes:#?}");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(
        notes[0].message.starts_with("2 regions could not open"),
        "{}",
        notes[0].message
    );
}

#[test]
fn a_region_number_past_the_tag_limit_is_noted_with_its_count() {
    assert_two_unopened(3, craft_bit::hash::MAX_TAG as usize);
}

#[test]
fn a_region_number_that_overflows_u32_is_noted_with_its_count() {
    assert_two_unopened(3, u32::MAX as usize);
}

#[test]
fn a_region_count_that_does_not_fit_u32_is_noted_with_its_count() {
    assert_two_unopened(3, u32::MAX as usize + 1);
}

#[test]
fn the_first_region_at_the_tag_limit_opens_and_the_next_does_not() {
    // The tag of a region is its number plus one: number MAX_TAG - 1 is the last that fits, so of
    // two adders the first opens and the second is the one region counted. A `<=` in the fit
    // test lets the second one open (and its tag break the hash key).
    let (l, notes) = unopened_notes(craft_bit::hash::MAX_TAG - 1, 0);
    assert_eq!(l.regions.len(), 1);
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert!(
        notes[0].message.starts_with("1 regions could not open"),
        "{}",
        notes[0].message
    );
}

#[test]
fn two_modules_raise_one_note_with_the_summed_count() {
    let mut ir = WordIr::new();
    for name in ["top", "other"] {
        let m = ir.add_module(name).unwrap();
        let a = input(&mut ir, m, "a", 4);
        let b = input(&mut ir, m, "b", 4);
        let c = input(&mut ir, m, "c", 4);
        let s = nary(&mut ir, m, OpKind::Add, &[a, b]);
        let t = nary(&mut ir, m, OpKind::Add, &[b, c]);
        output(&mut ir, m, "s", s);
        output(&mut ir, m, "t", t);
    }
    let (l, notes) = unopened_notes_of(&ir, 3, craft_bit::hash::MAX_TAG as usize);
    assert_eq!(l.regions.len(), 0);
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert!(
        notes[0].message.starts_with("4 regions could not open"),
        "{}",
        notes[0].message
    );
}

#[test]
fn an_adder_that_makes_no_gate_is_not_counted_when_its_region_cannot_open() {
    // Constant operands fold: the region would have been taken back, so nothing is lost.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = konst(&mut ir, m, 4, 5);
    let y = konst(&mut ir, m, 4, 6);
    let s = nary(&mut ir, m, OpKind::Add, &[x, y]);
    output(&mut ir, m, "s", s);
    let (_, notes) = unopened_notes_of(&ir, 3, craft_bit::hash::MAX_TAG as usize);
    assert!(notes.is_empty(), "{notes:#?}");
}

#[test]
fn regions_that_open_raise_no_note() {
    let (l, notes) = unopened_notes(3, 0);
    assert_eq!(l.regions.len(), 2);
    assert!(notes.is_empty(), "{notes:#?}");
}

fn gate_count(l: &Lowered) -> usize {
    let t = top(&l.bit);
    l.bit
        .nodes_of(t)
        .into_iter()
        .filter(|&n| matches!(l.bit.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count()
}

#[test]
fn the_marks_change_no_gate_count_at_lowering() {
    // `add`, `sub`, `neg` and the ten compares share gates over the same operands; a product
    // and a sum of three operands go through the counter tree and its final adder.
    let (ir, ..) = alu(8, Group::Arith);
    let plain = lowered_plain(&ir);
    let (marked, _) = lowered_marked(&ir, 4);
    assert_eq!(gate_count(&plain), gate_count(&marked));
    let mut mul = WordIr::new();
    let m = mul.add_module("top").unwrap();
    let a = input(&mut mul, m, "a", 6);
    let b = input(&mut mul, m, "b", 6);
    let c = input(&mut mul, m, "c", 6);
    let p = nary(&mut mul, m, OpKind::Mul, &[a, b]);
    let s = nary(&mut mul, m, OpKind::Add, &[a, b, c]);
    output(&mut mul, m, "p", p);
    output(&mut mul, m, "s", s);
    let plain = lowered_plain(&mul);
    let (marked, _) = lowered_marked(&mul, 4);
    assert_eq!(gate_count(&plain), gate_count(&marked));
}

// ---- the array mark ---------------------------------------------------------------------------

/// A module `top` with a one-hot read of `rows` rows of `width` bits,
/// `y = onehot_mux(sel, d0 ..)`, marked as the read of an array when `array` (what the
/// frontend does for a decoded read).
fn read_of(rows: u32, width: u32, array: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let sel = input(&mut ir, m, "sel", rows);
    let d: Vec<ValueId> = (0..rows)
        .map(|i| input(&mut ir, m, &format!("d{i}"), width))
        .collect();
    let op = ir
        .add_op(m, OpSpec::OnehotMux { sel, data: &d }, None, None)
        .unwrap();
    if array {
        ir.set_array_read(op).unwrap();
    }
    let y = value(&ir, op);
    output(&mut ir, m, "y", y);
    ir
}

/// A flagged read of `rows` rows of 8 bits.
fn memory_read(rows: u32) -> WordIr {
    read_of(rows, 8, true)
}

fn lowered_array(ir: &WordIr, arrays: bool) -> Lowered {
    let opts = LowerOpts {
        arith_regions: Some(0),
        arrays,
        ..LowerOpts::default()
    };
    let l = lower(ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let table = regions(l.regions.len() as u32);
    let report = craft_bit::verify(&l.bit, &table);
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l
}

#[test]
fn the_read_of_a_memory_is_one_array_region_with_row_and_data_roles() {
    let ir = memory_read(16);
    let l = lowered_array(&ir, true);
    assert_eq!(l.regions.len(), 1);
    let rec = l.regions[0].1;
    assert_eq!(
        (rec.kind, rec.width, rec.parent),
        (craft_db::ArithKind::ArrayRead, 8, None)
    );
    assert_eq!(l.regions[0].0, "top.array0");
    let roles = roles_of(&l, 0, 0);
    let rows: Vec<u32> = roles
        .iter()
        .filter_map(|(r, _)| match r {
            craft_db::Role::Row(0, i) => Some(*i),
            _ => None,
        })
        .collect();
    assert_eq!(rows, (0..16).collect::<Vec<_>>());
    let bits = roles
        .iter()
        .filter(|(r, _)| matches!(r, craft_db::Role::RData(_)))
        .count();
    assert_eq!(bits, 8);
    // Every gate between the row selects and the data bits has the tag of the region: 16 term
    // ANDs and 15 tree ANDs for each of the 8 bits.
    let tagged = l
        .bit
        .nodes_of(top(&l.bit))
        .into_iter()
        .filter(|n| l.bit.node_dp_region(*n) == Some(DpRegionId::new(0)))
        .count();
    assert_eq!(tagged, 8 * (16 + 15));
}

#[test]
fn every_bit_of_an_array_read_groups_the_rows_the_same_way() {
    let ir = memory_read(16);
    let l = lowered_array(&ir, true);
    let roles = roles_of(&l, 0, 0);
    let sel_of: BTreeMap<u32, u32> = roles
        .iter()
        .filter_map(|(r, lit)| match r {
            craft_db::Role::Row(0, i) => Some((lit.node().raw(), *i)),
            _ => None,
        })
        .collect();
    // The row of a term `sel[i] & d_i[b]`.
    let term = |n: craft_bit::NodeId| -> Option<u32> {
        if l.bit.node_kind(n) != NodeKind::And {
            return None;
        }
        l.bit
            .fanins(n)
            .iter()
            .find_map(|f| sel_of.get(&f.node().raw()).copied())
    };
    let pairs = |b: u32| -> BTreeSet<(u32, u32)> {
        let root = roles
            .iter()
            .find(|(r, _)| *r == craft_db::Role::RData(b))
            .unwrap()
            .1
            .node();
        let mut seen = BTreeSet::new();
        let mut stack = vec![root];
        let mut out = BTreeSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n.raw()) || l.bit.node_kind(n) != NodeKind::And {
                continue;
            }
            assert_eq!(l.bit.node_dp_region(n), Some(DpRegionId::new(0)));
            let [a, c] = l.bit.fanins(n);
            if let (Some(i), Some(j)) = (term(a.node()), term(c.node())) {
                out.insert((i.min(j), i.max(j)));
            }
            stack.push(a.node());
            stack.push(c.node());
        }
        out
    };
    let want: BTreeSet<(u32, u32)> = (0..8).map(|k| (2 * k, 2 * k + 1)).collect();
    assert_eq!(pairs(0), want);
    for b in 1..8 {
        assert_eq!(pairs(b), want, "bit {b}");
    }
}

#[test]
fn a_read_with_the_array_marks_off_opens_no_region() {
    let ir = memory_read(16);
    assert_eq!(lowered_array(&ir, false).regions.len(), 0);
    assert_eq!(lowered_array(&ir, true).regions.len(), 1);
}

/// The ANDs that carry the tag of region `k` in the top module.
fn tagged_with(l: &Lowered, k: u32) -> usize {
    l.bit
        .nodes_of(top(&l.bit))
        .into_iter()
        .filter(|n| l.bit.node_dp_region(*n) == Some(DpRegionId::new(k)))
        .count()
}

#[test]
fn a_onehot_mux_that_is_no_array_read_opens_no_region_whatever_its_size() {
    // A unique `case` or a CSR read mux is a `onehot_mux` too; only the frontend's mark makes an
    // array read. Both knobs are on, the ops have 16 and 40 arms.
    for rows in [16, 40] {
        let l = lowered_array(&read_of(rows, 8, false), true);
        assert_eq!(l.regions.len(), 0, "{rows} arms");
        assert_eq!(l.bit.arith_regions().count(), 0, "{rows} arms");
    }
}

#[test]
fn array_reads_of_17_and_24_rows_and_of_one_bit_are_regions_with_every_role() {
    for (rows, width) in [(17u32, 8u32), (24, 8), (16, 1), (24, 1)] {
        let l = lowered_array(&read_of(rows, width, true), true);
        assert_eq!(l.regions.len(), 1, "{rows} x {width}");
        assert_eq!(l.regions[0].1.width, width);
        let roles = roles_of(&l, 0, 0);
        let row_roles = roles
            .iter()
            .filter(|(r, _)| matches!(r, craft_db::Role::Row(0, _)))
            .count();
        let bit_roles = roles
            .iter()
            .filter(|(r, _)| matches!(r, craft_db::Role::RData(_)))
            .count();
        assert_eq!(
            (row_roles as u32, bit_roles as u32),
            (rows, width),
            "{rows} x {width}"
        );
        // One AND of each row and rows - 1 of the tree, for each bit.
        assert_eq!(
            tagged_with(&l, 0) as u32,
            width * (2 * rows - 1),
            "{rows} x {width}"
        );
    }
}

#[test]
fn an_array_read_with_constant_rows_keeps_the_roles_of_all_its_bits() {
    // Row 0 is the constant 0 (no gate) and row 1 the constant 15 (the select itself).
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let sel = input(&mut ir, m, "sel", 16);
    let c0 = ir
        .add_op(m, OpSpec::Const(&Bits::from_u64(4, 0).unwrap()), None, None)
        .unwrap();
    let c1 = ir
        .add_op(
            m,
            OpSpec::Const(&Bits::from_u64(4, 15).unwrap()),
            None,
            None,
        )
        .unwrap();
    let mut d = vec![value(&ir, c0), value(&ir, c1)];
    for i in 2..16 {
        d.push(input(&mut ir, m, &format!("d{i}"), 4));
    }
    let op = ir
        .add_op(m, OpSpec::OnehotMux { sel, data: &d }, None, None)
        .unwrap();
    ir.set_array_read(op).unwrap();
    let y = value(&ir, op);
    output(&mut ir, m, "y", y);
    let l = lowered_array(&ir, true);
    assert_eq!(l.regions.len(), 1);
    assert_eq!(roles_of(&l, 0, 0).len(), 16 + 4);
    // 14 ANDs of the variable rows and the tree over the 15 terms that are not zero, a bit.
    assert_eq!(tagged_with(&l, 0), 4 * (14 + 14));
}

#[test]
fn a_second_read_that_overlaps_an_earlier_one_keeps_all_its_gates_tagged() {
    // Two reads of the same select and data: the second must not reuse the gates of the first,
    // or a gate of its tree would carry the tag of the other region.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let sel = input(&mut ir, m, "sel", 16);
    let d: Vec<ValueId> = (0..16)
        .map(|i| input(&mut ir, m, &format!("d{i}"), 8))
        .collect();
    for name in ["y0", "y1"] {
        let op = ir
            .add_op(m, OpSpec::OnehotMux { sel, data: &d }, None, None)
            .unwrap();
        ir.set_array_read(op).unwrap();
        let y = value(&ir, op);
        output(&mut ir, m, name, y);
    }
    let l = lowered_array(&ir, true);
    assert_eq!(l.regions.len(), 2);
    assert_eq!(tagged_with(&l, 0), 8 * (16 + 15));
    assert_eq!(tagged_with(&l, 1), 8 * (16 + 15));
}

#[test]
fn an_add_lowers_to_the_graph_of_the_table_entry() {
    // The adder of the lowering is the entry of the architecture table, built by the same
    // builder as a rebuild: the gates of `build_adder` of `AdderArch::CANONICAL`. The
    // comparison is not vacuous: some other entry of the catalogue has another gate count.
    use sc_synth::adders::{BitSink, build_adder};
    use sc_synth::prefix::AdderArch;
    let gates = |bit: &BitIr, m: BModuleId| {
        bit.nodes_of(m)
            .into_iter()
            .filter(|n| matches!(bit.node_kind(*n), NodeKind::And | NodeKind::Xor))
            .count()
    };
    for width in [2u32, 5, 8, 16, 33] {
        let l = lowered_plain(&single_op(width, OpKind::Add));
        let got = gates(&l.bit, top(&l.bit));
        let built = |arch: AdderArch| {
            let mut ir = BitIr::new();
            let m = ir.add_module("adder");
            let mut a = Vec::new();
            let mut b = Vec::new();
            for i in 0..width {
                a.push(ir.add_input(m, "a", i).unwrap());
                b.push(ir.add_input(m, "b", i).unwrap());
            }
            let sums = {
                let mut s = BitSink::new(&mut ir, m, None);
                build_adder(&mut s, arch, &a, &b, Lit::FALSE, false)
                    .unwrap()
                    .0
            };
            for (k, o) in sums.iter().enumerate() {
                ir.add_output(m, "s", k as u32, *o).unwrap();
            }
            gates(&ir, m)
        };
        assert_eq!(got, built(AdderArch::CANONICAL), "add of {width} bits");
        if width >= 8 {
            let others = AdderArch::catalogue(width as usize)
                .into_iter()
                .filter(|a| *a != AdderArch::CANONICAL)
                .filter(|a| built(*a) != got)
                .count();
            assert!(
                others > 0,
                "add of {width} bits: every entry has the same count"
            );
        }
    }
}
