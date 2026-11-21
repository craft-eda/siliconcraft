//! Addend trees: a sum of several operands, products, shifts, extensions and constants is one
//! counter tree and one final adder. The lowering is held to integer arithmetic modulo `2^w`
//! (exhaustive at small widths, random and corner values at 16), with and without marks, to
//! the number of adders and to the record of each tree.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::expect_used,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::type_complexity,
    reason = "tests; a, b, c are operands, and widths are small"
)]

use std::sync::{Arc, OnceLock};

use sc_api::diag::{Diagnostic, Severity};
use sc_bit::{BModuleId, BitIr, Lit};
use sc_check::{Patterns, Values, comb_cut, simulate};
use sc_core::id::DpRegionId;
use sc_db::{Addend, Db, DpRegionTable, Ext, LibSet, LoadedLib, Role};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::lower::check::self_check;
use sc_synth::{DontUse, LowerOpts, Lowered, MatchLib, lower};
use sc_word::{Bits, OpId, OpKind, OpSpec, ValueId, VerifyOptions, WModuleId, WordIr, verify};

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

fn shl_const(ir: &mut WordIr, m: WModuleId, a: ValueId, w: u32, k: u64) -> ValueId {
    let amount = konst(ir, m, w, k);
    nary(ir, m, OpKind::Shl, &[a, amount])
}

fn ext(ir: &mut WordIr, m: WModuleId, kind: OpKind, a: ValueId, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Ext { kind, a, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn mask(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1 << w) - 1 }
}

fn sext_of(x: u64, from: u32, to: u32) -> u64 {
    let x = x & mask(from);
    if x >> (from - 1) & 1 == 1 {
        (x | !mask(from)) & mask(to)
    } else {
        x
    }
}

type Build<'a> = &'a dyn Fn(&mut WordIr, WModuleId, &[ValueId]) -> ValueId;

/// A module `top` with the inputs of `widths` (`i0`, `i1`, ...) and one output `y` that `f`
/// builds from them.
fn build_ir(widths: &[u32], f: Build<'_>) -> (WordIr, Vec<ValueId>, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = widths
        .iter()
        .enumerate()
        .map(|(i, w)| input(&mut ir, m, &format!("i{i}"), *w))
        .collect();
    let y = f(&mut ir, m, &ins);
    output(&mut ir, m, "y", y);
    (ir, ins, y)
}

fn lower_with(ir: &WordIr, marks: bool) -> Lowered {
    let table = regions(4);
    let report = verify(ir, &table, &VerifyOptions::structural(1000));
    assert!(errors(&report.diags).is_empty(), "{:#?}", report.diags);
    let opts = LowerOpts {
        arith_regions: marks.then_some(4),
        ..LowerOpts::default()
    };
    let l = lower(ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let report = sc_bit::verify(&l.bit, &regions(4 + l.regions.len() as u32));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l
}

fn errors(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
    diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect()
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

/// Every pattern of the inputs (all when their bits sum to at most 12, else 4000 random ones
/// and the corners), the lowering against `expect`, with and without marks.
fn check(widths: &[u32], f: Build<'_>, expect: &dyn Fn(&[u64]) -> u64) -> Lowered {
    let (ir, ins, y) = build_ir(widths, f);
    let total: u32 = widths.iter().sum();
    let mut cases: Vec<Vec<u64>> = Vec::new();
    if total <= 12 {
        for p in 0..1u64 << total {
            let mut sh = 0;
            let mut v = Vec::new();
            for w in widths {
                v.push(p >> sh & mask(*w));
                sh += w;
            }
            cases.push(v);
        }
    } else {
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..4000 {
            let mut v = Vec::new();
            for w in widths {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                v.push(s & mask(*w));
            }
            cases.push(v);
        }
        for pick in [0u64, 1, u64::MAX, 1 << 62] {
            cases.push(widths.iter().map(|w| pick & mask(*w)).collect());
        }
    }
    let mut keep = None;
    for marks in [false, true] {
        let l = lower_with(&ir, marks);
        let vals = sim(&l, &ins, &cases);
        for (p, c) in cases.iter().enumerate() {
            assert_eq!(
                read(&l, &vals, y, p),
                expect(c),
                "marks {marks}, inputs {c:?}"
            );
        }
        if marks {
            keep = Some(l);
        }
    }
    keep.unwrap()
}

/// The number of adder regions of the lowering and the regions that carry addends.
fn adders(l: &Lowered) -> (usize, Vec<usize>) {
    let adds = l
        .regions
        .iter()
        .filter(|(_, r)| r.kind == sc_db::ArithKind::Add)
        .count();
    let trees = (0..l.regions.len())
        .filter(|k| !l.region_addends[*k].is_empty())
        .collect();
    (adds, trees)
}

#[test]
fn three_operands_are_one_tree_and_one_adder() {
    for w in [4u32, 16] {
        let l = check(
            &[w, w, w],
            &|ir, m, i| {
                let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
                nary(ir, m, OpKind::Add, &[t, i[2]])
            },
            &|v| v.iter().sum::<u64>() & mask(w),
        );
        let (adds, trees) = adders(&l);
        assert_eq!((adds, trees.len()), (1, 1), "width {w}: {:?}", l.regions);
        let a = &l.region_addends[trees[0]];
        assert_eq!(a.len(), 3);
        assert!(a.iter().all(|x| !x.neg && !x.product && x.ext == Ext::None));
        assert!(a.iter().all(|x| x.width_a == w && x.shift == 0));
    }
}

#[test]
fn subtracted_operands() {
    let w = 4;
    let l = check(
        &[w, w, w],
        &|ir, m, i| {
            let t = nary(ir, m, OpKind::Sub, &[i[0], i[1]]);
            nary(ir, m, OpKind::Sub, &[t, i[2]])
        },
        &|v| v[0].wrapping_sub(v[1]).wrapping_sub(v[2]) & mask(w),
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 1));
    let signs: Vec<bool> = l.region_addends[trees[0]].iter().map(|a| a.neg).collect();
    assert_eq!(signs, [false, true, true]);
    check(
        &[w, w, w],
        &|ir, m, i| {
            let n = nary(ir, m, OpKind::Neg, &[i[0]]);
            let s = nary(ir, m, OpKind::Add, &[n, i[1], i[2]]);
            nary(ir, m, OpKind::Neg, &[s])
        },
        &|v| 0u64.wrapping_sub(v[1].wrapping_add(v[2]).wrapping_sub(v[0])) & mask(w),
    );
}

#[test]
fn products_in_a_sum() {
    let w = 4;
    // a + b - c * d
    let l = check(
        &[w, w, w, w],
        &|ir, m, i| {
            let s = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            let p = nary(ir, m, OpKind::Mul, &[i[2], i[3]]);
            nary(ir, m, OpKind::Sub, &[s, p])
        },
        &|v| v[0].wrapping_add(v[1]).wrapping_sub(v[2] * v[3]) & mask(w),
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 1), "{:?}", l.regions);
    let a = &l.region_addends[trees[0]];
    assert_eq!(a.len(), 3);
    assert!(a[2].product && a[2].neg && !a[2].signed_a);
    // c - a * b
    let l = check(
        &[w, w, w],
        &|ir, m, i| {
            let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
            nary(ir, m, OpKind::Sub, &[i[2], p])
        },
        &|v| v[2].wrapping_sub(v[0] * v[1]) & mask(w),
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 1), "{:?}", l.regions);
    let a = &l.region_addends[trees[0]];
    assert_eq!(a.len(), 2);
    assert!(!a[0].product && !a[0].neg && a[1].product && a[1].neg);
    // a * b + c * d + e at width 16: one adder, two products.
    let l = check(
        &[16, 16, 16, 16, 16],
        &|ir, m, i| {
            let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
            let q = nary(ir, m, OpKind::Mul, &[i[2], i[3]]);
            nary(ir, m, OpKind::Add, &[p, q, i[4]])
        },
        &|v| (v[0] * v[1] + v[2] * v[3] + v[4]) & mask(16),
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 1), "{:?}", l.regions);
    assert_eq!(
        l.region_addends[trees[0]]
            .iter()
            .filter(|a| a.product)
            .count(),
        2
    );
}

#[test]
fn signed_products_use_the_baugh_wooley_rows_and_the_record_says_so() {
    // sext(a, 8) * sext(b, 8) +- c at width 8; the factors are 4 bits.
    for sub in [false, true] {
        let l = check(
            &[4, 4, 8],
            &move |ir, m, i| {
                let a = ext(ir, m, OpKind::Sext, i[0], 8);
                let b = ext(ir, m, OpKind::Sext, i[1], 8);
                let p = nary(ir, m, OpKind::Mul, &[a, b]);
                let kind = if sub { OpKind::Sub } else { OpKind::Add };
                nary(ir, m, kind, &[p, i[2]])
            },
            &move |v| {
                let p = sext_of(v[0], 4, 8).wrapping_mul(sext_of(v[1], 4, 8));
                let s = if sub {
                    p.wrapping_sub(v[2])
                } else {
                    p.wrapping_add(v[2])
                };
                s & mask(8)
            },
        );
        let (adds, trees) = adders(&l);
        assert_eq!((adds, trees.len()), (1, 1), "{:?}", l.regions);
        let a = &l.region_addends[trees[0]];
        assert!(a[0].product && a[0].signed_a && a[0].signed_b);
        assert_eq!((a[0].width_a, a[0].width_b), (4, 4));
        assert_eq!(a[1].neg, sub);
    }
}

#[test]
fn shifts_and_extensions_are_columns_not_logic() {
    // zext(a4) + sext(b4) + c8 - (d8 << 2), at width 8.
    let l = check(
        &[4, 4, 8, 8],
        &|ir, m, i| {
            let a = ext(ir, m, OpKind::Zext, i[0], 8);
            let b = ext(ir, m, OpKind::Sext, i[1], 8);
            let d = shl_const(ir, m, i[3], 8, 2);
            let s = nary(ir, m, OpKind::Add, &[a, b, i[2]]);
            nary(ir, m, OpKind::Sub, &[s, d])
        },
        &|v| {
            v[0].wrapping_add(sext_of(v[1], 4, 8))
                .wrapping_add(v[2])
                .wrapping_sub(v[3] << 2)
                & mask(8)
        },
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 1), "{:?}", l.regions);
    let a = &l.region_addends[trees[0]];
    assert_eq!(a.len(), 4);
    assert_eq!((a[0].ext, a[0].width_a), (Ext::Zero, 4));
    assert_eq!((a[1].ext, a[1].width_a), (Ext::Sign, 4));
    assert_eq!((a[3].shift, a[3].neg), (2, true));
    // A negated sign extension, and a shift of the whole sum: (c - sext(b) + sext(a) + c) << 1.
    check(
        &[4, 4, 8],
        &|ir, m, i| {
            let a = ext(ir, m, OpKind::Sext, i[0], 8);
            let b = ext(ir, m, OpKind::Sext, i[1], 8);
            let s = nary(ir, m, OpKind::Sub, &[i[2], b]);
            let s = nary(ir, m, OpKind::Add, &[s, a, i[2]]);
            shl_const(ir, m, s, 8, 1)
        },
        &|v| {
            v[2].wrapping_sub(sext_of(v[1], 4, 8))
                .wrapping_add(sext_of(v[0], 4, 8))
                .wrapping_add(v[2])
                .wrapping_shl(1)
                & mask(8)
        },
    );
}

#[test]
fn constants_fold_into_one_row() {
    let w = 4;
    let l = check(
        &[w, w],
        &|ir, m, i| {
            let five = konst(ir, m, w, 5);
            let three = konst(ir, m, w, 3);
            let s = nary(ir, m, OpKind::Add, &[i[0], five, i[1]]);
            nary(ir, m, OpKind::Sub, &[s, three])
        },
        &|v| (v[0] + 5 + v[1]).wrapping_sub(3) & mask(w),
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 1));
    // The constants are operands whose boundary signals are constants.
    let a = &l.region_addends[trees[0]];
    assert_eq!(a.len(), 4);
    let roles = l
        .bit
        .arith_ports(top(&l.bit), DpRegionId::new(4 + trees[0] as u32))
        .to_vec();
    let fused: Vec<&(Role, Lit)> = roles.iter().filter(|r| r.0.is_fuse()).collect();
    assert_eq!(fused.len(), 16);
    assert!(fused.iter().any(|(_, l)| *l == Lit::TRUE));
    assert!(fused.iter().any(|(_, l)| *l == Lit::FALSE));
}

#[test]
fn a_value_with_two_readers_ends_the_tree_and_is_lowered_once() {
    let w = 8;
    // t = a + b is read by the sum and by the output: t is an operand of the tree, with an
    // adder of its own; the tree has one more.
    let (ir, ins, y) = build_ir(&[w, w, w, w], &|ir, m, i| {
        let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
        let s = nary(ir, m, OpKind::Add, &[t, i[2], i[3]]);
        output(ir, m, "t", t);
        s
    });
    let l = lower_with(&ir, true);
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (2, 1), "{:?}", l.regions);
    assert_eq!(l.region_addends[trees[0]].len(), 3);
    let cases: Vec<Vec<u64>> = (0..200u64)
        .map(|p| vec![p, p * 7 + 3, p * 13 + 5, 255 - p])
        .collect();
    let vals = sim(&l, &ins, &cases);
    for (p, c) in cases.iter().enumerate() {
        assert_eq!(read(&l, &vals, y, p), c.iter().sum::<u64>() & 255);
    }
}

#[test]
fn a_narrow_inner_value_stays_an_operand() {
    // zext(a4 + b4, 8) + c8 + d8: the 4-bit sum drops its carry, so it cannot join the tree.
    let l = check(
        &[4, 4, 8, 8],
        &|ir, m, i| {
            let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            let z = ext(ir, m, OpKind::Zext, t, 8);
            nary(ir, m, OpKind::Add, &[z, i[2], i[3]])
        },
        &|v| ((v[0] + v[1]) & 15).wrapping_add(v[2]).wrapping_add(v[3]) & 255,
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (2, 1), "{:?}", l.regions);
    assert_eq!(l.region_addends[trees[0]][0].ext, Ext::Zero);
    // A wide inner value cut by a slice is an operand too.
    check(
        &[8, 8, 4, 4],
        &|ir, m, i| {
            let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            let s = ir
                .add_op(
                    m,
                    OpSpec::Slice {
                        a: t,
                        low: 0,
                        width: 4,
                    },
                    None,
                    None,
                )
                .unwrap();
            let s = value(ir, s);
            nary(ir, m, OpKind::Add, &[s, i[2], i[3]])
        },
        &|v| ((v[0] + v[1]) & 15).wrapping_add(v[2]).wrapping_add(v[3]) & 15,
    );
}

#[test]
fn two_operands_stay_one_plain_adder() {
    let l = check(
        &[8, 8],
        &|ir, m, i| nary(ir, m, OpKind::Sub, &[i[0], i[1]]),
        &|v| v[0].wrapping_sub(v[1]) & 255,
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 0));
}

#[test]
fn the_roles_of_a_tree_name_the_operand_bits() {
    let w = 4;
    let (ir, ins, _) = build_ir(&[w, w, w], &|ir, m, i| {
        let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[p, i[2]])
    });
    let l = lower_with(&ir, true);
    let (_, trees) = adders(&l);
    let roles = l
        .bit
        .arith_ports(top(&l.bit), DpRegionId::new(4 + trees[0] as u32))
        .to_vec();
    let bits = |v: ValueId| l.map.get(v).unwrap().to_vec();
    for k in 0..w {
        let find = |role: Role| roles.iter().find(|r| r.0 == role).map(|r| r.1);
        assert_eq!(find(Role::FuseA(0, k)), Some(bits(ins[0])[k as usize]));
        assert_eq!(find(Role::FuseB(0, k)), Some(bits(ins[1])[k as usize]));
        assert_eq!(find(Role::FuseA(1, k)), Some(bits(ins[2])[k as usize]));
        assert_eq!(find(Role::FuseB(1, k)), None);
        assert!(find(Role::Sum(k)).is_some());
    }
    let first = l.region_addends[trees[0]][0];
    assert_eq!(Addend::from_stored(first.flags(), 4, 4, 0), Some(first));
}

#[test]
fn a_product_by_a_constant_is_rows_of_the_same_tree() {
    for w in [4u32, 12] {
        // x * 7 + y, 5 * x - y (the constant first) and x * 6 - y * 3 + z: the canonical
        // signed digits of the constants are rows of one matrix and one final adder follows.
        let l = check(
            &[w, w],
            &move |ir, m, i| {
                let c = konst(ir, m, w, 7);
                let p = nary(ir, m, OpKind::Mul, &[i[0], c]);
                nary(ir, m, OpKind::Add, &[p, i[1]])
            },
            &move |v| (v[0] * 7 + v[1]) & mask(w),
        );
        let (adds, trees) = adders(&l);
        assert_eq!((adds, trees.len()), (1, 1), "{:?}", l.regions);
        let a = &l.region_addends[trees[0]];
        assert!(a[0].product && a[0].constant && !a[1].constant, "{a:?}");
        // The constant is in the boundary signals of the region: constant bits 1, 1, 1, 0...
        let roles = l
            .bit
            .arith_ports(top(&l.bit), DpRegionId::new(4 + trees[0] as u32))
            .to_vec();
        let c: Vec<Lit> = (0..3)
            .map(|k| roles.iter().find(|r| r.0 == Role::FuseB(0, k)).unwrap().1)
            .collect();
        assert!(c.iter().all(|l| *l == Lit::TRUE));
        check(
            &[w, w],
            &move |ir, m, i| {
                let c = konst(ir, m, w, 5);
                let p = nary(ir, m, OpKind::Mul, &[c, i[0]]);
                nary(ir, m, OpKind::Sub, &[p, i[1]])
            },
            &move |v| (v[0] * 5).wrapping_sub(v[1]) & mask(w),
        );
    }
    let l = check(
        &[8, 8, 8],
        &|ir, m, i| {
            let c6 = konst(ir, m, 8, 6);
            let c3 = konst(ir, m, 8, 3);
            let p = nary(ir, m, OpKind::Mul, &[i[0], c6]);
            let q = nary(ir, m, OpKind::Mul, &[i[1], c3]);
            let d = nary(ir, m, OpKind::Sub, &[p, q]);
            nary(ir, m, OpKind::Add, &[d, i[2]])
        },
        &|v| (v[0] * 6).wrapping_sub(v[1] * 3).wrapping_add(v[2]) & 255,
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 1), "{:?}", l.regions);
    let a = &l.region_addends[trees[0]];
    assert_eq!(a.iter().filter(|x| x.constant).count(), 2);
    assert!(a[1].neg);
}

#[test]
fn two_plain_addends_have_no_record() {
    let l = check(
        &[8, 8],
        &|ir, m, i| nary(ir, m, OpKind::Add, &[i[0], i[1]]),
        &|v| (v[0] + v[1]) & 255,
    );
    let (adds, trees) = adders(&l);
    assert_eq!((adds, trees.len()), (1, 0));
    assert!(l.region_addends.iter().all(Vec::is_empty));
}

#[test]
fn without_trees_the_sum_is_chained_adders_and_the_same_function() {
    // The golden side of `synth.check` lowers this way: a sum of three operands is two adders
    // and has no record, and the value is the same as the tree's.
    let (ir, ins, y) = build_ir(&[8, 8, 8], &|ir, m, i| {
        let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2]])
    });
    let plain = lower(
        &ir,
        sky130(),
        match_lib(),
        &LowerOpts {
            arith_regions: Some(4),
            trees: sc_synth::Trees::WithProducts,
            ..LowerOpts::default()
        },
    )
    .unwrap();
    let (adds, trees) = adders(&plain);
    assert_eq!((adds, trees.len()), (2, 0), "{:?}", plain.regions);
    let tree = lower_with(&ir, true);
    assert_eq!(adders(&tree), (1, vec![0]));
    let cases: Vec<Vec<u64>> = (0..300u64)
        .map(|p| vec![p & 255, (p * 7 + 3) & 255, (p * 13 + 5) & 255])
        .collect();
    let (a, b) = (sim(&plain, &ins, &cases), sim(&tree, &ins, &cases));
    for p in 0..cases.len() {
        assert_eq!(read(&plain, &a, y, p), read(&tree, &b, y, p));
    }
}

#[test]
fn with_products_only_the_trees_with_a_product_stay_trees() {
    let opts = |t| LowerOpts {
        arith_regions: Some(4),
        trees: t,
        ..LowerOpts::default()
    };
    // A sum of three plain addends: chained adders. A product in a sum: a tree.
    let (plain, ..) = build_ir(&[8, 8, 8], &|ir, m, i| {
        let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2]])
    });
    let l = lower(
        &plain,
        sky130(),
        match_lib(),
        &opts(sc_synth::Trees::WithProducts),
    )
    .unwrap();
    assert_eq!(adders(&l), (2, vec![]));
    let (prod, ..) = build_ir(&[8, 8, 8], &|ir, m, i| {
        let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[p, i[2]])
    });
    let l = lower(
        &prod,
        sky130(),
        match_lib(),
        &opts(sc_synth::Trees::WithProducts),
    )
    .unwrap();
    assert_eq!(adders(&l), (1, vec![0]));
    let l = lower(&prod, sky130(), match_lib(), &opts(sc_synth::Trees::All)).unwrap();
    assert_eq!(adders(&l), (1, vec![0]));
}

/// The golden side of `synth.check` lowers a sum of plain addends as chained adders and keeps the
/// trees with a product: its Bit IR is the one of `Trees::WithProducts`, not of `Trees::All`.
/// Mutation: `LowerOpts::for_golden` with `Trees::All` fails the first assertion; the flow options (`for_flow`) are the trees.
#[test]
fn the_golden_side_of_the_check_lowers_plain_sums_without_trees() {
    let (plain_sum, ..) = build_ir(&[8, 8, 8, 8], &|ir, m, i| {
        let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2], i[3]])
    });
    let nodes = |ir: &WordIr, t| {
        let opts = LowerOpts {
            trees: t,
            ..LowerOpts::default()
        };
        lower(ir, sky130(), match_lib(), &opts)
            .unwrap()
            .bit
            .node_count()
    };
    let design = Db::new().snapshot().design;
    let golden = |ir: &WordIr| {
        sc_synth::golden_bit(
            ir,
            &design,
            (sky130(), match_lib()),
            &LowerOpts::for_golden(sc_synth::DatapathKnobs::default(), false, match_lib()),
            false,
            None,
        )
        .unwrap()
        .bit
        .node_count()
    };
    let (chained, tree) = (
        nodes(&plain_sum, sc_synth::Trees::WithProducts),
        nodes(&plain_sum, sc_synth::Trees::All),
    );
    assert_ne!(chained, tree, "the two lowerings differ on a plain sum");
    assert_eq!(golden(&plain_sum), chained, "no tree for a plain sum");
    // A product in a sum is a tree on the golden side too.
    let (with_product, ..) = build_ir(&[8, 8, 8], &|ir, m, i| {
        let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[p, i[2]])
    });
    assert_eq!(
        golden(&with_product),
        nodes(&with_product, sc_synth::Trees::All)
    );
}
