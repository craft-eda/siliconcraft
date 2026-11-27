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
use sc_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::lower::check::self_check;
use sc_synth::lower::prove::TreeProof;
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

/// The golden side of `synth.check` lowers a sum of plain addends as the counter tree of the
/// netlist, after the proof of the tree: its Bit IR is the one of `Trees::All`, and the proof
/// is counted. Mutation: `LowerOpts::for_golden` with `Trees::WithProducts` and no proof fails
/// the first assertions.
#[test]
fn the_golden_side_of_the_check_lowers_proved_plain_sums_as_trees() {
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
        let g = sc_synth::golden_bit(
            ir,
            &design,
            (sky130(), match_lib()),
            &LowerOpts::for_golden(
                sc_synth::DatapathKnobs::default(),
                false,
                match_lib(),
                TreeProof::default(),
            ),
            sc_synth::GoldMode::Held,
            &Job::default(),
            None,
        )
        .unwrap();
        (g.bit.node_count(), g.trees, g.notes)
    };
    let (chained, tree) = (
        nodes(&plain_sum, sc_synth::Trees::WithProducts),
        nodes(&plain_sum, sc_synth::Trees::All),
    );
    assert_ne!(chained, tree, "the two lowerings differ on a plain sum");
    let (n, trees, notes) = golden(&plain_sum);
    assert_eq!(n, tree, "the proved plain sum is the tree");
    assert_eq!(
        trees,
        sc_synth::TreeCounts {
            proved: 1,
            out_of_scope: 0,
            chained: 0
        }
    );
    assert_eq!(notes.len(), 0, "{notes:?}");
    // A product in a sum is a tree on the golden side too, and the proof does not cover it.
    let (with_product, ..) = build_ir(&[8, 8, 8], &|ir, m, i| {
        let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[p, i[2]])
    });
    let (n, trees, notes) = golden(&with_product);
    assert_eq!(n, nodes(&with_product, sc_synth::Trees::All));
    assert_eq!((trees.proved, trees.out_of_scope, trees.chained), (0, 1, 0));
    assert_eq!(notes.len(), 0, "{notes:?}");
}

// ---- the proof of the trees of the golden side --------------------------------------------------

mod prove {
    use super::*;
    use sc_synth::lower::prove::{TreeLog, Verdict, prove_lowered, prove_tree};

    fn proofed() -> LowerOpts {
        LowerOpts {
            tree_proof: Some(TreeProof::default()),
            ..LowerOpts::default()
        }
    }

    fn logged(ir: &WordIr) -> Lowered {
        lower(ir, sky130(), match_lib(), &proofed()).unwrap()
    }

    fn verdicts(ir: &WordIr, l: &Lowered) -> Vec<Verdict> {
        l.tree_log
            .iter()
            .map(|t| prove_tree(ir, &l.bit, t, TreeProof::default(), &Job::default()))
            .collect()
    }

    fn all_proved(name: &str, ir: &WordIr) {
        let l = logged(ir);
        let v = verdicts(ir, &l);
        assert!(!v.is_empty(), "{name}: no tree is logged");
        assert!(v.iter().all(|v| *v == Verdict::Proved), "{name}: {v:?}");
    }

    fn abc(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2]])
    }

    /// `a - b + (c << 2) + k`: a subtraction, a shift and a constant.
    fn mixed(ir: &mut WordIr, m: WModuleId, i: &[ValueId], w: u32) -> ValueId {
        let t = nary(ir, m, OpKind::Sub, &[i[0], i[1]]);
        let s = shl_const(ir, m, i[2], w, 2);
        let t = nary(ir, m, OpKind::Add, &[t, s]);
        let k = konst(ir, m, w, 0x35 & mask(w));
        nary(ir, m, OpKind::Add, &[t, k])
    }

    /// `a + zext(b) + sext(c) - d`.
    fn exts(ir: &mut WordIr, m: WModuleId, i: &[ValueId], w: u32) -> ValueId {
        let z = ext(ir, m, OpKind::Zext, i[1], w);
        let s = ext(ir, m, OpKind::Sext, i[2], w);
        let t = nary(ir, m, OpKind::Add, &[i[0], z]);
        let t = nary(ir, m, OpKind::Add, &[t, s]);
        let n = nary(ir, m, OpKind::Neg, &[i[3]]);
        nary(ir, m, OpKind::Add, &[t, n])
    }

    #[test]
    fn plain_trees_are_proved_at_several_widths() {
        for w in [4u32, 8, 16, 32, 64] {
            let (ir, ..) = build_ir(&[w, w, w], &abc);
            all_proved(&format!("a+b+c at {w}"), &ir);
            let (ir, ..) = build_ir(&[w, w, w], &|ir, m, i| mixed(ir, m, i, w));
            all_proved(&format!("a-b+(c<<2)+k at {w}"), &ir);
        }
        for w in [16u32, 32] {
            let (ir, ..) = build_ir(&[w, 8, 6, w], &|ir, m, i| exts(ir, m, i, w));
            all_proved(&format!("a+zext+sext-d at {w}"), &ir);
        }
        // Five addends of 32 bits, and the widest width the proof reads.
        let (ir, ..) = build_ir(&[32; 5], &|ir, m, i| nary(ir, m, OpKind::Add, i));
        all_proved("five addends", &ir);
        let (ir, ..) = build_ir(&[127; 3], &abc);
        all_proved("127 bits", &ir);
    }

    /// The tree of `a - b + (c << 2) + k` at 16 bits and its log.
    fn one() -> (WordIr, Lowered) {
        let (ir, ..) = build_ir(&[16, 16, 16], &|ir, m, i| mixed(ir, m, i, 16));
        let l = logged(&ir);
        assert_eq!(l.tree_log.len(), 1);
        (ir, l)
    }

    fn judged(ir: &WordIr, l: &Lowered, t: &TreeLog) -> Verdict {
        prove_tree(ir, &l.bit, t, TreeProof::default(), &Job::default())
    }

    /// The tampered log is unproved, and the root, set to chained adders, gives the golden Bit IR
    /// of the chained form: `golden_chained` takes the unproved roots of `prove_lowered` into
    /// `chain_roots` as `golden_bit` does and lowers again.
    fn chained_after(ir: &WordIr, l: &Lowered, t: &TreeLog, want: &str) {
        let mut tampered = Lowered {
            bit: l.bit.clone(),
            diags: Vec::new(),
            map: l.map.clone(),
            regions: Vec::new(),
            region_addends: Vec::new(),
            tree_log: vec![t.clone()],
        };
        tampered.tree_log[0] = t.clone();
        let v = judged(ir, l, t);
        assert!(
            matches!(&v, Verdict::Unproved(m) if m.contains(want)),
            "{v:?}"
        );
        let done = prove_lowered(ir, &tampered, TreeProof::default(), &Job::default());
        assert_eq!((done.proved, done.unproved.len()), (0, 1));
        assert_eq!(done.unproved[0].1.code().as_str(), "SYN0132");
        let mut chain = std::collections::BTreeSet::new();
        let mut notes = Vec::new();
        sc_synth::lower::prove::chain_unproved(&mut chain, done.unproved, &mut notes).unwrap();
        let mut o = proofed();
        o.chain_roots = chain;
        let g = lower(ir, sky130(), match_lib(), &o).unwrap();
        assert!(g.tree_log.is_empty());
        assert_eq!(g.bit.node_count(), chained_nodes(ir));
    }

    /// A tree whose operand has the other sign in the log (as a lowering that took `neg` the
    /// wrong way would give): the rewrite does not give the spec, the tree is unproved and
    /// chained. Mutation: skipping the comparison of the rewrite with the spec fails this test.
    #[test]
    fn a_flipped_sign_is_unproved_and_chained() {
        let (ir, l) = one();
        let mut t = l.tree_log[0].clone();
        let lits = t.leaves.values_mut().next().unwrap();
        lits[0] = lits[0].not();
        chained_after(&ir, &l, &t, "not the sum of its operands");
    }

    /// An adder whose sum and carry are swapped: its truth table fails, unproved and chained.
    /// Mutation: skipping the truth tables fails this test.
    #[test]
    fn a_swapped_sum_and_carry_is_unproved_and_chained() {
        let (ir, l) = one();
        let n = l.tree_log[0].cells.len();
        for k in [0, n / 2, n - 1] {
            let mut t = l.tree_log[0].clone();
            let c = &mut t.cells[k];
            (c.sum, c.carry) = (c.carry, c.sum);
            chained_after(&ir, &l, &t, "truth table");
        }
    }

    /// A final adder that is not the sum of its rows is unproved and chained. Mutation: skipping
    /// the SAT call fails it.
    #[test]
    fn a_wrong_final_adder_is_unproved_and_chained() {
        let (ir, l) = one();
        let mut t = l.tree_log[0].clone();
        t.sum[5] = t.sum[5].not();
        chained_after(&ir, &l, &t, "final adder");
    }

    /// A budget that decides nothing: the tree is not proved.
    #[test]
    fn a_spent_budget_leaves_the_tree_unproved() {
        let (ir, l) = one();
        let none = TreeProof {
            conflicts: 0,
            escalation: 0,
        };
        let v = prove_tree(&ir, &l.bit, &l.tree_log[0], none, &Job::default());
        assert!(
            matches!(&v, Verdict::Unproved(m) if m.contains("not decided within")),
            "{v:?}"
        );
    }

    #[test]
    fn a_tree_of_128_bits_is_not_planned_and_a_tree_with_a_product_is_out_of_scope() {
        let (ir, ..) = build_ir(&[128; 3], &abc);
        assert!(logged(&ir).tree_log.is_empty());
        // The proof itself still refuses a log of that width.
        let (ir8, l8) = one();
        let mut t = l8.tree_log[0].clone();
        t.width = 128;
        let v = judged(&ir8, &l8, &t);
        assert!(
            matches!(&v, Verdict::Unproved(m) if m.contains("128 is not in 1 to 127")),
            "{v:?}"
        );
        let (ir, ..) = build_ir(&[8; 3], &|ir, m, i| {
            let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
            nary(ir, m, OpKind::Add, &[p, i[2]])
        });
        let l = logged(&ir);
        let v = verdicts(&ir, &l);
        assert!(
            matches!(&v[..], [Verdict::OutOfScope(m)] if m.contains("product")),
            "{v:?}"
        );
    }

    #[test]
    fn an_unproved_tree_is_syn0132_with_its_root_and_reason() {
        let (ir, l) = one();
        let ok = prove_lowered(&ir, &l, TreeProof::default(), &Job::default());
        assert_eq!((ok.proved, ok.out_of_scope, ok.unproved.len()), (1, 0, 0));
        let none = TreeProof {
            conflicts: 0,
            escalation: 0,
        };
        let open = prove_lowered(&ir, &l, none, &Job::default());
        assert_eq!(open.proved, 0);
        let [(root, note)] = &open.unproved[..] else {
            panic!("{:?}", open.unproved)
        };
        assert_eq!(*root, l.tree_log[0].root);
        assert_eq!(note.code().as_str(), "SYN0132");
        assert!(
            note.message.contains("of width 16 in module top")
                && note.message.contains("not decided"),
            "{}",
            note.message
        );
    }

    /// The log costs nothing when it is not asked for, and the Bit IR is the same with it.
    #[test]
    fn the_flow_lowering_logs_nothing() {
        let (ir, ..) = build_ir(&[16, 16, 16], &abc);
        let l = lower(&ir, sky130(), match_lib(), &LowerOpts::default()).unwrap();
        assert!(l.tree_log.is_empty());
        assert_eq!(logged(&ir).bit.node_count(), l.bit.node_count());
    }

    /// A root in `chain_roots` is the chained adders.
    #[test]
    fn a_chained_root_is_lowered_without_a_tree() {
        let (ir, ..) = build_ir(&[8, 8, 8], &abc);
        let root = logged(&ir).tree_log[0].root;
        let mut o = proofed();
        o.chain_roots.insert(root);
        let l = lower(&ir, sky130(), match_lib(), &o).unwrap();
        assert!(l.tree_log.is_empty());
        let chained = LowerOpts {
            trees: sc_synth::Trees::WithProducts,
            ..LowerOpts::default()
        };
        assert_eq!(
            l.bit.node_count(),
            lower(&ir, sky130(), match_lib(), &chained)
                .unwrap()
                .bit
                .node_count()
        );
    }

    /// A log whose adder is not the cell it names (its cone leaves the inputs) is unproved.
    #[test]
    fn a_cell_whose_cone_leaves_its_inputs_is_unproved() {
        let (ir, l) = one();
        let mut t = l.tree_log[0].clone();
        let n = t.cells.len();
        t.cells[0].a = t.cells[n - 1].sum;
        let v = judged(&ir, &l, &t);
        assert!(
            matches!(&v, Verdict::Unproved(m) if m.contains("leaves its inputs")),
            "{v:?}"
        );
    }

    /// A sum of three operands in one `add` that is a chained root is a fold of two-operand
    /// adders on the golden side: no counter tree is built that has no proof. Mutation: leaving
    /// `lower_add_n` to build the Dadda tree fails the last assertion.
    #[test]
    fn a_chained_n_ary_add_is_a_fold_of_adders() {
        let (ir, ..) = build_ir(&[16; 5], &|ir, m, i| nary(ir, m, OpKind::Add, i));
        let root = logged(&ir).tree_log[0].root;
        let mut o = proofed();
        o.chain_roots.insert(root);
        let golden = lower(&ir, sky130(), match_lib(), &o).unwrap();
        assert!(golden.tree_log.is_empty());
        let (nested, ..) = build_ir(&[16; 5], &|ir, m, i| {
            let mut acc = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            for x in &i[2..] {
                acc = nary(ir, m, OpKind::Add, &[acc, *x]);
            }
            acc
        });
        let chained = chained_nodes(&nested);
        let flow = lower(&ir, sky130(), match_lib(), &LowerOpts::default()).unwrap();
        assert_ne!(chained, flow.bit.node_count());
        assert_eq!(golden.bit.node_count(), chained);
    }

    /// An `add` of three operands whose shifted operand leaves nothing (the tree has two addends)
    /// is a fold too; it is lowered as the nested adds.
    #[test]
    fn a_short_n_ary_add_is_a_fold_of_adders() {
        let (ir, ..) = build_ir(&[32, 32, 32], &|ir, m, i| {
            let s = shl_const(ir, m, i[2], 32, 20);
            let z = shl_const(ir, m, s, 32, 20);
            nary(ir, m, OpKind::Add, &[i[0], i[1], z])
        });
        let golden = logged(&ir);
        assert!(golden.tree_log.is_empty());
        let (nested, ..) = build_ir(&[32, 32, 32], &|ir, m, i| {
            let s = shl_const(ir, m, i[2], 32, 20);
            let z = shl_const(ir, m, s, 32, 20);
            let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            nary(ir, m, OpKind::Add, &[t, z])
        });
        assert_eq!(golden.bit.node_count(), chained_nodes(&nested));
    }

    fn golden_of(ir: &WordIr, proof: TreeProof) -> sc_synth::GoldenBit {
        let design = Db::new().snapshot().design;
        sc_synth::golden_bit(
            ir,
            &design,
            (sky130(), match_lib()),
            &LowerOpts::for_golden(
                sc_synth::DatapathKnobs::default(),
                false,
                match_lib(),
                proof,
            ),
            sc_synth::GoldMode::Held,
            &Job::default(),
            None,
        )
        .unwrap_or_else(|d| panic!("{d:#?}"))
    }

    fn chained_nodes(ir: &WordIr) -> u32 {
        let o = LowerOpts {
            trees: sc_synth::Trees::WithProducts,
            ..LowerOpts::default()
        };
        lower(ir, sky130(), match_lib(), &o)
            .unwrap()
            .bit
            .node_count()
    }

    /// The golden side with a tree the budget does not decide: the note `SYN0132`, the root
    /// counted as chained, the Bit IR the chained adders, and the loop ends. Mutations: no
    /// `notes.push`, no `chain_roots.insert` and no `chained` count each fail an assertion.
    #[test]
    fn a_tree_the_budget_leaves_open_is_chained_on_the_golden_side() {
        let (ir, ..) = build_ir(&[16, 16, 16, 16], &|ir, m, i| nary(ir, m, OpKind::Add, i));
        let none = TreeProof {
            conflicts: 0,
            escalation: 0,
        };
        let g = golden_of(&ir, none);
        assert_eq!(g.notes.len(), 1, "{:?}", g.notes);
        assert_eq!(g.notes[0].code().as_str(), "SYN0132");
        assert!(g.notes[0].message.contains("of width 16 in module top"));
        assert_eq!(
            g.trees,
            sc_synth::TreeCounts {
                proved: 0,
                out_of_scope: 0,
                chained: 1
            }
        );
        let (nested, ..) = build_ir(&[16; 4], &|ir, m, i| {
            let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            let t = nary(ir, m, OpKind::Add, &[t, i[2]]);
            nary(ir, m, OpKind::Add, &[t, i[3]])
        });
        assert_eq!(g.bit.node_count(), chained_nodes(&nested));
        // With the default budgets the same sum is proved and stays a tree.
        let ok = golden_of(&ir, TreeProof::default());
        assert_eq!(ok.trees.proved, 1);
        assert_eq!(ok.notes.len(), 0);
    }

    /// A sum wider than 127 bits is never planned as a tree on the golden side: no second
    /// lowering, no note, and the Bit IR is the chained adders.
    #[test]
    fn a_sum_wider_than_127_bits_is_not_a_golden_tree() {
        let (ir, ..) = build_ir(&[128; 3], &abc);
        let g = golden_of(&ir, TreeProof::default());
        assert_eq!(g.notes.len(), 0, "{:?}", g.notes);
        assert_eq!(g.trees, sc_synth::TreeCounts::default());
        assert_eq!(g.bit.node_count(), chained_nodes(&ir));
    }

    /// A root that is chained already and comes back unproved is an internal fault of the check,
    /// `SYN0133`, not a loop. A new root is taken with its note. Mutation: the length test of
    /// `chain_unproved` removed fails the first assertion.
    #[test]
    fn a_chained_root_that_comes_back_is_syn0133() {
        use sc_synth::lower::prove::chain_unproved;
        let (ir, ..) = build_ir(&[8, 8, 8], &abc);
        let l = logged(&ir);
        let root = l.tree_log[0].root;
        let note = |m: &str| Diagnostic::new(sc_synth::codes::SYN0132, m.to_owned());
        let mut chain = std::collections::BTreeSet::new();
        let mut notes = Vec::new();
        chain_unproved(&mut chain, vec![(root, note("a"))], &mut notes).unwrap();
        assert_eq!((chain.len(), notes.len()), (1, 1));
        let e = chain_unproved(&mut chain, vec![(root, note("b"))], &mut notes).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN0133");
        assert!(e.message.contains("counter tree again"), "{}", e.message);
    }

    /// `golden_bit` never uses a tree without its proof: options with no `tree_proof` (and
    /// `Trees::All`) get the default budgets. Mutation: taking the lowering as it is, with no
    /// proof, leaves the counts at 0.
    #[test]
    fn the_golden_side_forces_the_proof() {
        let (ir, ..) = build_ir(&[8, 8, 8, 8], &|ir, m, i| nary(ir, m, OpKind::Add, i));
        let design = Db::new().snapshot().design;
        let g = sc_synth::golden_bit(
            &ir,
            &design,
            (sky130(), match_lib()),
            &LowerOpts::default(),
            sc_synth::GoldMode::Held,
            &Job::default(),
            None,
        )
        .unwrap();
        assert_eq!(
            g.trees,
            sc_synth::TreeCounts {
                proved: 1,
                out_of_scope: 0,
                chained: 0
            }
        );
    }
}

// ---- the counter tree by arrival ----------------------------------------------------------------

/// `datapath.tree_order = arrival`: the counter tree takes the three earliest bits of a column
/// (Oklobdzija, Villeger and Liu 1996). It is the same sum with the same record; only the order
/// of the counters differs.
mod by_arrival {
    use super::*;
    use sc_bit::NodeKind;
    use sc_synth::DatapathKnobs;
    use sc_synth::lower::prove::{Verdict, prove_tree};
    use std::collections::BTreeMap;

    fn order(arrival: bool) -> DatapathKnobs {
        DatapathKnobs {
            tree_order: if arrival { "arrival" } else { "dadda" }.to_owned(),
            ..DatapathKnobs::default()
        }
    }

    fn lowered_by(ir: &WordIr, arrival: bool, marks: bool, proof: bool) -> Lowered {
        let opts = LowerOpts {
            datapath: order(arrival),
            arith_regions: marks.then_some(4),
            tree_proof: proof.then(TreeProof::default),
            ..LowerOpts::default()
        };
        let l = lower(ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
        let report = sc_bit::verify(&l.bit, &regions(4 + l.regions.len() as u32));
        assert!(report.diags.is_empty(), "{:#?}", report.diags);
        let found = self_check(ir, &l, 8, 7).unwrap();
        assert!(found.is_empty(), "{found:#?}");
        l
    }

    /// The level of a literal in AIG levels (AND 1, XOR 2), memoised.
    fn level(bit: &BitIr, memo: &mut BTreeMap<u32, u32>, l: Lit) -> u32 {
        let n = l.node();
        if let Some(v) = memo.get(&n.raw()) {
            return *v;
        }
        let v = match bit.node_kind(n) {
            k @ (NodeKind::And | NodeKind::Xor) => {
                let [a, b] = bit.fanins(n);
                let d = if k == NodeKind::Xor { 2 } else { 1 };
                d + level(bit, memo, a).max(level(bit, memo, b))
            }
            _ => 0,
        };
        memo.insert(n.raw(), v);
        v
    }

    /// The depth of the output `y`.
    fn depth_of(l: &Lowered, y: ValueId) -> u32 {
        let mut memo = BTreeMap::new();
        l.map
            .get(y)
            .unwrap()
            .iter()
            .map(|b| level(&l.bit, &mut memo, *b))
            .max()
            .unwrap()
    }

    /// The shapes of the tests: the builder, the widths of its inputs and the integer function.
    type Shape = (
        &'static str,
        Vec<u32>,
        Box<dyn Fn(&mut WordIr, WModuleId, &[ValueId]) -> ValueId>,
        Box<dyn Fn(&[u64], u32) -> u64>,
    );

    fn shapes(w: u32) -> Vec<Shape> {
        vec![
            (
                "five plain addends",
                vec![w; 5],
                Box::new(|ir, m, i| nary(ir, m, OpKind::Add, i)),
                Box::new(|v, w| v.iter().fold(0u64, |a, b| a.wrapping_add(*b)) & mask(w)),
            ),
            (
                "subtract, shift, constant",
                vec![w; 3],
                Box::new(move |ir, m, i| {
                    let t = nary(ir, m, OpKind::Sub, &[i[0], i[1]]);
                    let s = shl_const(ir, m, i[2], w, 2);
                    let t = nary(ir, m, OpKind::Add, &[t, s]);
                    let k = konst(ir, m, w, 0x35 & mask(w));
                    nary(ir, m, OpKind::Add, &[t, k])
                }),
                Box::new(|v, w| {
                    v[0].wrapping_sub(v[1])
                        .wrapping_add(v[2] << 2)
                        .wrapping_add(0x35)
                        & mask(w)
                }),
            ),
            (
                "extensions and a negation",
                vec![w, 3, 3, w],
                Box::new(move |ir, m, i| {
                    let z = ext(ir, m, OpKind::Zext, i[1], w);
                    let s = ext(ir, m, OpKind::Sext, i[2], w);
                    let t = nary(ir, m, OpKind::Add, &[i[0], z]);
                    let t = nary(ir, m, OpKind::Add, &[t, s]);
                    let n = nary(ir, m, OpKind::Neg, &[i[3]]);
                    nary(ir, m, OpKind::Add, &[t, n])
                }),
                Box::new(|v, w| {
                    v[0].wrapping_add(v[1])
                        .wrapping_add(sext_of(v[2], 3, w))
                        .wrapping_sub(v[3])
                        & mask(w)
                }),
            ),
            (
                "a product and an addend",
                vec![w; 3],
                Box::new(|ir, m, i| {
                    let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
                    nary(ir, m, OpKind::Add, &[p, i[2]])
                }),
                Box::new(|v, w| v[0].wrapping_mul(v[1]).wrapping_add(v[2]) & mask(w)),
            ),
            (
                "a multiplication",
                vec![w; 2],
                Box::new(|ir, m, i| nary(ir, m, OpKind::Mul, i)),
                Box::new(|v, w| v[0].wrapping_mul(v[1]) & mask(w)),
            ),
        ]
    }

    /// Every pattern at width 4 (all when the inputs have at most 12 bits), random ones and
    /// the corners at width 16: the result is the integer sum, with and without marks.
    #[test]
    fn the_sum_is_exact() {
        for w in [4u32, 16] {
            for (name, widths, f, expect) in shapes(w) {
                let (ir, ins, y) = build_ir(&widths, &*f);
                let total: u32 = widths.iter().sum();
                let mut cases: Vec<Vec<u64>> = Vec::new();
                if total <= 14 {
                    for p in 0..1u64 << total {
                        let mut sh = 0;
                        let mut v = Vec::new();
                        for x in &widths {
                            v.push(p >> sh & mask(*x));
                            sh += x;
                        }
                        cases.push(v);
                    }
                } else {
                    let mut s = 0x9e37_79b9_7f4a_7c15u64;
                    for _ in 0..3000 {
                        let mut v = Vec::new();
                        for x in &widths {
                            s ^= s << 13;
                            s ^= s >> 7;
                            s ^= s << 17;
                            v.push(s & mask(*x));
                        }
                        cases.push(v);
                    }
                    for pick in [0u64, 1, u64::MAX] {
                        cases.push(widths.iter().map(|x| pick & mask(*x)).collect());
                    }
                }
                for marks in [false, true] {
                    let l = lowered_by(&ir, true, marks, false);
                    let vals = sim(&l, &ins, &cases);
                    for (p, c) in cases.iter().enumerate() {
                        assert_eq!(
                            read(&l, &vals, y, p),
                            expect(c, w),
                            "{name}, width {w}, marks {marks}, inputs {c:?}"
                        );
                    }
                }
            }
        }
    }

    /// The record of a tree (its regions and addends) and the number of adders do not depend on
    /// the order: it changes the counters, not what the tree is.
    #[test]
    fn the_record_and_the_roles_do_not_change() {
        for (name, widths, f, _) in shapes(8) {
            let (ir, ..) = build_ir(&widths, &*f);
            let (d, a) = (
                lowered_by(&ir, false, true, false),
                lowered_by(&ir, true, true, false),
            );
            assert_eq!(d.regions, a.regions, "{name}");
            assert_eq!(d.region_addends, a.region_addends, "{name}");
            assert_eq!(adders(&d), adders(&a), "{name}");
            // The same boundary signals of the operands, role for role.
            let fuse = |l: &Lowered| {
                (0..l.regions.len())
                    .map(|k| {
                        l.bit
                            .arith_ports(top(&l.bit), DpRegionId::new(4 + k as u32))
                            .iter()
                            .filter(|r| r.0.is_fuse())
                            .copied()
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(fuse(&d), fuse(&a), "{name}");
        }
    }

    /// The tree proofs of the golden side (the cells, the rewrite to the spec and the final
    /// adder) hold for the order by arrival.
    #[test]
    fn the_tree_proofs_hold_for_the_order_by_arrival() {
        for w in [4u32, 8, 16, 32, 64] {
            for (name, widths, f, _) in shapes(w).into_iter().take(3) {
                let (ir, ..) = build_ir(&widths, &*f);
                let l = lowered_by(&ir, true, false, true);
                assert!(!l.tree_log.is_empty(), "{name}: no tree is logged");
                for t in &l.tree_log {
                    let v = prove_tree(&ir, &l.bit, t, TreeProof::default(), &Job::default());
                    assert_eq!(v, Verdict::Proved, "{name} at {w}");
                }
            }
        }
    }

    /// A late operand: five operands arrive at once and one arrives after a chain of XORs.
    /// By arrival the late bits meet the last counters, so the sum is shallower than with the
    /// stages of Dadda, which take the columns in the order of the operands. Mutation: taking
    /// the latest bits first fails the first assertion.
    #[test]
    fn a_late_operand_meets_the_last_counters() {
        for w in [8u32, 16] {
            let (ir, _, y) = build_ir(&[w; 8], &|ir, m, i| {
                // The first operand is the late one: a chain of five XORs.
                let mut late = i[0];
                for x in &i[1..6] {
                    late = nary(ir, m, OpKind::Xor, &[late, *x]);
                }
                let mut ops = vec![late];
                ops.extend_from_slice(&i[6..]);
                ops.extend_from_slice(&i[1..5]);
                nary(ir, m, OpKind::Add, &ops)
            });
            let dadda = depth_of(&lowered_by(&ir, false, false, false), y);
            let arrival = depth_of(&lowered_by(&ir, true, false, false), y);
            assert!(arrival < dadda, "width {w}: {arrival} against {dadda}");
        }
    }

    /// With every bit arriving together, no counter can take an earlier bit: the order by
    /// arrival is no deeper than the stages of Dadda by more than the one level its half
    /// adders may cost, and the cell count is within one counter per column.
    #[test]
    fn equal_arrivals_cost_no_more_than_the_stages_of_dadda() {
        for w in [8u32, 16] {
            let (ir, _, y) = build_ir(&[w; 6], &|ir, m, i| nary(ir, m, OpKind::Add, i));
            let d = lowered_by(&ir, false, false, false);
            let a = lowered_by(&ir, true, false, false);
            assert!(depth_of(&a, y) <= depth_of(&d, y) + 2, "width {w}");
            let gates = |l: &Lowered| {
                let t = top(&l.bit);
                l.bit
                    .nodes_of(t)
                    .into_iter()
                    .filter(|n| matches!(l.bit.node_kind(*n), NodeKind::And | NodeKind::Xor))
                    .count()
            };
            assert!(gates(&a) <= gates(&d) + 8 * w as usize, "width {w}");
        }
    }
}
