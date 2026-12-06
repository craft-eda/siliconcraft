//! Why this file is Rust: sweeps against integer arithmetic, adder counts and tree records that a Bit IR text cannot say.
//!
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

/// The Word IR with its addend trees made `macc` ops by the pass `csa_merge`.
fn merged(ir: &WordIr) -> WordIr {
    sc_synth::csa_merge(ir, &sc_synth::CsaCfg::default())
        .unwrap()
        .0
}

fn lower_with(ir: &WordIr, marks: bool) -> Lowered {
    let ir = &merged(ir);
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
    // A wide inner value cut by an extract is an operand too.
    check(
        &[8, 8, 4, 4],
        &|ir, m, i| {
            let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            let s = ir
                .add_op(
                    m,
                    OpSpec::Extract {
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
fn without_the_pass_the_sum_is_chained_adders_and_the_same_function() {
    // Lowered with no `csa_merge`, a sum of three operands is two adders and has no record, and
    // the value is the same as the tree's.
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

/// The golden side of `synth.check` lowers a sum of plain addends as the counter tree of the
/// netlist, after the proof of the tree: its Bit IR is the one of the merged sum, and the proof
/// is counted. Mutation: a golden side that does not run `csa_merge` fails the first assertions.
#[test]
fn the_golden_side_of_the_check_lowers_proved_plain_sums_as_trees() {
    let (plain_sum, ..) = build_ir(&[8, 8, 8, 8], &|ir, m, i| {
        let t = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2], i[3]])
    });
    let nodes = |ir: &WordIr, merge: bool| {
        let ir = if merge { merged(ir) } else { ir.clone() };
        lower(&ir, sky130(), match_lib(), &LowerOpts::default())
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
            (sc_synth::GoldMode::Held, sc_synth::golden_word::Undef::Fill),
            &Job::default(),
            None,
        )
        .unwrap();
        (g.bit.node_count(), g.trees, g.notes)
    };
    let (chained, tree) = (nodes(&plain_sum, false), nodes(&plain_sum, true));
    assert_ne!(chained, tree, "the two lowerings differ on a plain sum");
    let (n, trees, notes) = golden(&plain_sum);
    assert_eq!(n, tree, "the proved plain sum is the tree");
    assert_eq!(
        trees,
        sc_synth::TreeCounts {
            proved: 1,
            macc_proved_walk: 1,
            ..sc_synth::TreeCounts::default()
        }
    );
    assert_eq!(notes.len(), 0, "{notes:?}");
    // A product in a sum is a tree on the golden side too, and the proof does not cover it.
    let (with_product, ..) = build_ir(&[8, 8, 8], &|ir, m, i| {
        let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[p, i[2]])
    });
    let (n, trees, notes) = golden(&with_product);
    assert_eq!(n, nodes(&with_product, true));
    assert_eq!((trees.proved, trees.out_of_scope, trees.chained), (0, 1, 0));
    assert_eq!(trees.macc_proved_walk, 1);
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

    /// The Word IR as the golden side lowers it: merged, as the netlist side merges it (one width rule for both sides).
    fn golden_word(ir: &WordIr, exclude: &[OpId]) -> WordIr {
        let cfg = sc_synth::CsaCfg {
            exclude: exclude.iter().copied().collect(),
            ..sc_synth::CsaCfg::default()
        };
        sc_synth::csa_merge(ir, &cfg).unwrap().0
    }

    fn logged(ir: &WordIr) -> Lowered {
        lower(&golden_word(ir, &[]), sky130(), match_lib(), &proofed()).unwrap()
    }

    fn verdicts(ir: &WordIr, l: &Lowered) -> Vec<Verdict> {
        l.tree_log
            .iter()
            .map(|t| prove_tree(ir, &l.bit, t, TreeProof::default(), &Job::default()))
            .collect()
    }

    fn all_proved(name: &str, ir: &WordIr) {
        let (l, ir) = (logged(ir), golden_word(ir, &[]));
        let ir = &ir;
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
        let ir = golden_word(&ir, &[]);
        let l = lower(&ir, sky130(), match_lib(), &proofed()).unwrap();
        assert_eq!(l.tree_log.len(), 1);
        (ir, l)
    }

    fn judged(ir: &WordIr, l: &Lowered, t: &TreeLog) -> Verdict {
        prove_tree(ir, &l.bit, t, TreeProof::default(), &Job::default())
    }

    /// The tampered log is unproved, and the root, set to chained adders, gives the golden Bit IR
    /// of the chained form: `golden_chained` takes the unproved roots of `prove_lowered` into
    /// the exclusion set of the pass as `golden_bit` does and lowers again.
    fn chained_after(snapshot: &WordIr, ir: &WordIr, l: &Lowered, t: &TreeLog, want: &str) {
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
        let roots: Vec<OpId> = chain.into_iter().collect();
        // The pass runs again from the snapshot without the roots: they stay the ops they were.
        let again = golden_word(snapshot, &roots);
        let g = lower(&again, sky130(), match_lib(), &proofed()).unwrap();
        assert!(g.tree_log.is_empty());
        assert_eq!(g.bit.node_count(), chained_nodes(snapshot));
    }

    /// The Word IR of `one()` before the pass.
    fn pre_merge() -> WordIr {
        build_ir(&[16, 16, 16], &|ir, m, i| mixed(ir, m, i, 16)).0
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
        chained_after(&pre_merge(), &ir, &l, &t, "not the sum of its operands");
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
            chained_after(&pre_merge(), &ir, &l, &t, "truth table");
        }
    }

    /// A final adder that is not the sum of its rows is unproved and chained. Mutation: skipping
    /// the SAT call fails it.
    #[test]
    fn a_wrong_final_adder_is_unproved_and_chained() {
        let (ir, l) = one();
        let mut t = l.tree_log[0].clone();
        t.sum[5] = t.sum[5].not();
        chained_after(&pre_merge(), &ir, &l, &t, "final adder");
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
    fn a_tree_of_257_bits_is_not_planned_and_a_tree_with_a_product_is_out_of_scope() {
        let (ir, ..) = build_ir(&[257; 3], &abc);
        assert!(logged(&ir).tree_log.is_empty());
        // 128 and 200 bits are planned and proved: one width rule for plain and product roots.
        all_proved("128 bits", &build_ir(&[128; 3], &abc).0);
        all_proved("200 bits", &build_ir(&[200; 3], &abc).0);
        // The proof itself still refuses a log of that width.
        let (ir8, l8) = one();
        let mut t = l8.tree_log[0].clone();
        t.width = 257;
        let v = judged(&ir8, &l8, &t);
        assert!(
            matches!(&v, Verdict::Unproved(m) if m.contains("257 is not in 1 to 256")),
            "{v:?}"
        );
        let (ir, ..) = build_ir(&[8; 3], &|ir, m, i| {
            let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
            nary(ir, m, OpKind::Add, &[p, i[2]])
        });
        let (l, ir) = (logged(&ir), golden_word(&ir, &[]));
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
        let l = lower(&merged(&ir), sky130(), match_lib(), &LowerOpts::default()).unwrap();
        assert!(l.tree_log.is_empty());
        let on = lower(&merged(&ir), sky130(), match_lib(), &LowerOpts::default()).unwrap();
        let l = on;
        assert_eq!(logged(&ir).bit.node_count(), l.bit.node_count());
    }

    /// A root in the exclusion set stays the chained adders.
    #[test]
    fn an_excluded_root_is_lowered_without_a_tree() {
        let (ir, ..) = build_ir(&[8, 8, 8], &abc);
        let root = logged(&ir).tree_log[0].root;
        let again = golden_word(&ir, &[root]);
        let l = lower(&again, sky130(), match_lib(), &proofed()).unwrap();
        assert!(l.tree_log.is_empty());
        assert_eq!(l.bit.node_count(), chained_nodes(&ir));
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

    /// A sum of five operands in one `add` that is an excluded root is a fold of two-operand
    /// adders on the golden side: no counter tree is built that has no proof. Mutation: leaving
    /// `lower_add_n` to build the Dadda tree fails the last assertion.
    #[test]
    fn an_excluded_n_ary_add_is_a_fold_of_adders() {
        let (ir, ..) = build_ir(&[16; 5], &|ir, m, i| nary(ir, m, OpKind::Add, i));
        let root = logged(&ir).tree_log[0].root;
        let golden = lower(
            &golden_word(&ir, &[root]),
            sky130(),
            match_lib(),
            &proofed(),
        )
        .unwrap();
        assert!(golden.tree_log.is_empty());
        let (nested, ..) = build_ir(&[16; 5], &|ir, m, i| {
            let mut acc = nary(ir, m, OpKind::Add, &[i[0], i[1]]);
            for x in &i[2..] {
                acc = nary(ir, m, OpKind::Add, &[acc, *x]);
            }
            acc
        });
        let chained = chained_nodes(&nested);
        let flow = lower(&merged(&ir), sky130(), match_lib(), &LowerOpts::default()).unwrap();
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
            (sc_synth::GoldMode::Held, sc_synth::golden_word::Undef::Fill),
            &Job::default(),
            None,
        )
        .unwrap_or_else(|d| panic!("{d:#?}"))
    }

    fn chained_nodes(ir: &WordIr) -> u32 {
        lower(ir, sky130(), match_lib(), &LowerOpts::default())
            .unwrap()
            .bit
            .node_count()
    }

    /// The golden side with a tree the budget does not decide: the note `SYN0132`, the root
    /// counted as chained, the Bit IR the chained adders, and the loop ends. Mutations: no
    /// `notes.push`, no exclusion insert and no `chained` count each fail an assertion.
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
                chained: 1,
                macc_excluded: 1,
                ..sc_synth::TreeCounts::default()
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

    /// A plain sum of 150 bits is one tree on the golden side as on the netlist side: proved,
    /// not excluded, and not the chained adders.
    #[test]
    fn a_plain_sum_of_150_bits_is_a_proved_tree_on_the_golden_side() {
        let (ir, ..) = build_ir(&[150; 3], &abc);
        let g = golden_of(&ir, TreeProof::default());
        assert_eq!(g.notes.len(), 0, "{:?}", g.notes);
        assert_eq!(
            (g.trees.proved, g.trees.macc_excluded),
            (1, 0),
            "{:?}",
            g.trees
        );
        assert_ne!(g.bit.node_count(), chained_nodes(&ir));
        let (m, roots) = {
            let (m, ev) = sc_synth::csa_merge(&ir, &sc_synth::CsaCfg::default()).unwrap();
            (m, ev.roots)
        };
        assert_eq!(roots.len(), 1, "the netlist side merges it too");
        drop(m);
    }

    /// A sum wider than the proof walk (256 bits) is never planned as a tree, on either side: no
    /// second lowering, no note, and the Bit IR is the chained adders.
    #[test]
    fn a_sum_wider_than_256_bits_is_not_a_tree_on_either_side() {
        let (ir, ..) = build_ir(&[257; 3], &abc);
        let (_, ev) = sc_synth::csa_merge(&ir, &sc_synth::CsaCfg::default()).unwrap();
        assert_eq!(ev.roots, Vec::<OpId>::new());
        let g = golden_of(&ir, TreeProof::default());
        assert_eq!(g.notes.len(), 0, "{:?}", g.notes);
        assert_eq!(
            g.trees,
            sc_synth::TreeCounts {
                macc_excluded: 1,
                ..sc_synth::TreeCounts::default()
            }
        );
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
    /// `LowerOpts::default()`) get the default budgets. Mutation: taking the lowering as it is, with no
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
            (sc_synth::GoldMode::Held, sc_synth::golden_word::Undef::Fill),
            &Job::default(),
            None,
        )
        .unwrap();
        assert_eq!(
            g.trees,
            sc_synth::TreeCounts {
                proved: 1,
                macc_proved_walk: 1,
                ..sc_synth::TreeCounts::default()
            }
        );
    }
}

// ---- the sum region -------------------------------------------------------------------------

/// The regions of `kind` of a lowering, by index.
fn of_kind(l: &Lowered, kind: sc_db::ArithKind) -> Vec<usize> {
    (0..l.regions.len())
        .filter(|&k| l.regions[k].1.kind == kind)
        .collect()
}

/// The number of live gates tagged with region `r`.
fn tagged(l: &Lowered, r: DpRegionId) -> usize {
    l.bit
        .nodes_of(top(&l.bit))
        .into_iter()
        .filter(|&n| l.bit.node_dp_region(n) == Some(r))
        .count()
}

/// The region base of `lower_with`.
const BASE: u32 = 4;

/// A multiplier with an addend is a `Sum` region (the partial products and the counters, the
/// addends of the record, the operand roles) with its final adder, an `Add` region, inside it:
/// the parent link, the tags of the gates and the roles are each checked.
/// Mutations: a final adder with the parent of the op (not the sum region) fails the parent
/// check; the addends or the fused roles left on the `Add` region fail the next checks; the tree
/// gates tagged with the op region fail the tag counts.
#[test]
fn a_tree_is_a_sum_region_with_its_final_adder_inside_it() {
    let w = 6;
    let (ir, ins, _) = build_ir(&[w, w, w], &|ir, m, i| {
        let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        nary(ir, m, OpKind::Add, &[p, i[2]])
    });
    let l = lower_with(&ir, true);
    let (sums, adds) = (
        of_kind(&l, sc_db::ArithKind::Sum),
        of_kind(&l, sc_db::ArithKind::Add),
    );
    assert_eq!((sums.len(), adds.len()), (1, 1), "{:?}", l.regions);
    let (s, a) = (sums[0], adds[0]);
    let sid = DpRegionId::new(BASE + s as u32);
    let aid = DpRegionId::new(BASE + a as u32);
    assert_eq!(l.regions[s].1.parent, None);
    assert_eq!(l.regions[s].1.width, w);
    assert_eq!(l.regions[s].1.arch, 0);
    assert_eq!(l.regions[a].1.parent, Some(sid), "the parent link");
    assert_eq!(l.regions[s].0, "top.sum0");
    // The addends are on the sum region only.
    assert_eq!(l.region_addends[s].len(), 2);
    assert_eq!(l.region_addends[a].len(), 0);
    let t = top(&l.bit);
    let sum_roles = l.bit.arith_ports(t, sid).to_vec();
    let add_roles = l.bit.arith_ports(t, aid).to_vec();
    assert!(add_roles.iter().all(|r| !r.0.is_fuse()), "{add_roles:?}");
    assert!(sum_roles.iter().any(|r| matches!(r.0, Role::FuseB(0, _))));
    let count =
        |roles: &[(Role, Lit)], f: fn(&Role) -> bool| roles.iter().filter(|r| f(&r.0)).count();
    assert_eq!(count(&add_roles, |r| matches!(r, Role::A(_))), w as usize);
    assert_eq!(
        count(&sum_roles, |r| matches!(r, Role::A(_) | Role::B(_))),
        0
    );
    // The result bits are the same signals in both.
    for k in 0..w {
        let get = |roles: &[(Role, Lit)]| roles.iter().find(|r| r.0 == Role::Sum(k)).unwrap().1;
        assert_eq!(get(&sum_roles), get(&add_roles));
    }
    let bits = |v: ValueId| l.map.get(v).unwrap().to_vec();
    let find = |role: Role| sum_roles.iter().find(|r| r.0 == role).map(|r| r.1);
    assert_eq!(find(Role::FuseA(1, 0)), Some(bits(ins[2])[0]));
    // The partial products and the counters carry the sum tag, the adder its own.
    let (ns, na) = (tagged(&l, sid), tagged(&l, aid));
    assert!(ns >= (w * w) as usize, "{ns}");
    assert!(na > 0 && na < ns, "{na} {ns}");
}

/// A multiplier of two operands, a product of two sign extensions and a product by a constant of
/// three signed digits are each a `Sum` region with the `Add` region of the final adder inside
/// it. The record holds the product as its one addend, the way a tree does (widths, signs, the
/// constant flag), with the operand bits as `FuseA` and `FuseB` and the result bits as `Sum`
/// roles. A sum of two operands is no sum region.
#[test]
fn a_standalone_product_is_a_sum_region_with_its_addend() {
    let w = 6;
    let cases: [(&str, Build<'_>); 3] = [
        ("unsigned", &|ir, m, i| {
            nary(ir, m, OpKind::Mul, &[i[0], i[1]])
        }),
        ("signed", &|ir, m, i| {
            let a = ext(ir, m, OpKind::Sext, i[0], 6);
            let b = ext(ir, m, OpKind::Sext, i[1], 6);
            nary(ir, m, OpKind::Mul, &[a, b])
        }),
        ("constant", &|ir, m, i| {
            let c = konst(ir, m, 6, 21);
            nary(ir, m, OpKind::Mul, &[i[0], c])
        }),
    ];
    for (name, f) in cases {
        let widths: &[u32] = if name == "signed" { &[3, 3] } else { &[w, w] };
        let (ir, ins, _) = build_ir(widths, f);
        let l = lower_with(&ir, true);
        let sums = of_kind(&l, sc_db::ArithKind::Sum);
        assert_eq!(sums.len(), 1, "{name}: {:?}", l.regions);
        let s = sums[0];
        let sid = DpRegionId::new(BASE + s as u32);
        let adds = of_kind(&l, sc_db::ArithKind::Add);
        assert_eq!(adds.len(), 1, "{name}");
        assert_eq!(l.regions[adds[0]].1.parent, Some(sid), "{name}");
        assert_eq!(l.regions[s].1.parent, None, "{name}");
        assert_eq!(l.region_addends[adds[0]].len(), 0, "{name}");
        // The one addend: a product, signed for the sign extensions, constant for the constant.
        let [a] = l.region_addends[s][..] else {
            panic!("{name}: {:?}", l.region_addends[s]);
        };
        let n = if name == "signed" { 3 } else { w };
        assert!(
            a.product && !a.neg && a.shift == 0 && a.ext == Ext::None,
            "{name}: {a:?}"
        );
        assert_eq!((a.width_a, a.width_b), (n, n), "{name}");
        assert_eq!(
            (a.signed_a, a.signed_b, a.constant),
            (name == "signed", name == "signed", name == "constant"),
            "{name}"
        );
        // The roles name the operand bits (the constant bits for `b` of the constant product),
        // and the result bits.
        let roles = l.bit.arith_ports(top(&l.bit), sid).to_vec();
        let find = |r: Role| roles.iter().find(|x| x.0 == r).map(|x| x.1);
        let first = l.map.get(ins[0]).unwrap().to_vec();
        for (i, bit) in first.iter().enumerate().take(n as usize) {
            assert_eq!(find(Role::FuseA(0, i as u32)), Some(*bit), "{name} a{i}");
        }
        if name == "constant" {
            for i in 0..w {
                let want = if 21u32 >> i & 1 == 1 {
                    Lit::TRUE
                } else {
                    Lit::FALSE
                };
                assert_eq!(find(Role::FuseB(0, i)), Some(want), "{name} b{i}");
            }
        } else {
            let second = l.map.get(ins[1]).unwrap().to_vec();
            for (i, bit) in second.iter().enumerate().take(n as usize) {
                assert_eq!(find(Role::FuseB(0, i as u32)), Some(*bit), "{name} b{i}");
            }
        }
        assert!(
            roles.iter().any(|r| matches!(r.0, Role::Sum(_))),
            "{name}: {roles:?}"
        );
        assert!(tagged(&l, sid) > 0, "{name}");
    }
    let l = check(
        &[8, 8],
        &|ir, m, i| nary(ir, m, OpKind::Add, &[i[0], i[1]]),
        &|v| (v[0] + v[1]) & 255,
    );
    assert_eq!(of_kind(&l, sc_db::ArithKind::Sum).len(), 0);
}

/// A sum of three operands that no `csa_merge` made a `macc` of (lowered as the `add` op has it) is a `Sum` region with three plain addends and their `FuseA` roles.
#[test]
fn a_sum_that_no_tree_plans_is_a_sum_region_with_a_plain_addend_for_each_operand() {
    let (ir, ins, _) = build_ir(&[5, 5, 5], &|ir, m, i| {
        nary(ir, m, OpKind::Add, &[i[0], i[1], i[2]])
    });
    let opts = LowerOpts {
        arith_regions: Some(BASE),
        ..LowerOpts::default()
    };
    let l = lower(&ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let sums = of_kind(&l, sc_db::ArithKind::Sum);
    assert_eq!(sums.len(), 1, "{:?}", l.regions);
    let s = sums[0];
    let sid = DpRegionId::new(BASE + s as u32);
    assert_eq!(l.region_addends[s].len(), 3);
    assert!(l.region_addends[s].iter().all(|a| !a.product
        && !a.neg
        && a.ext == Ext::None
        && a.width_a == 5
        && a.width_b == 0));
    let roles = l.bit.arith_ports(top(&l.bit), sid).to_vec();
    for (k, v) in ins.iter().enumerate() {
        let bits = l.map.get(*v).unwrap().to_vec();
        for (i, bit) in bits.iter().enumerate().take(5) {
            let got = roles
                .iter()
                .find(|r| r.0 == Role::FuseA(k as u32, i as u32));
            assert_eq!(got.map(|r| r.1), Some(*bit), "operand {k} bit {i}");
        }
    }
    let adds = of_kind(&l, sc_db::ArithKind::Add);
    assert_eq!(adds.len(), 1);
    assert_eq!(l.regions[adds[0]].1.parent, Some(sid));
}

/// Two products of the same operands share their partial products as they did before the sum
/// region: the hash key is the region of the op, not of the sum region. The gate count with and
/// without marks is the same (`the_marks_change_no_gate_count_at_lowering` in `lower_arith.rs`
/// fails when `strash_dp` keys a final adder by its own region).
#[test]
fn the_marks_of_sum_regions_change_no_gate_count() {
    let (ir, ..) = build_ir(&[6, 6, 6], &|ir, m, i| {
        let p = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        let q = nary(ir, m, OpKind::Mul, &[i[0], i[1]]);
        let s = nary(ir, m, OpKind::Add, &[p, i[2]]);
        nary(ir, m, OpKind::Add, &[s, q])
    });
    let (plain, marked) = (lower_with(&ir, false), lower_with(&ir, true));
    let n = |l: &Lowered| l.bit.nodes_of(top(&l.bit)).len();
    assert_eq!(n(&plain), n(&marked));
}

// ---- the golden side of csa_merge -------------------------------------------------------------

/// The golden side runs `csa_merge` on its copy of the Word IR and proves each root it rewrote
/// against a snapshot taken before the pass (`prove_macc`, `check_edits`).
mod golden_csa {
    use std::collections::BTreeSet;

    use super::*;
    use sc_synth::lower::prove::prove_macc;
    use sc_synth::{CsaCfg, CsaFault, csa_merge};

    /// `a - b + (c << 2) + sext(d) - e * f + neg(g)`: every rule the walk reads.
    fn shape(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let t = nary(ir, m, OpKind::Sub, &[i[0], i[1]]);
        let s = shl_const(ir, m, i[2], 8, 2);
        let t = nary(ir, m, OpKind::Add, &[t, s]);
        let x = ext(ir, m, OpKind::Sext, i[3], 8);
        let t = nary(ir, m, OpKind::Add, &[t, x]);
        let p = nary(ir, m, OpKind::Mul, &[i[4], i[5]]);
        let t = nary(ir, m, OpKind::Sub, &[t, p]);
        let n = nary(ir, m, OpKind::Neg, &[i[6]]);
        nary(ir, m, OpKind::Add, &[t, n])
    }

    fn built() -> WordIr {
        build_ir(&[8, 8, 8, 4, 8, 8, 8], &shape).0
    }

    fn merged_with(ir: &WordIr, fault: Option<CsaFault>) -> (WordIr, Vec<OpId>) {
        let cfg = CsaCfg {
            fault,
            ..CsaCfg::default()
        };
        let (m, ev) = csa_merge(ir, &cfg).unwrap();
        (m, ev.roots)
    }

    /// The pass hands over its one root and the walk proves it, whichever rules the tree uses.
    #[test]
    fn every_rule_of_the_walk_proves_the_root_it_reads() {
        let ir = built();
        let (m, roots) = merged_with(&ir, None);
        assert_eq!(roots.len(), 1);
        let p = prove_macc(&ir, &m, &roots);
        assert_eq!((p.walked, p.unproved.len()), (1, 0), "{p:?}");
        sc_synth::csa_merge::check_edits(&ir, &m, &roots, &p.reached).unwrap();
        // Each op kind of the tree is reached by the walk (the root's own ops).
        assert!(p.reached.len() >= 8, "{:?}", p.reached);
    }

    /// Each walk step taken out, or each fault of the pass, is a root the walk does not prove:
    /// the sign of `sub` and `neg`, the shift, the extension. The roots are never refuted.
    #[test]
    fn a_wrong_macc_is_not_proved_whichever_term_is_wrong() {
        let ir = built();
        for f in [
            CsaFault::SignFlip,
            CsaFault::ShiftDropped,
            CsaFault::ExtensionIgnored,
        ] {
            let (m, roots) = merged_with(&ir, Some(f));
            let p = prove_macc(&ir, &m, &roots);
            assert_eq!((p.walked, p.unproved.len()), (0, 1), "{f:?}: {p:?}");
            assert!(p.unproved[0].1.contains("not the sum"), "{f:?}");
        }
        // A term over a value that the sum of the ops does not read.
        let (m, roots) = merged_with(&ir, None);
        let mut other = m.clone();
        let terms = other.macc_terms(roots[0]);
        let mut changed = terms.clone();
        changed[0].a = other
            .ops_of(other.modules()[0])
            .iter()
            .find_map(|o| {
                (other.op_kind(*o) == OpKind::Input
                    && ValueId::new(other.op_results(*o).start) != terms[0].a)
                    .then(|| ValueId::new(other.op_results(*o).start))
            })
            .unwrap();
        other
            .rewrite_op(
                roots[0],
                OpSpec::Macc {
                    terms: &changed,
                    width: 8,
                },
            )
            .unwrap();
        let p = prove_macc(&ir, &other, &roots);
        assert_eq!((p.walked, p.unproved.len()), (0, 1), "{p:?}");
    }

    /// An op outside the listed roots that differs after the pass is `SYN1721`, whether it is
    /// changed, added or killed.
    #[test]
    fn an_edit_outside_a_listed_root_is_syn1721() {
        let ir = built();
        let (m, roots) = merged_with(&ir, None);
        let p = prove_macc(&ir, &m, &roots);
        // A killed op that the proof did not reach.
        let mut killed = m.clone();
        let input = killed
            .ops_of(killed.modules()[0])
            .into_iter()
            .find(|o| killed.op_kind(*o) == OpKind::Output)
            .unwrap();
        // Outputs cannot be killed: change the output's operand instead.
        let first_in = ValueId::new(
            killed
                .op_results(
                    killed
                        .ops_of(killed.modules()[0])
                        .into_iter()
                        .find(|o| killed.op_kind(*o) == OpKind::Input)
                        .unwrap(),
                )
                .start,
        );
        killed.set_arg(input, 0, first_in).unwrap();
        let e = sc_synth::csa_merge::check_edits(&ir, &killed, &roots, &p.reached).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1721", "{}", e.message);
        assert!(e.message.contains("changed"), "{}", e.message);
        // The same pass result with a root that the list does not name.
        let e = sc_synth::csa_merge::check_edits(&ir, &m, &[], &p.reached).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1721");
        // An op the proof did not reach but the pass killed.
        let e = sc_synth::csa_merge::check_edits(&ir, &m, &roots, &BTreeSet::new()).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1721");
        assert!(e.message.contains("killed"), "{}", e.message);
        // An op added.
        let mut added = m.clone();
        let t = added.modules()[0];
        let v = ValueId::new(added.op_results(added.ops_of(t)[0]).start);
        added
            .add_op(
                t,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[v],
                },
                None,
                None,
            )
            .unwrap();
        let e = sc_synth::csa_merge::check_edits(&ir, &added, &roots, &p.reached).unwrap_err();
        assert!(e.message.contains("added"), "{}", e.message);
    }

    fn golden_with(ir: &WordIr, fault: Option<CsaFault>) -> sc_synth::GoldenBit {
        let design = Db::new().snapshot().design;
        let mut opts = LowerOpts::for_golden(
            sc_synth::DatapathKnobs::default(),
            false,
            match_lib(),
            TreeProof::default(),
        );
        opts.csa_fault = fault;
        sc_synth::golden_bit(
            ir,
            &design,
            (sky130(), match_lib()),
            &opts,
            (sc_synth::GoldMode::Held, sc_synth::golden_word::Undef::Fill),
            &Job::default(),
            None,
        )
        .unwrap_or_else(|d| panic!("{d:#?}"))
    }

    /// `zext(zext(a) * zext(b)) + c` at 150 bits: the sum of a product wider than 128 bits.
    fn wide_fma() -> WordIr {
        let f: Build<'_> = &|ir, m, i| {
            let za = ext(ir, m, OpKind::Zext, i[0], 80);
            let zb = ext(ir, m, OpKind::Zext, i[1], 80);
            let p = nary(ir, m, OpKind::Mul, &[za, zb]);
            let zp = ext(ir, m, OpKind::Zext, p, 150);
            nary(ir, m, OpKind::Add, &[zp, i[2]])
        };
        build_ir(&[40, 40, 150], f).0
    }

    /// A root with a product wider than 128 bits is proved by the walk (the coefficients are
    /// wider than a machine word), so the golden side merges it as the netlist side does; it
    /// is not excluded and lowered as a separate multiplier that the counter tree of the
    /// netlist cannot be matched with.
    #[test]
    fn a_product_root_wider_than_128_bits_is_proved_and_merged_on_both_sides() {
        let ir = wide_fma();
        let (m, roots) = merged_with(&ir, None);
        assert_eq!(roots.len(), 1, "the netlist side merges the root");
        let p = prove_macc(&ir, &m, &roots);
        assert_eq!((p.walked, p.unproved.len()), (1, 0), "{p:?}");
        let g = golden_with(&ir, None);
        assert_eq!(g.trees.macc_proved_walk, 1);
        assert_eq!(g.trees.macc_excluded, 0, "{:?}", g.notes);
        assert!(g.notes.is_empty(), "{:?}", g.notes);
    }

    /// `(a << 140) + (b << 130) + c` at 150 bits: the coefficients live above bit 64, so a
    /// walk that drops a carry, a word of the sum or a cross-word shift cannot prove it, and one
    /// that compares only the low word cannot refuse a term moved by one bit.
    fn high_coefficients() -> WordIr {
        let f: Build<'_> = &|ir, m, i| {
            let x = shl_const(ir, m, i[0], 150, 140);
            let y = shl_const(ir, m, i[1], 150, 130);
            let s = nary(ir, m, OpKind::Add, &[x, y]);
            nary(ir, m, OpKind::Add, &[s, i[2]])
        };
        build_ir(&[150; 3], f).0
    }

    #[test]
    fn a_coefficient_that_differs_only_above_bit_64_is_proved_and_refused_exactly() {
        let ir = high_coefficients();
        let (m, roots) = merged_with(&ir, None);
        assert_eq!(roots.len(), 1);
        let p = prove_macc(&ir, &m, &roots);
        assert_eq!((p.walked, p.unproved.len()), (1, 0), "{p:?}");
        // The same terms with one shift moved by a bit (2^140 against 2^141, equal in the low
        // 140 bits) are another sum.
        for moved in [0, 1] {
            let mut other = m.clone();
            let mut terms = other.macc_terms(roots[0]);
            let k = terms.iter().position(|t| t.shift >= 130).unwrap();
            let k = if moved == 0 {
                k
            } else {
                terms.iter().rposition(|t| t.shift >= 130).unwrap()
            };
            terms[k].shift += 1;
            other
                .rewrite_op(
                    roots[0],
                    OpSpec::Macc {
                        terms: &terms,
                        width: 150,
                    },
                )
                .unwrap();
            let p = prove_macc(&ir, &other, &roots);
            assert_eq!((p.walked, p.unproved.len()), (0, 1), "{moved}: {p:?}");
        }
    }

    /// The coefficients of the walk that cross a 64-bit word: `x << 63` twice against one term
    /// of shift 64 (the carry of the sum of the two coefficients), and a chain `(x << 63) << 1`
    /// against one term of shift 64 (the shift of a coefficient into the next word). The terms
    /// are written by hand, so the two sides of the proof compute the coefficient in different
    /// ways and the proof holds only if the carry and the shift across words are exact.
    #[test]
    fn coefficients_that_cross_a_word_are_exact_in_the_walk() {
        use sc_word::{Ext, MaccTerm};
        let term = |a: ValueId, shift: u32| MaccTerm {
            sub: false,
            a,
            b: None,
            ext: Ext::None,
            shift,
        };
        let cases: [(&str, Build<'_>); 2] = [
            ("carry", &|ir, m, i| {
                let a = shl_const(ir, m, i[0], 150, 63);
                let b = shl_const(ir, m, i[0], 150, 63);
                let s = nary(ir, m, OpKind::Add, &[i[1], a]);
                nary(ir, m, OpKind::Add, &[s, b])
            }),
            ("shift", &|ir, m, i| {
                let a = shl_const(ir, m, i[0], 150, 63);
                let b = shl_const(ir, m, a, 150, 1);
                let s = nary(ir, m, OpKind::Add, &[i[1], i[2]]);
                nary(ir, m, OpKind::Add, &[s, b])
            }),
        ];
        for (name, f) in cases {
            let (ir, ins, _) = build_ir(&[150; 3], f);
            let (m, roots) = merged_with(&ir, None);
            assert_eq!(roots.len(), 1, "{name}");
            let mut other = m.clone();
            let terms = if name == "carry" {
                vec![term(ins[1], 0), term(ins[0], 64)]
            } else {
                vec![term(ins[1], 0), term(ins[2], 0), term(ins[0], 64)]
            };
            other
                .rewrite_op(
                    roots[0],
                    OpSpec::Macc {
                        terms: &terms,
                        width: 150,
                    },
                )
                .unwrap();
            let p = prove_macc(&ir, &other, &roots);
            assert_eq!((p.walked, p.unproved.len()), (1, 0), "{name}: {p:?}");
        }
    }

    /// A wrong term is still not proved at that width: the comparison of the wide
    /// coefficients is exact.
    #[test]
    fn a_wrong_wide_macc_is_not_proved() {
        let ir = wide_fma();
        let (m, roots) = merged_with(&ir, Some(CsaFault::SignFlip));
        let p = prove_macc(&ir, &m, &roots);
        assert_eq!(p.walked, 0, "{p:?}");
    }

    /// A root with a product wider than the walk reads is rewritten by neither side.
    #[test]
    fn a_product_root_wider_than_the_walk_is_no_macc_on_either_side() {
        let f: Build<'_> = &|ir, m, i| {
            let za = ext(ir, m, OpKind::Zext, i[0], 80);
            let zb = ext(ir, m, OpKind::Zext, i[1], 80);
            let p = nary(ir, m, OpKind::Mul, &[za, zb]);
            let zp = ext(ir, m, OpKind::Zext, p, 300);
            nary(ir, m, OpKind::Add, &[zp, i[2]])
        };
        let ir = build_ir(&[40, 40, 300], f).0;
        let (_, roots) = merged_with(&ir, None);
        assert!(roots.is_empty(), "{roots:?}");
        let g = golden_with(&ir, None);
        assert_eq!((g.trees.macc_proved_walk, g.trees.macc_excluded), (0, 1));
    }

    /// A fault of `csa_merge` applied on the golden side too is not trusted: the root is
    /// excluded (`SYN1722`, counted as `macc_excluded`), rebuilt from the snapshot, and the
    /// golden Bit IR is the one of the ops as they were; the netlist side with the same fault
    /// gives another value, so `synth.check` says `CHK0001` (`check.rs`). Mutation: the
    /// comparison of the polynomials in `prove_root` removed fails this test.
    #[test]
    fn a_pass_fault_on_the_golden_side_is_excluded_and_the_root_is_rebuilt_from_the_snapshot() {
        let ir = built();
        let clean = golden_with(&ir, None);
        assert_eq!(clean.trees.macc_proved_walk, 1);
        assert_eq!(clean.trees.macc_excluded, 0);
        for f in [
            CsaFault::SignFlip,
            CsaFault::ShiftDropped,
            CsaFault::ExtensionIgnored,
        ] {
            let g = golden_with(&ir, Some(f));
            assert_eq!(g.trees.macc_proved_walk, 0, "{f:?}");
            assert_eq!(g.trees.macc_excluded, 1, "{f:?}");
            assert_eq!(g.notes.len(), 1, "{f:?}: {:?}", g.notes);
            assert_eq!(g.notes[0].code().as_str(), "SYN1722");
            // The rebuilt root is the ops as they were: no tree, the chained adders.
            // The snapshot with that root excluded, lowered as it is.
            let (_, roots) = merged_with(&ir, None);
            let cfg = CsaCfg {
                exclude: roots.iter().copied().collect(),
                ..CsaCfg::default()
            };
            let excluded = csa_merge(&ir, &cfg).unwrap().0;
            let chained = lower(&excluded, sky130(), match_lib(), &LowerOpts::default())
                .unwrap()
                .bit
                .node_count();
            assert_eq!(g.bit.node_count(), chained, "{f:?}");
            assert_ne!(g.bit.node_count(), clean.bit.node_count(), "{f:?}");
        }
    }

    /// The exclusion set, given to the pass, leaves its roots as the ops they were (an excluded
    /// root is never rewritten), and nothing else changes.
    #[test]
    fn an_excluded_root_stays_the_ops_it_was() {
        let ir = built();
        let (_, roots) = merged_with(&ir, None);
        let cfg = CsaCfg {
            exclude: roots.iter().copied().collect(),
            ..CsaCfg::default()
        };
        let (m, ev) = csa_merge(&ir, &cfg).unwrap();
        assert_eq!(ev.roots, Vec::<OpId>::new());
        assert!(m.content_eq(&ir));
    }
}

// ---- the walk is exact modulo 2^w ---------------------------------------------------------------

/// The coefficients of the walk are exact modulo `2^w`, not modulo `2^64`.
mod exact_modulo {
    use super::*;
    use sc_synth::lower::prove::prove_macc;
    use sc_synth::{CsaCfg, csa_merge};

    /// `y + (2 x)^(2^6)`: seven ops that make the monomial `2^64 x^64`, which is 0 modulo `2^w`
    /// for `w <= 64` and no other value for a larger `w`.
    fn sum(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let mut u = nary(ir, m, OpKind::Add, &[i[0], i[0]]);
        for _ in 0..6 {
            u = nary(ir, m, OpKind::Mul, &[u, u]);
        }
        nary(ir, m, OpKind::Add, &[u, i[1]])
    }

    /// The root as the snapshot has it, and the root as a macc of `y` alone (one term).
    fn pair(w: u32) -> (WordIr, WordIr, OpId) {
        let (ir, ins, y) = build_ir(&[w, w], &sum);
        let root = ir.value_op(y);
        let mut cut = ir.clone();
        let terms = [sc_word::MaccTerm {
            sub: false,
            a: ins[1],
            b: None,
            ext: sc_word::Ext::None,
            shift: 0,
        }];
        cut.rewrite_op(
            root,
            OpSpec::Macc {
                terms: &terms,
                width: w,
            },
        )
        .unwrap();
        (ir, cut, root)
    }

    /// The monomial vanishes modulo `2^64` only: a macc without it is proved at 64 bits and
    /// not at 65, 100 or 128, and a width above 128 is not read. Mutation: the coefficients
    /// reduced modulo `2^64` (as `i64` wrapping did) prove the 65 and 100 bit macc wrongly.
    #[test]
    fn a_monomial_that_vanishes_modulo_64_bits_only_is_not_dropped_above_64_bits() {
        let proved = |w: u32| {
            let (ir, cut, root) = pair(w);
            let p = prove_macc(&ir, &cut, &[root]);
            (p.walked, p.unproved.len())
        };
        assert_eq!(proved(64), (1, 0));
        for w in [65, 100, 128, 129] {
            assert_eq!(proved(w), (0, 1), "width {w}");
        }
        // The macc with the monomial's own terms is not what the pass makes here, but the walk
        // of the full form agrees with itself: the pass result is proved at every width.
        let (ir, ..) = build_ir(&[65, 65], &sum);
        let (m, ev) = csa_merge(&ir, &CsaCfg::default()).unwrap();
        let p = prove_macc(&ir, &m, &ev.roots);
        assert_eq!(p.unproved.len(), 0, "{:?}", p.unproved);
    }
}

/// The golden side takes the flow's switch: with `csa_trees` off it merges nothing and the
/// counts say so.
#[test]
fn the_golden_side_merges_nothing_when_the_flow_does_not() {
    let (ir, ..) = build_ir(&[8, 8, 8, 8], &|ir, m, i| nary(ir, m, OpKind::Add, i));
    let design = Db::new().snapshot().design;
    let run = |on: bool| {
        let mut opts = LowerOpts::for_golden(
            sc_synth::DatapathKnobs::default(),
            false,
            match_lib(),
            TreeProof::default(),
        );
        opts.csa_trees = on;
        sc_synth::golden_bit(
            &ir,
            &design,
            (sky130(), match_lib()),
            &opts,
            (sc_synth::GoldMode::Held, sc_synth::golden_word::Undef::Fill),
            &Job::default(),
            None,
        )
        .unwrap()
    };
    let (on, off) = (run(true), run(false));
    assert_eq!((on.trees.proved, on.trees.macc_proved_walk), (1, 1));
    assert_eq!((off.trees.proved, off.trees.macc_proved_walk), (0, 0));
}

// ---- exact extensions on the golden side --------------------------------------------------------

/// A joined extension is proved by the walk with the bound of the golden side, which is written
/// apart from the pass: a join on a wrong bound is not proved, whoever made it.
mod golden_exact {
    use super::*;
    use sc_synth::lower::prove::prove_macc;
    use sc_synth::{CsaCfg, CsaFault, csa_merge};

    /// `(zext(a) * zext(b) << 2) + c + zext(ci)`, a 4 by 4 product at 8 bits in a 10 bit sum.
    fn fma(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let za = ext(ir, m, OpKind::Zext, i[0], 8);
        let zb = ext(ir, m, OpKind::Zext, i[1], 8);
        let p = nary(ir, m, OpKind::Mul, &[za, zb]);
        let zp = ext(ir, m, OpKind::Zext, p, 10);
        let sh = shl_const(ir, m, zp, 10, 2);
        let s = nary(ir, m, OpKind::Add, &[sh, i[2]]);
        let ci = ext(ir, m, OpKind::Zext, i[3], 10);
        nary(ir, m, OpKind::Add, &[s, ci])
    }

    /// `zext(a + b + 2) + c + d` with `a` and `b` of 3 bits at 4 bits: the value reaches 16.
    fn reaching(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let za = ext(ir, m, OpKind::Zext, i[0], 4);
        let zb = ext(ir, m, OpKind::Zext, i[1], 4);
        let two = konst(ir, m, 4, 2);
        let s = nary(ir, m, OpKind::Add, &[za, zb]);
        let s = nary(ir, m, OpKind::Add, &[s, two]);
        let z = ext(ir, m, OpKind::Zext, s, 8);
        let t = nary(ir, m, OpKind::Add, &[z, i[2]]);
        nary(ir, m, OpKind::Add, &[t, i[3]])
    }

    /// `sext(sext(a) + sext(b) + 15) + c`: the constant is -1 read signed.
    fn signed(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let sa = ext(ir, m, OpKind::Sext, i[0], 4);
        let sb = ext(ir, m, OpKind::Sext, i[1], 4);
        let k = konst(ir, m, 4, 0xf);
        let s = nary(ir, m, OpKind::Add, &[sa, sb]);
        let s = nary(ir, m, OpKind::Add, &[s, k]);
        let z = ext(ir, m, OpKind::Sext, s, 8);
        nary(ir, m, OpKind::Add, &[z, i[2]])
    }

    /// `zext(a - b) + c + d` with `a` and `b` of 4 bits at 8 bits: the value is negative.
    fn difference(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let za = ext(ir, m, OpKind::Zext, i[0], 8);
        let zb = ext(ir, m, OpKind::Zext, i[1], 8);
        let s = nary(ir, m, OpKind::Sub, &[za, zb]);
        let z = ext(ir, m, OpKind::Zext, s, 10);
        let t = nary(ir, m, OpKind::Add, &[z, i[2]]);
        nary(ir, m, OpKind::Add, &[t, i[3]])
    }

    /// `zext(zext(b0 + b1 + b2) + zext(t)) + c` with the inner sums at 2 and 4 bits: both fit.
    fn nested(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let z: Vec<ValueId> = i[..3]
            .iter()
            .map(|v| ext(ir, m, OpKind::Zext, *v, 2))
            .collect();
        let s = nary(ir, m, OpKind::Add, &z);
        let zs = ext(ir, m, OpKind::Zext, s, 4);
        let zt = ext(ir, m, OpKind::Zext, i[3], 4);
        let x = nary(ir, m, OpKind::Add, &[zs, zt]);
        let zx = ext(ir, m, OpKind::Zext, x, 8);
        nary(ir, m, OpKind::Add, &[zx, i[4]])
    }

    /// Nested extension sums are one root, joined by the pass and proved by the walk with the
    /// same normal form on both sides.
    #[test]
    fn nested_extension_sums_are_one_proved_root() {
        let ir = build_ir(&[1, 1, 1, 2, 8], &nested).0;
        let (m, ev) = csa_merge(&ir, &CsaCfg::default()).unwrap();
        assert_eq!((ev.roots.len(), ev.joined), (1, 2));
        let p = prove_macc(&ir, &m, &ev.roots);
        assert_eq!((p.walked, p.unproved.len()), (1, 0), "{p:?}");
        sc_synth::csa_merge::check_edits(&ir, &m, &ev.roots, &p.reached).unwrap();
    }

    /// An extension of a wide sum that does not fit costs the walk its bound only: it is proved
    /// as one variable, as before the bound existed.
    #[test]
    fn a_wide_sum_that_does_not_fit_is_one_variable_and_cheap() {
        let widths = [8u32; 70];
        let (ir, ..) = build_ir(&widths, &|ir, m, i| {
            let s = nary(ir, m, OpKind::Add, &i[..35]);
            let t = nary(ir, m, OpKind::Add, &i[35..]);
            let p = nary(ir, m, OpKind::Mul, &[s, t]);
            let z = ext(ir, m, OpKind::Zext, p, 40);
            let c = ext(ir, m, OpKind::Zext, i[0], 40);
            let d = ext(ir, m, OpKind::Zext, i[1], 40);
            nary(ir, m, OpKind::Add, &[z, c, d])
        });
        let (m, ev) = csa_merge(&ir, &CsaCfg::default()).unwrap();
        let p = prove_macc(&ir, &m, &ev.roots);
        assert_eq!(p.unproved.len(), 0, "{p:?}");
    }

    /// `zext(neg(zext(a))) + c + d` with `a` of 3 bits: the value is negative.
    fn negated(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let za = ext(ir, m, OpKind::Zext, i[0], 4);
        let n = nary(ir, m, OpKind::Neg, &[za]);
        let z = ext(ir, m, OpKind::Zext, n, 8);
        let t = nary(ir, m, OpKind::Add, &[z, i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2]])
    }

    /// `zext(zext(a) << 2) + c + d` with `a` of 4 bits at 5 bits: the shift overflows.
    fn shifted(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let za = ext(ir, m, OpKind::Zext, i[0], 5);
        let s = shl_const(ir, m, za, 5, 2);
        let z = ext(ir, m, OpKind::Zext, s, 8);
        let t = nary(ir, m, OpKind::Add, &[z, i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2]])
    }

    /// `sext(a * -1) + c + d` with `a` of 3 bits: the product reaches 4, above its range.
    fn product(ir: &mut WordIr, m: WModuleId, i: &[ValueId]) -> ValueId {
        let k = konst(ir, m, 3, 7);
        let p = nary(ir, m, OpKind::Mul, &[i[0], k]);
        let z = ext(ir, m, OpKind::Sext, p, 8);
        let t = nary(ir, m, OpKind::Add, &[z, i[1]]);
        nary(ir, m, OpKind::Add, &[t, i[2]])
    }

    fn cases() -> Vec<(&'static str, WordIr, CsaFault)> {
        vec![
            (
                "negated",
                build_ir(&[3, 8, 8], &negated).0,
                CsaFault::NegIntervalNotSwapped,
            ),
            (
                "shifted",
                build_ir(&[4, 8, 8], &shifted).0,
                CsaFault::ShlIntervalUnscaled,
            ),
            (
                "product",
                build_ir(&[3, 8, 8], &product).0,
                CsaFault::ProductCornersUnsorted,
            ),
            (
                "reaching",
                build_ir(&[3, 3, 8, 8], &reaching).0,
                CsaFault::BoundOffByOne,
            ),
            (
                "signed",
                build_ir(&[2, 2, 8], &signed).0,
                CsaFault::ConstOtherExtension,
            ),
            (
                "difference",
                build_ir(&[4, 4, 10, 10], &difference).0,
                CsaFault::LowerBoundIgnored,
            ),
        ]
    }

    /// The joined roots of the clean pass are proved by the walk alone, and the ops the join
    /// killed are ops that the walk reached.
    #[test]
    fn a_joined_extension_is_proved_by_the_walk() {
        let mut cases = cases();
        cases.retain(|c| c.0 == "reaching" || c.0 == "signed");
        cases.push(("fma", build_ir(&[4, 4, 10, 1], &fma).0, CsaFault::SignFlip));
        let want = [("reaching", 0), ("signed", 1), ("fma", 1)];
        for ((name, ir, _), (_, joined)) in cases.iter().zip(want) {
            let (m, ev) = csa_merge(ir, &CsaCfg::default()).unwrap();
            assert_eq!(ev.joined, joined, "{name}");
            let p = prove_macc(ir, &m, &ev.roots);
            assert_eq!(
                (p.walked, p.unproved.len()),
                (ev.roots.len() as u64, 0),
                "{name}: {p:?}"
            );
            sc_synth::csa_merge::check_edits(ir, &m, &ev.roots, &p.reached).unwrap();
        }
    }

    /// Each fault of the bound makes a join that the walk does not prove (it never refutes), so
    /// the root is excluded and rebuilt from the snapshot.
    #[test]
    fn a_join_on_a_wrong_bound_is_not_proved() {
        for (name, ir, fault) in cases() {
            let cfg = CsaCfg {
                fault: Some(fault),
                ..CsaCfg::default()
            };
            let (m, ev) = csa_merge(&ir, &cfg).unwrap();
            assert_eq!(ev.joined, 1, "{name}: {fault:?} must join");
            let p = prove_macc(&ir, &m, &ev.roots);
            assert_eq!(
                (p.walked, p.unproved.len()),
                (0, 1),
                "{name}: {fault:?}: {p:?}"
            );
        }
    }

    /// Through the golden side: the clean merge is proved, the faulted one is excluded.
    #[test]
    fn the_golden_side_counts_the_joined_roots() {
        let design = Db::new().snapshot().design;
        let run = |ir: &WordIr, fault: Option<CsaFault>| {
            let mut opts = LowerOpts::for_golden(
                sc_synth::DatapathKnobs::default(),
                false,
                match_lib(),
                TreeProof::default(),
            );
            opts.csa_fault = fault;
            sc_synth::golden_bit(
                ir,
                &design,
                (sky130(), match_lib()),
                &opts,
                (sc_synth::GoldMode::Held, sc_synth::golden_word::Undef::Fill),
                &Job::default(),
                None,
            )
            .unwrap_or_else(|d| panic!("{d:#?}"))
        };
        let ir = build_ir(&[4, 4, 10, 1], &fma).0;
        let g = run(&ir, None);
        assert_eq!((g.trees.macc_proved_walk, g.trees.macc_excluded), (1, 0));
        let (_, ir, fault) =
            cases().remove(cases().iter().position(|c| c.0 == "reaching").unwrap());
        let g = run(&ir, Some(fault));
        assert_eq!((g.trees.macc_proved_walk, g.trees.macc_excluded), (0, 1));
    }
}

/// The golden side lowers a `macc` of plain terms with `log_trees` as a counter tree with its
/// log, so the tree is proved (a `macc` that came from `csa_merge` is the only plain tree the
/// golden side meets). Without the log the tree would be unproved and shared with the netlist.
#[test]
fn a_plain_macc_is_logged_for_its_tree_proof() {
    use sc_synth::lower::prove::{Verdict, prove_tree};
    let (ir, ..) = build_ir(&[8, 8, 8], &|ir, m, i| nary(ir, m, OpKind::Add, i));
    let m = merged(&ir);
    let opts = LowerOpts {
        tree_proof: Some(TreeProof::default()),
        ..LowerOpts::default()
    };
    let l = lower(&m, sky130(), match_lib(), &opts).unwrap();
    assert_eq!(l.tree_log.len(), 1);
    let v = prove_tree(
        &m,
        &l.bit,
        &l.tree_log[0],
        TreeProof::default(),
        &Job::default(),
    );
    assert_eq!(v, Verdict::Proved);
    // Without `log_trees` nothing is logged.
    let l = lower(&m, sky130(), match_lib(), &LowerOpts::default()).unwrap();
    assert!(l.tree_log.is_empty());
}
