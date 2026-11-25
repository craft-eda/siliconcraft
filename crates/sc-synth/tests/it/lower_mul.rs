//! The lowering of `mul`, the divide and remainder ops and `add` of three or more operands:
//! exhaustive against the reference evaluator at small widths, random vectors at the widths of
//! interest, SAT sweeping against reference products at wide widths, and the sizes.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::expect_used,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::type_complexity,
    reason = "tests; a, b, x are operands, and widths are small"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use sc_api::diag::{Diagnostic, Severity};
use sc_bit::{BModuleId, BitIr, Lit, NodeKind, name_key};
use sc_check::{CheckOpts, Patterns, Values, check_comb, comb_cut, pair, simulate};
use sc_db::{Db, DpRegionTable, LibSet, LoadedLib};
use sc_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_sat::{BatSolver, Budget};
use sc_synth::lower::check::self_check;
use sc_synth::{DontUse, LowerOpts, Lowered, MatchLib, lower};
use sc_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, ValueId, VerifyOptions, WModuleId, WordIr, verify,
};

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
        let dir = sc_testdata::sky130_hd();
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

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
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
    let report = sc_bit::verify(&l.bit, &table);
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
        if i.dir == sc_bit::BitPortDir::Out {
            let d = go(bit, Lit::from_raw(i.driver), &mut memo);
            let e = out.entry(bit.str(i.name).to_owned()).or_insert(0);
            *e = (*e).max(d);
        }
    }
    out
}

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
}

fn ext(ir: &mut WordIr, m: WModuleId, kind: OpKind, a: ValueId, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Ext { kind, a, width }, None, None)
        .unwrap();
    value(ir, op)
}

// ---- random numbers and gate counts -----------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn mask(width: u32) -> u64 {
    if width >= 64 {
        u64::MAX
    } else {
        (1 << width) - 1
    }
}

/// The number of AND and XOR nodes of module `top`.
fn gates(bit: &BitIr) -> (usize, usize) {
    let m = top(bit);
    let count = |k: NodeKind| {
        bit.nodes_of(m)
            .into_iter()
            .filter(|n| bit.node_kind(*n) == k)
            .count()
    };
    (count(NodeKind::And), count(NodeKind::Xor))
}

// ---- operand shapes ---------------------------------------------------------------------------

/// How an operand of the result width is made.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Pat {
    /// An input of the result width.
    Plain,
    /// The sign extension of an input of this many bits.
    Sext(u32),
    /// The zero extension of an input of this many bits.
    Zext(u32),
}

/// The operand `name` of `width` bits in the shape `pat`. Returns the input and the operand.
fn operand(ir: &mut WordIr, m: WModuleId, name: &str, width: u32, pat: Pat) -> (ValueId, ValueId) {
    match pat {
        Pat::Plain => {
            let x = input(ir, m, name, width);
            (x, x)
        }
        Pat::Sext(n) | Pat::Zext(n) => {
            let x = input(ir, m, name, n);
            if n == width {
                return (x, x);
            }
            let kind = if matches!(pat, Pat::Sext(_)) {
                OpKind::Sext
            } else {
                OpKind::Zext
            };
            (x, ext(ir, m, kind, x, width))
        }
    }
}

/// A module `top` with the operands `a` and `b` of `width` bits in the shapes `pa` and `pb`,
/// and one output for each of `kinds`, named by the op.
fn shaped(
    width: u32,
    pa: Pat,
    pb: Pat,
    kinds: &[OpKind],
) -> (WordIr, [ValueId; 2], Vec<(String, ValueId)>) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let (xa, a) = operand(&mut ir, m, "a", width, pa);
    let (xb, b) = operand(&mut ir, m, "b", width, pb);
    let mut outs = Vec::new();
    for k in kinds {
        let v = nary(&mut ir, m, *k, &[a, b]);
        let name = k.name().trim_start_matches("word.");
        outs.push((name.to_owned(), v));
        output(&mut ir, m, name, v);
    }
    (ir, [xa, xb], outs)
}

const ARITH: [OpKind; 5] = [
    OpKind::Mul,
    OpKind::DivU,
    OpKind::DivS,
    OpKind::ModU,
    OpKind::ModS,
];

/// Compares every bit of `outs` that the evaluator cares about, over `cases` (the values of
/// `ins`), with the simulation of `l`. Returns the number of bits compared and the number of
/// don't-care bits skipped.
fn compare(
    ir: &WordIr,
    l: &Lowered,
    ins: &[ValueId],
    outs: &[(String, ValueId)],
    cases: &[Vec<u64>],
    what: &str,
) -> (usize, usize) {
    let vals = sim(l, ins, cases);
    let ev = Evaluator::new(ir, ir.modules()[0]).unwrap();
    let (mut compared, mut skipped) = (0, 0);
    for (p, case) in cases.iter().enumerate() {
        let free: Vec<(ValueId, Bits)> = ins
            .iter()
            .zip(case)
            .map(|(v, x)| (*v, Bits::from_u64(ir.value_width(*v), *x).unwrap()))
            .collect();
        let got = ev.eval(&free).unwrap();
        for (name, v) in outs {
            let val = &got.iter().find(|(x, _)| x == v).unwrap().1;
            for k in 0..ir.value_width(*v) {
                if !val.care.bit(k) {
                    skipped += 1;
                    continue;
                }
                let have = vals
                    .bit(l.map.get(*v).unwrap()[k as usize], p as u32)
                    .unwrap();
                assert_eq!(have, val.bits.bit(k), "{what}: {name}{case:x?} bit {k}");
                compared += 1;
            }
        }
    }
    (compared, skipped)
}

/// Every combination of the input values.
fn all_cases(widths: &[u32]) -> Vec<Vec<u64>> {
    let total: u32 = widths.iter().sum();
    (0..1u64 << total)
        .map(|p| {
            let mut shift = 0;
            widths
                .iter()
                .map(|w| {
                    let v = p >> shift & mask(*w);
                    shift += w;
                    v
                })
                .collect()
        })
        .collect()
}

fn random_cases(widths: &[u32], count: usize, seed: u64) -> Vec<Vec<u64>> {
    let mut rng = Rng(seed);
    (0..count)
        .map(|p| {
            widths
                .iter()
                .map(|w| match p {
                    0 => 0,
                    1 => mask(*w),
                    2 => 1 << (w - 1),
                    3 => mask(*w) >> 1,
                    _ => rng.next() & mask(*w),
                })
                .collect()
        })
        .collect()
}

// ---- exhaustive against the evaluator ---------------------------------------------------------

#[test]
fn exhaustive_widths_1_to_5() {
    for width in 1..=5u32 {
        let (ir, ins, outs) = shaped(width, Pat::Plain, Pat::Plain, &ARITH);
        let l = lowered(&ir);
        let cases = all_cases(&[width, width]);
        let (compared, skipped) = compare(&ir, &l, &ins, &outs, &cases, "plain");
        // Only `b = 0` is a don't-care, and only for the four divide and remainder ops.
        let w = width as usize;
        assert_eq!(skipped, (4 * w) << width, "width {width}");
        assert_eq!(compared + skipped, (5 * w) << (2 * width), "width {width}");
    }
}

#[test]
fn signed_mul_patterns() {
    // Every shape of the two operands: a sign extension, a zero extension or a plain input, at
    // result widths below, at and above the width of the product.
    let mut configs = 0;
    let mut compared = 0;
    for n in 1..=4u32 {
        for m in 1..=4u32 {
            let lo = n.max(m);
            let mut widths = vec![lo, lo + 1, n + m - 1, n + m, n + m + 1];
            widths.retain(|w| *w >= lo);
            widths.sort_unstable();
            widths.dedup();
            for w in widths {
                for (pa, pb) in [
                    (Pat::Sext(n), Pat::Sext(m)),
                    (Pat::Sext(n), Pat::Zext(m)),
                    (Pat::Zext(n), Pat::Sext(m)),
                    (Pat::Zext(n), Pat::Zext(m)),
                    (Pat::Sext(n), Pat::Plain),
                    (Pat::Plain, Pat::Sext(m)),
                ] {
                    let (ir, ins, outs) = shaped(w, pa, pb, &[OpKind::Mul]);
                    let l = lowered(&ir);
                    let widths_in: Vec<u32> = ins.iter().map(|v| ir.value_width(*v)).collect();
                    let cases = all_cases(&widths_in);
                    let what = format!("{pa:?} x {pb:?} at {w} bits");
                    let (c, skipped) = compare(&ir, &l, &ins, &outs, &cases, &what);
                    assert_eq!(skipped, 0, "{what}");
                    compared += c;
                    configs += 1;
                }
            }
        }
    }
    assert!(configs > 300, "{configs} shapes");
    assert!(compared > 500_000, "{compared} bits");
}

#[test]
fn signed_pattern_makes_fewer_gates_than_the_unsigned_array() {
    // A sign-extended 8 x 8 product at 16 bits: the Baugh-Wooley array has 64 products, the
    // unsigned array of the extended operands about twice as many.
    let (ir, _, _) = shaped(16, Pat::Sext(8), Pat::Sext(8), &[OpKind::Mul]);
    let (sa, sx) = gates(&lowered_plain(&ir).bit);
    let (ir, _, _) = shaped(16, Pat::Plain, Pat::Plain, &[OpKind::Mul]);
    let (pa, px) = gates(&lowered_plain(&ir).bit);
    assert!(2 * (sa + sx) < pa + px, "{} against {}", sa + sx, pa + px);
}

/// A module `top` that adds `count` inputs of `width` bits.
fn adder_tree(count: usize, width: u32) -> (WordIr, Vec<ValueId>, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = (0..count)
        .map(|i| input(&mut ir, m, &format!("i{i}"), width))
        .collect();
    let s = nary(&mut ir, m, OpKind::Add, &ins);
    output(&mut ir, m, "s", s);
    (ir, ins, s)
}

#[test]
fn multi_operand_add() {
    // 3 to 6 operands, exhaustive at the widths where that is small, against the evaluator.
    for (count, width) in [
        (3usize, 1u32),
        (3, 2),
        (3, 3),
        (3, 4),
        (4, 3),
        (5, 2),
        (6, 2),
    ] {
        let (ir, ins, s) = adder_tree(count, width);
        let l = lowered(&ir);
        let cases = all_cases(&vec![width; count]);
        let outs = [("s".to_owned(), s)];
        let (compared, skipped) = compare(&ir, &l, &ins, &outs, &cases, "add");
        assert_eq!(skipped, 0);
        assert_eq!(compared, (width as usize) << (count as u32 * width));
    }
    // Many operands, random: up to 40, past several steps of the series of heights.
    for (count, width) in [(7usize, 8u32), (13, 12), (20, 16), (40, 8)] {
        let (ir, ins, s) = adder_tree(count, width);
        let l = lowered(&ir);
        let outs = [("s".to_owned(), s)];
        let cases = random_cases(&vec![width; count], 512, 11);
        let (compared, _) = compare(&ir, &l, &ins, &outs, &cases, "add");
        assert_eq!(compared, width as usize * 512);
    }
}

#[test]
fn multi_operand_add_with_constants_and_repeats() {
    // a + a + 5 + b + 255: the constants fold into one, the repeated operand is two rows.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let five = konst(&mut ir, m, 8, 5);
    let ff = konst(&mut ir, m, 8, 255);
    let s = nary(&mut ir, m, OpKind::Add, &[a, a, five, b, ff]);
    output(&mut ir, m, "s", s);
    let l = lowered(&ir);
    let cases = all_cases(&[8, 8]);
    let outs = [("s".to_owned(), s)];
    let (compared, _) = compare(&ir, &l, &[a, b], &outs, &cases, "add");
    assert_eq!(compared, 8 * 65536);
}

#[test]
fn add_of_many_operands_is_shallower_than_a_chain() {
    // Eight 16-bit operands: a chain of seven Brent-Kung adders is 7 * 14 deep; the Dadda tree
    // has four stages of full adders (3 levels each) and one adder of 14.
    let (ir, _, _) = adder_tree(8, 16);
    let l = lowered_plain(&ir);
    let d = depths(&l.bit, top(&l.bit))["s"];
    assert!(d <= 4 * 3 + 14, "depth {d}");
}

// ---- constants --------------------------------------------------------------------------------

fn const_mul(width: u32, c: u64, const_first: bool) -> (WordIr, ValueId, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", width);
    let k = konst(&mut ir, m, width, c);
    let args = if const_first { [k, a] } else { [a, k] };
    let v = nary(&mut ir, m, OpKind::Mul, &args);
    output(&mut ir, m, "y", v);
    (ir, a, v)
}

#[test]
fn csd_constant_mul() {
    // Every constant at 6 bits, on both sides, against the evaluator.
    for c in 0..64u64 {
        for first in [false, true] {
            let (ir, a, y) = const_mul(6, c, first);
            let l = lowered(&ir);
            let outs = [("y".to_owned(), y)];
            let cases = all_cases(&[6]);
            let (compared, _) = compare(&ir, &l, &[a], &outs, &cases, &format!("x * {c}"));
            assert_eq!(compared, 6 * 64);
        }
    }
    // 7 is 8 - 1: the gates of one subtract of a shifted operand, and no more.
    let (ir, _, _) = const_mul(8, 7, false);
    let seven = gates(&lowered(&ir).bit);
    let mut sub_ir = WordIr::new();
    let m = sub_ir.add_module("top").unwrap();
    let a = input(&mut sub_ir, m, "a", 8);
    let three = konst(&mut sub_ir, m, 8, 3);
    let sh = nary(&mut sub_ir, m, OpKind::Shl, &[a, three]);
    let d = nary(&mut sub_ir, m, OpKind::Sub, &[sh, a]);
    output(&mut sub_ir, m, "y", d);
    let sub = gates(&lowered(&sub_ir).bit);
    assert_eq!(seven, sub, "x * 7 against (x << 3) - x");
    // A power of two is a shift: no gate. 0 is zeros.
    for c in [0u64, 1, 2, 4, 64, 128] {
        let (ir, _, _) = const_mul(8, c, false);
        assert_eq!(gates(&lowered(&ir).bit), (0, 0), "x * {c}");
    }
    // -1 is a negation.
    let (ir, _, _) = const_mul(8, 255, false);
    let minus_one = gates(&lowered(&ir).bit);
    let mut neg_ir = WordIr::new();
    let m = neg_ir.add_module("top").unwrap();
    let a = input(&mut neg_ir, m, "a", 8);
    let n = nary(&mut neg_ir, m, OpKind::Neg, &[a]);
    output(&mut neg_ir, m, "y", n);
    assert_eq!(
        minus_one,
        gates(&lowered(&neg_ir).bit),
        "x * -1 against neg x"
    );
}

#[test]
fn csd_uses_fewer_rows_than_the_binary_form() {
    // 0x7F is 128 - 1: one subtract. The binary form has 7 rows.
    let (ir, _, _) = const_mul(16, 0x7F, false);
    let (a, x) = gates(&lowered_plain(&ir).bit);
    let (ir, _, _) = const_mul(16, 0x55, false);
    let (b, y) = gates(&lowered_plain(&ir).bit);
    assert!(a + x < b + y, "{} against {}", a + x, b + y);
    // Wide constants: 40 bits, a pattern of 20 ones.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 40);
    let k = ir
        .add_op(
            m,
            OpSpec::Const(&Bits::from_u64(40, 0x0055_5555_5555).unwrap()),
            None,
            None,
        )
        .unwrap();
    let k = value(&ir, k);
    let v = nary(&mut ir, m, OpKind::Mul, &[a, k]);
    output(&mut ir, m, "y", v);
    let l = lowered(&ir);
    let outs = [("y".to_owned(), v)];
    let cases = random_cases(&[40], 256, 5);
    let (compared, _) = compare(&ir, &l, &[a], &outs, &cases, "wide constant");
    assert_eq!(compared, 40 * 256);
}

// ---- divide and remainder ---------------------------------------------------------------------

fn div_const(width: u32, kind: OpKind, c: u64) -> (WordIr, ValueId, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", width);
    let k = konst(&mut ir, m, width, c);
    let v = nary(&mut ir, m, kind, &[a, k]);
    output(&mut ir, m, "y", v);
    (ir, a, v)
}

fn note_messages(l: &Lowered, code: &str) -> Vec<String> {
    l.diags
        .iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn divs_min_by_minus_one() {
    for width in 2..=8u32 {
        let min = 1u64 << (width - 1);
        let ones = mask(width);
        // Non-constant operands.
        let (ir, ins, outs) = shaped(width, Pat::Plain, Pat::Plain, &[OpKind::DivS, OpKind::ModS]);
        let l = lowered_plain(&ir);
        assert_eq!(run(&l, &ins, &[min, ones], outs[0].1), min, "min / -1");
        assert_eq!(run(&l, &ins, &[min, ones], outs[1].1), 0, "min % -1");
        assert_eq!(run(&l, &ins, &[min, 1], outs[0].1), min, "min / 1");
        // The divisor -1 as a constant.
        let (ir, a, y) = div_const(width, OpKind::DivS, ones);
        let l = lowered_plain(&ir);
        assert_eq!(run(&l, &[a], &[min], y), min, "min / const -1");
    }
}

#[test]
fn signed_division_rounds_toward_zero() {
    // 8 bits: -7 / 2 = -3 remainder -1; -7 / -2 = 3 remainder -1; 7 / -2 = -3 remainder 1.
    let (ir, ins, outs) = shaped(
        8,
        Pat::Plain,
        Pat::Plain,
        &[OpKind::DivS, OpKind::ModS, OpKind::DivU, OpKind::ModU],
    );
    let l = lowered_plain(&ir);
    let neg = |v: i64| (v as u64) & 0xFF;
    for (a, b, q, r) in [
        (-7i64, 2i64, -3i64, -1i64),
        (-7, -2, 3, -1),
        (7, -2, -3, 1),
        (7, 2, 3, 1),
        (-128, 3, -42, -2),
        (127, -128, 0, 127),
        (-1, 2, 0, -1),
        (-8, 4, -2, 0),
    ] {
        assert_eq!(
            run(&l, &ins, &[neg(a), neg(b)], outs[0].1),
            neg(q),
            "{a} / {b}"
        );
        assert_eq!(
            run(&l, &ins, &[neg(a), neg(b)], outs[1].1),
            neg(r),
            "{a} % {b}"
        );
    }
    // The same through a power of two divisor, which takes the sign bias.
    for (k, c) in [(1u32, 2i64), (2, 4), (3, 8), (6, 64)] {
        let (ir, a, y) = div_const(8, OpKind::DivS, c as u64);
        let l = lowered_plain(&ir);
        let (ir2, a2, y2) = div_const(8, OpKind::ModS, c as u64);
        let l2 = lowered_plain(&ir2);
        for x in [
            -128i64, -127, -65, -64, -63, -9, -8, -7, -1, 0, 1, 7, 8, 9, 63, 64, 127,
        ] {
            assert_eq!(
                run(&l, &[a], &[neg(x)], y),
                neg(x / c),
                "{x} / {c} (k = {k})"
            );
            assert_eq!(
                run(&l2, &[a2], &[neg(x)], y2),
                neg(x % c),
                "{x} % {c} (k = {k})"
            );
        }
    }
}

#[test]
fn div_by_zero_is_dontcare() {
    // A constant zero divisor: zeros, and the note SYN0113 counts the bits.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let z = konst(&mut ir, m, 8, 0);
    let q = nary(&mut ir, m, OpKind::DivU, &[a, z]);
    let r = nary(&mut ir, m, OpKind::ModS, &[a, z]);
    output(&mut ir, m, "q", q);
    output(&mut ir, m, "r", r);
    let l = lowered(&ir);
    for v in [q, r] {
        assert!(l.map.get(v).unwrap().iter().all(|x| *x == Lit::FALSE));
    }
    let notes = note_messages(&l, "SYN0113");
    assert_eq!(
        notes,
        ["module top: 16 bits of a divide by the constant 0 were lowered to 0"]
    );
    assert_eq!(note_messages(&l, "SYN0102"), Vec::<String>::new());
    assert_eq!(gates(&l.bit), (0, 0));
    // A divisor that is not constant: the evaluator holds every result bit open at b = 0 and
    // the lowering matches it everywhere else (the self-check in `lowered` and the exhaustive
    // comparison both skip the open bits).
    let (ir, ins, outs) = shaped(4, Pat::Plain, Pat::Plain, &ARITH[1..]);
    let l = lowered(&ir);
    assert_eq!(note_messages(&l, "SYN0113"), Vec::<String>::new());
    assert_eq!(note_messages(&l, "SYN0102"), Vec::<String>::new());
    let cases: Vec<Vec<u64>> = (0..16).map(|a| vec![a, 0]).collect();
    let (compared, skipped) = compare(&ir, &l, &ins, &outs, &cases, "b = 0");
    assert_eq!((compared, skipped), (0, 4 * 4 * 16));
}

#[test]
fn pow2_divisor_is_slice() {
    for width in [4u32, 8, 16] {
        for k in 0..width {
            let (ir, a, y) = div_const(width, OpKind::DivU, 1 << k);
            let l = lowered(&ir);
            assert_eq!(gates(&l.bit), (0, 0), "divu by 2^{k}");
            let (ins, got) = (l.map.get(a).unwrap(), l.map.get(y).unwrap());
            for (i, g) in got.iter().enumerate() {
                let want = ins.get(i + k as usize).copied().unwrap_or(Lit::FALSE);
                assert_eq!(*g, want, "width {width}: divu by 2^{k}, bit {i}");
            }
            let (ir, a, y) = div_const(width, OpKind::ModU, 1 << k);
            let l = lowered(&ir);
            assert_eq!(gates(&l.bit), (0, 0), "modu by 2^{k}");
            let (ins, got) = (l.map.get(a).unwrap(), l.map.get(y).unwrap());
            for (i, g) in got.iter().enumerate() {
                let want = if i < k as usize { ins[i] } else { Lit::FALSE };
                assert_eq!(*g, want, "width {width}: modu by 2^{k}, bit {i}");
            }
        }
    }
    // The signed forms are a bias and a shift: far smaller than the array, and exact.
    let (ir, _, _) = div_const(16, OpKind::DivS, 8);
    let (a, x) = gates(&lowered_plain(&ir).bit);
    let (ir, _, _) = div_const(16, OpKind::DivS, 7);
    let (b, y) = gates(&lowered_plain(&ir).bit);
    assert!(10 * (a + x) < b + y, "{} against {}", a + x, b + y);
    for kind in [OpKind::DivS, OpKind::ModS] {
        for k in 0..7u32 {
            let (ir, a, y) = div_const(8, kind, 1 << k);
            let l = lowered(&ir);
            let outs = [("y".to_owned(), y)];
            let (compared, _) = compare(
                &ir,
                &l,
                &[a],
                &outs,
                &all_cases(&[8]),
                &format!("{kind:?} 2^{k}"),
            );
            assert_eq!(compared, 8 * 256);
        }
    }
}

#[test]
fn divide_by_every_constant() {
    // Every constant divisor at 6 bits, all four ops, against the evaluator.
    for kind in [OpKind::DivU, OpKind::DivS, OpKind::ModU, OpKind::ModS] {
        for c in 0..64u64 {
            let (ir, a, y) = div_const(6, kind, c);
            let l = lowered(&ir);
            let outs = [("y".to_owned(), y)];
            let (compared, skipped) = compare(
                &ir,
                &l,
                &[a],
                &outs,
                &all_cases(&[6]),
                &format!("{kind:?} by {c}"),
            );
            assert_eq!(compared + skipped, 6 * 64);
            assert_eq!(skipped, if c == 0 { 6 * 64 } else { 0 });
        }
    }
}

// ---- random vectors at the widths of interest -------------------------------------------------

#[test]
fn random_vectors_8_16_32_and_17x17() {
    for width in [8u32, 16, 32] {
        let (ir, ins, outs) = shaped(width, Pat::Plain, Pat::Plain, &ARITH);
        let l = lowered(&ir);
        let cases = random_cases(&[width, width], 4096, u64::from(width));
        let (compared, skipped) = compare(&ir, &l, &ins, &outs, &cases, "plain");
        assert!(compared > 4096 * 4 * width as usize, "{compared}");
        // Only `b = 0` is open, in each of the four divide and remainder ops.
        let zero_b = cases.iter().filter(|c| c[1] == 0).count();
        assert_eq!(skipped, 4 * width as usize * zero_b);
        // The widening product of two halves, with the sign extensions.
        let h = width / 2;
        let (ir, ins, outs) = shaped(
            width,
            Pat::Sext(h),
            Pat::Sext(h),
            &[OpKind::Mul, OpKind::DivS, OpKind::ModS],
        );
        let l = lowered(&ir);
        let cases = random_cases(&[h, h], 4096, 100 + u64::from(width));
        let (compared, _) = compare(&ir, &l, &ins, &outs, &cases, "sext halves");
        assert!(compared > 4096 * width as usize, "{compared}");
    }
    // The Ibex RV32MFast shape: 17 x 17 signed to 34 bits.
    let (ir, ins, outs) = shaped(34, Pat::Sext(17), Pat::Sext(17), &[OpKind::Mul]);
    let l = lowered(&ir);
    let cases = random_cases(&[17, 17], 4096, 17);
    let (compared, skipped) = compare(&ir, &l, &ins, &outs, &cases, "17x17");
    assert_eq!((compared, skipped), (4096 * 34, 0));
}

#[test]
fn exhaustive_8_bit_division() {
    let (ir, ins, outs) = shaped(8, Pat::Plain, Pat::Plain, &ARITH[1..]);
    let l = lowered(&ir);
    let (compared, skipped) = compare(&ir, &l, &ins, &outs, &all_cases(&[8, 8]), "8-bit division");
    assert_eq!(skipped, 4 * 8 * 256);
    assert_eq!(compared, 4 * 8 * (65536 - 256));
}

#[test]
fn zero_extended_dividend_divides_on_its_own_bits() {
    // Every dividend of 1 to 7 bits zero-extended to 8 against every 8-bit divisor, so the
    // divisors above the dividend (quotient 0, remainder the dividend) are all there.
    for k in 1..8u32 {
        let (ir, ins, outs) = shaped(8, Pat::Zext(k), Pat::Plain, &ARITH[1..]);
        let l = lowered(&ir);
        let what = format!("{k}-bit dividend");
        let (compared, skipped) = compare(&ir, &l, &ins, &outs, &all_cases(&[k, 8]), &what);
        assert_eq!(skipped, 4 * 8 * (1 << k), "{what}");
        assert_eq!(compared, 4 * 8 * ((256 << k) - (1 << k)), "{what}");
    }
    // The array has the bits of the dividend: a 32-bit remainder of an 8-bit dividend is about
    // the size of an 8-bit remainder plus the OR of the 24 top divisor bits and 8 multiplexers.
    let size = |pa| {
        let (ir, _, _) = shaped(32, pa, Pat::Plain, &[OpKind::ModU]);
        gates(&lowered_plain(&ir).bit)
    };
    let (narrow, nx) = size(Pat::Zext(8));
    let (full, fx) = size(Pat::Plain);
    let (ir, _, _) = shaped(8, Pat::Plain, Pat::Plain, &[OpKind::ModU]);
    let (eight, ex) = gates(&lowered_plain(&ir).bit);
    assert!(
        narrow + nx <= eight + ex + 24 + 3 * 8,
        "{narrow} + {nx} against {eight} + {ex}"
    );
    assert!(
        10 * (narrow + nx) < full + fx,
        "{narrow} + {nx} against {full} + {fx}"
    );
}

// ---- sizes and depth --------------------------------------------------------------------------

/// The AND and XOR counts and the depth of the product at the given shape.
fn product_size(width: u32, pa: Pat, pb: Pat) -> (usize, usize, u32) {
    let (ir, _, _) = shaped(width, pa, pb, &[OpKind::Mul]);
    let l = lower(
        &ir,
        sky130(),
        match_lib(),
        &LowerOpts {
            datapath: sc_synth::DatapathKnobs {
                default_adder: "brent_kung".to_owned(),
                ..sc_synth::DatapathKnobs::default()
            },
            ..LowerOpts::default()
        },
    )
    .unwrap();
    let (a, x) = gates(&l.bit);
    (a, x, depths(&l.bit, top(&l.bit))["mul"])
}

#[test]
#[ignore = "measurement: prints the sizes of the multipliers"]
fn measure_multipliers() {
    for (name, w, pa, pb) in [
        ("8x8 plain", 8, Pat::Plain, Pat::Plain),
        ("16x16 plain", 16, Pat::Plain, Pat::Plain),
        ("32x32 plain", 32, Pat::Plain, Pat::Plain),
        ("8x8 signed", 16, Pat::Sext(8), Pat::Sext(8)),
        ("16x16 signed", 32, Pat::Sext(16), Pat::Sext(16)),
        ("32x32 signed", 64, Pat::Sext(32), Pat::Sext(32)),
        ("17x17 signed", 34, Pat::Sext(17), Pat::Sext(17)),
    ] {
        let (a, x, d) = product_size(w, pa, pb);
        println!("{name}: AND {a}, XOR {x}, depth {d}");
    }
}

#[test]
fn multiplier_sizes() {
    // The sizes in the design page. A Dadda tree has about one full adder per partial product
    // beyond two rows, so the gate count is about 5 per product bit; the depth is the product
    // of one AND, the stages of the tree (3 levels each) and the final adder.
    let want = [
        (8u32, Pat::Plain, Pat::Plain, MUL8),
        (16, Pat::Plain, Pat::Plain, MUL16),
        (32, Pat::Plain, Pat::Plain, MUL32),
        (34, Pat::Sext(17), Pat::Sext(17), MUL17),
    ];
    for (w, pa, pb, (and, xor, depth)) in want {
        assert_eq!(product_size(w, pa, pb), (and, xor, depth), "{pa:?} at {w}");
    }
}

const MUL8: (usize, usize, u32) = (109, 49, 13);
const MUL16: (usize, usize, u32) = (487, 225, 23);
const MUL32: (usize, usize, u32) = (2017, 961, 33);
const MUL17: (usize, usize, u32) = (1150, 527, 33);

// ---- wide: SAT sweeping against a ripple-rows reference ---------------------------------------

/// The Baugh-Wooley rows of an `n` x `m` signed product written as one row for each bit of `b`
/// and summed by ripple adders, row by row. `skew` changes the constant, to make a wrong
/// reference. The result has `n + m` bits.
fn ripple_rows(r: &mut Ref, a: &[Lit], b: &[Lit], skew: bool) -> Vec<Lit> {
    let (n, m) = (a.len(), b.len());
    let p = n + m;
    let mut acc = vec![Lit::FALSE; p];
    for (j, y) in b.iter().enumerate() {
        let mut row = vec![Lit::FALSE; p];
        for (i, x) in a.iter().enumerate() {
            let pp = r.and(*x, *y);
            let negative = (i == n - 1) != (j == m - 1);
            row[i + j] = if negative { pp.not() } else { pp };
        }
        acc = r.ripple(&acc, &row, Lit::FALSE);
    }
    // The three constant bits can share a column when n = m (2^(n-1) twice): add them one at
    // a time so that the carries are right.
    let mut ones = vec![m - 1, n - 1, n + m - 1];
    if skew {
        ones.pop();
    }
    let mut acc2 = acc;
    for c in ones {
        let mut row = vec![Lit::FALSE; p];
        row[c] = Lit::TRUE;
        acc2 = r.ripple(&acc2, &row, Lit::FALSE);
    }
    acc2
}

/// The module of the reference: inputs `a` and `b` of `n` and `m` bits, the product `y`.
fn product_reference(n: u32, m: u32, skew: bool) -> (BitIr, BModuleId) {
    let mut r = Ref {
        ir: BitIr::new(),
        m: BModuleId::new(0),
    };
    r.m = r.ir.add_module("top");
    let a: Vec<Lit> = (0..n)
        .map(|k| r.ir.add_input(r.m, "a", k).unwrap())
        .collect();
    let b: Vec<Lit> = (0..m)
        .map(|k| r.ir.add_input(r.m, "b", k).unwrap())
        .collect();
    let y = ripple_rows(&mut r, &a, &b, skew);
    r.output("mul", &y);
    (r.ir, r.m)
}

/// Sweeps `l` against `reference`. Returns the report outputs.
fn sweep_report(
    l: &Lowered,
    reference: &(BitIr, BModuleId),
    budget: u64,
) -> Vec<(sc_check::CutPoint, sc_check::OutStatus)> {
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
        budget: Budget::conflicts(budget),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = BatSolver::new();
    check_comb(
        (&l.bit, m),
        (&reference.0, reference.1),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap()
    .outputs
}

fn assert_all_equal(report: &[(sc_check::CutPoint, sc_check::OutStatus)], count: usize) {
    for (point, status) in report {
        assert_eq!(status, &sc_check::OutStatus::Equal, "{point:?}");
    }
    assert_eq!(report.len(), count);
}

/// The bits of `a * b` by shift and add: one ripple add of `a << j` for each set bit of `b`,
/// at `width` bits, from the operands already extended to the result width.
fn shift_add(r: &mut Ref, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
    let w = a.len();
    let mut acc = vec![Lit::FALSE; w];
    for (j, y) in b.iter().enumerate() {
        let row: Vec<Lit> = (0..w)
            .map(|i| {
                if i >= j {
                    r.and(a[i - j], *y)
                } else {
                    Lit::FALSE
                }
            })
            .collect();
        acc = r.ripple(&acc, &row, Lit::FALSE);
    }
    acc
}

fn shift_add_reference(width: u32, na: u32, nb: u32, signed: bool) -> (BitIr, BModuleId) {
    let mut r = Ref {
        ir: BitIr::new(),
        m: BModuleId::new(0),
    };
    r.m = r.ir.add_module("top");
    let a: Vec<Lit> = (0..na)
        .map(|k| r.ir.add_input(r.m, "a", k).unwrap())
        .collect();
    let b: Vec<Lit> = (0..nb)
        .map(|k| r.ir.add_input(r.m, "b", k).unwrap())
        .collect();
    let extend = |v: &[Lit]| -> Vec<Lit> {
        let fill = if signed { v[v.len() - 1] } else { Lit::FALSE };
        (0..width as usize)
            .map(|i| v.get(i).copied().unwrap_or(fill))
            .collect()
    };
    let (ea, eb) = (extend(&a), extend(&b));
    let y = shift_add(&mut r, &ea, &eb);
    r.output("mul", &y);
    (r.ir, r.m)
}

#[test]
fn eight_bit_products_match_shift_add() {
    for (width, pa, pb, signed) in [
        (8u32, Pat::Plain, Pat::Plain, false),
        (16, Pat::Zext(8), Pat::Zext(8), false),
        (16, Pat::Sext(8), Pat::Sext(8), true),
        (12, Pat::Sext(8), Pat::Sext(8), true),
    ] {
        let (ir, ins, _) = shaped(width, pa, pb, &[OpKind::Mul]);
        let l = lowered(&ir);
        let na = ir.value_width(ins[0]);
        let nb = ir.value_width(ins[1]);
        let reference = shift_add_reference(width, na, nb, signed);
        let report = sweep_report(&l, &reference, 2_000_000);
        assert_all_equal(&report, width as usize);
    }
}

/// Proves the lowered `n` x `m` signed product equal to the ripple-rows reference.
fn prove_signed(n: u32, m: u32, budget: u64) {
    let (ir, _, _) = shaped(n + m, Pat::Sext(n), Pat::Sext(m), &[OpKind::Mul]);
    let l = lowered(&ir);
    let report = sweep_report(&l, &product_reference(n, m, false), budget);
    assert_all_equal(&report, (n + m) as usize);
}

#[test]
fn signed_products_match_ripple_rows() {
    for (n, m) in [(3, 3), (4, 6), (6, 6), (7, 7), (8, 8)] {
        prove_signed(n, m, 5_000_000);
    }
}

#[test]
fn signed_17x17_matches_native_products() {
    // SAT sweeping does not get through a 17 x 17 product against ripple rows: the time grows
    // by about 8 for each bit (5 s at 8 x 8). So 17 x 17 is checked by simulation of the
    // corner values in every pair and 65536 random pairs, against native integers.
    let (ir, ins, outs) = shaped(34, Pat::Sext(17), Pat::Sext(17), &[OpKind::Mul]);
    let l = lowered(&ir);
    let specials = [0u64, 1, 2, 0x8000, 0xFFFF, 0x10000, 0x10001, 0x1FFFF];
    let mut cases: Vec<Vec<u64>> = Vec::new();
    for x in specials {
        for y in specials {
            cases.push(vec![x, y]);
        }
    }
    cases.extend(random_cases(&[17, 17], 65536, 1717));
    let vals = sim(&l, &ins, &cases);
    let sext = |v: u64| ((v << 47) as i64) >> 47;
    for (p, c) in cases.iter().enumerate() {
        let want = (sext(c[0]) * sext(c[1])) as u64 & mask(34);
        assert_eq!(
            read(&l, &vals, outs[0].1, p),
            want,
            "{:#x} * {:#x}",
            c[0],
            c[1]
        );
    }
}

#[test]
fn wrong_baugh_wooley_constant_is_found() {
    // The reference without the top constant bit differs from the lowering: the sweep says so,
    // so the test above can fail.
    let (ir, _, _) = shaped(10, Pat::Sext(5), Pat::Sext(5), &[OpKind::Mul]);
    let l = lowered_plain(&ir);
    let report = sweep_report(&l, &product_reference(5, 5, true), 100_000);
    assert!(
        report
            .iter()
            .any(|(_, s)| matches!(s, sc_check::OutStatus::Differs(_))),
        "{report:?}"
    );
    let report = sweep_report(&l, &product_reference(5, 5, false), 100_000);
    assert_all_equal(&report, 10);
}

#[test]
fn wide_multi_operand_add_matches_ripple_chain() {
    let (ir, _, _) = adder_tree(5, 16);
    let l = lowered(&ir);
    let mut r = Ref {
        ir: BitIr::new(),
        m: BModuleId::new(0),
    };
    r.m = r.ir.add_module("top");
    let rows: Vec<Vec<Lit>> = (0..5)
        .map(|i| {
            (0..16)
                .map(|k| r.ir.add_input(r.m, &format!("i{i}"), k).unwrap())
                .collect()
        })
        .collect();
    let mut acc = rows[0].clone();
    for row in &rows[1..] {
        acc = r.ripple(&acc, row, Lit::FALSE);
    }
    r.output("s", &acc);
    let report = sweep_report(&l, &(r.ir, r.m), 2_000_000);
    assert_all_equal(&report, 16);
}

// ---- the page "Multiplier architecture", written as a reference on signatures -------------

/// A bit of the page reference: a constant or the 64-pattern word of a signal.
#[derive(Clone, Copy)]
enum PBit {
    K(bool),
    S(u64),
}

impl PBit {
    fn word(self) -> u64 {
        match self {
            PBit::K(k) => {
                if k {
                    u64::MAX
                } else {
                    0
                }
            }
            PBit::S(w) => w,
        }
    }
}

/// The page on signatures: every counter sum, inner point `t` and carry, and every carry of
/// the final adder, in `points`. `newest_first` is the mutation control: counters that take
/// the youngest bits of a column.
struct PageRef {
    newest_first: bool,
    points: Vec<u64>,
}

impl PageRef {
    fn pp(a: PBit, b: PBit) -> PBit {
        match (a, b) {
            (PBit::K(false), _) | (_, PBit::K(false)) => PBit::K(false),
            (PBit::K(true), x) | (x, PBit::K(true)) => x,
            (PBit::S(x), PBit::S(y)) if x == !y => PBit::K(false),
            (PBit::S(x), PBit::S(y)) => PBit::S(x & y),
        }
    }

    /// The unsigned and Baugh-Wooley forms of the page.
    fn product(&mut self, a: &[PBit], b: &[PBit], sext: Option<(usize, usize)>) {
        let w = a.len();
        let m = sext.map_or(w, |(n, k)| w.min(n + k));
        let mut cols: Vec<Vec<PBit>> = vec![Vec::new(); m];
        let mut konst = 0u128;
        let mut place = |cols: &mut Vec<Vec<PBit>>, c: usize, p: PBit| match p {
            PBit::K(false) => {}
            PBit::K(true) => konst += 1 << c,
            PBit::S(_) => cols[c].push(p),
        };
        match sext {
            None => {
                for i in 0..w {
                    for j in 0..w - i {
                        place(&mut cols, i + j, Self::pp(a[i], b[j]));
                    }
                }
            }
            Some((n, k)) => {
                for i in 0..n {
                    for j in 0..k {
                        if i + j < m {
                            let p = Self::pp(a[i], b[j]);
                            let p = match (p, (i == n - 1) != (j == k - 1)) {
                                (PBit::K(x), true) => PBit::K(!x),
                                (PBit::S(x), true) => PBit::S(!x),
                                (p, false) => p,
                            };
                            place(&mut cols, i + j, p);
                        }
                    }
                }
            }
        }
        if let Some((n, k)) = sext {
            for c in [k - 1, n - 1, n + k - 1] {
                if c < m {
                    konst += 1 << c;
                }
            }
        }
        for (c, col) in cols.iter_mut().enumerate() {
            if konst >> c & 1 == 1 {
                col.push(PBit::K(true));
            }
        }
        loop {
            let h = cols.iter().map(Vec::len).max().unwrap_or(0);
            if h <= 2 {
                break;
            }
            let mut d = 2;
            while d * 3 / 2 < h {
                d = d * 3 / 2;
            }
            cols = self.stage(cols, d);
        }
        // The carries into bits 1 to `m - 1`; no sum reads the carry out of the top bit.
        let mut g = 0u64;
        for c in &cols[..m - 1] {
            let x = c.first().map_or(0, |b| b.word());
            let y = c.get(1).map_or(0, |b| b.word());
            g = x & y | (x ^ y) & g;
            self.points.push(g);
        }
    }

    fn stage(&mut self, cols: Vec<Vec<PBit>>, d: usize) -> Vec<Vec<PBit>> {
        let mut next = Vec::new();
        let mut carries = Vec::new();
        for mut col in cols {
            if self.newest_first {
                col.reverse();
            }
            let incoming: Vec<PBit> = std::mem::take(&mut carries);
            let h = col.len();
            let (mut n, mut at, mut sums) = (h + incoming.len(), 0, Vec::new());
            while n > d && h - at >= 2 {
                let (x, y) = (col[at].word(), col[at + 1].word());
                let t = x ^ y;
                let (s, c) = if n == d + 1 || h - at < 3 {
                    at += 2;
                    n -= 1;
                    (t, x & y)
                } else {
                    let z = col[at + 2].word();
                    at += 3;
                    n -= 2;
                    self.points.push(t);
                    (t ^ z, x & y | z & t)
                };
                self.points.extend([s, c]);
                sums.push(PBit::S(s));
                carries.push(PBit::S(c));
            }
            let mut out = col[at..].to_vec();
            if self.newest_first {
                out.reverse();
            }
            out.extend(incoming);
            out.extend(sums);
            next.push(out);
        }
        next
    }
}

/// The points of the page that the lowered `w`-bit `mul` has as a node or its complement
/// (constant functions left out): (found, total).
fn page_points(w: u32, pa: Pat, pb: Pat, newest_first: bool) -> (usize, usize) {
    let shape = |p: &Pat| match p {
        Pat::Plain => (w, None),
        Pat::Sext(n) => (*n, Some(true)),
        Pat::Zext(n) => (*n, Some(false)),
    };
    let ((na, ea), (nb, eb)) = (shape(&pa), shape(&pb));
    let sext = match (ea, eb) {
        (Some(true), Some(true)) => Some((na as usize, nb as usize)),
        _ => None,
    };
    let (ir, ins, _) = shaped(w, pa, pb, &[OpKind::Mul]);
    let l = lowered_plain(&ir);
    let cases = random_cases(&[na, nb], 64, 0x5eed_0f9a_9e00);
    let vals = sim(&l, &ins, &cases);
    let bits = |v: ValueId, n: u32, e: Option<bool>| -> Vec<PBit> {
        let lits = l.map.get(v).unwrap();
        (0..w as usize)
            .map(|i| match (i < n as usize, e) {
                (true, _) => PBit::S(vals.word(lits[i], 0).unwrap()),
                (false, Some(true)) => PBit::S(vals.word(lits[n as usize - 1], 0).unwrap()),
                _ => PBit::K(false),
            })
            .collect()
    };
    let (a, b) = (bits(ins[0], na, ea), bits(ins[1], nb, eb));
    let mut page = PageRef {
        newest_first,
        points: Vec::new(),
    };
    page.product(&a, &b, sext);
    let m = top(&l.bit);
    let mut have: Vec<u64> = l
        .bit
        .nodes_of(m)
        .into_iter()
        .filter_map(|n| vals.word(Lit::new(n, false), 0))
        .flat_map(|x| [x, !x])
        .collect();
    have.sort_unstable();
    let points: Vec<u64> = page
        .points
        .into_iter()
        .filter(|&p| p != 0 && p != u64::MAX)
        .collect();
    let found = points
        .iter()
        .filter(|p| have.binary_search(p).is_ok())
        .count();
    (found, points.len())
}

#[test]
fn mul_follows_the_multiplier_architecture_page() {
    // Synthesis builds every counter (sum, inner point, carry) and every adder carry that the
    // page places, at fixed widths and shapes; the gold model is tested against the same page
    // in `sc-equiv-model` (`tests/it/blast_mul.rs`).
    for (w, pa, pb) in [
        (6, Pat::Plain, Pat::Plain),
        (8, Pat::Plain, Pat::Plain),
        (12, Pat::Sext(6), Pat::Sext(6)),
        (16, Pat::Sext(8), Pat::Sext(5)),
        (8, Pat::Zext(5), Pat::Plain),
    ] {
        let (found, total) = page_points(w, pa, pb, false);
        assert!(total > 2 * w as usize, "{w}: {total} points");
        assert_eq!(found, total, "{w}");
    }
    // The mutation control: counters that take the youngest bits first are not what
    // synthesis builds.
    let (found, total) = page_points(8, Pat::Plain, Pat::Plain, true);
    assert!(
        found < total,
        "the mutated order still matches ({found}/{total})"
    );
}
