//! Why this file is Rust: exhaustive and SAT sweeps against the adder form and injected faults of the checks.
//!
//! The lowering of increment, decrement and negation as a prefix scan and an xor
//! (`LowerOpts::scans`): exhaustive against the reference evaluator at widths 1 to 6, proved
//! equal to the adder form by SAT at 8, 16, 32 and 64, the arithmetic mark kept, and two
//! injected faults that the checks must find.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::len_zero,
    reason = "tests"
)]

use std::sync::{Arc, OnceLock};

use sc_bit::{BModuleId, BitIr, name_key};
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_db::{Db, LibSet, LoadedLib};
use sc_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_sat::{BatSolver, Budget};
use sc_synth::lower::check::self_check;
use sc_synth::lower::scan::ScanFault;
use sc_synth::{DontUse, LowerOpts, Lowered, MatchLib, lower};
use sc_word::{Bits, OpKind, OpSpec, ValueId, WModuleId, WordIr};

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

fn value(ir: &WordIr, op: sc_word::OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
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

/// `top` with the input `x` and one output for each form of the scan family.
fn module(width: u32) -> (WordIr, ValueId, Vec<(&'static str, ValueId)>) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let op = ir
        .add_op(m, OpSpec::Input { name: "x", width }, None, None)
        .unwrap();
    let x = value(&ir, op);
    let ones = konst(&mut ir, m, width, u64::MAX >> (64 - width));
    let one = konst(&mut ir, m, width, 1);
    let zero = konst(&mut ir, m, width, 0);
    let outs = vec![
        ("inc", nary(&mut ir, m, OpKind::Add, &[x, one])),
        ("inc2", nary(&mut ir, m, OpKind::Sub, &[x, ones])),
        ("dec", nary(&mut ir, m, OpKind::Sub, &[x, one])),
        ("dec2", nary(&mut ir, m, OpKind::Add, &[ones, x])),
        ("neg", nary(&mut ir, m, OpKind::Neg, &[x])),
        ("neg2", nary(&mut ir, m, OpKind::Sub, &[zero, x])),
    ];
    for (name, v) in &outs {
        ir.add_op(m, OpSpec::Output { name, value: *v }, None, None)
            .unwrap();
    }
    (ir, x, outs)
}

fn opts(scans: bool, fault: ScanFault) -> LowerOpts {
    LowerOpts {
        scans,
        scan_fault: fault,
        ..LowerOpts::default()
    }
}

fn lowered(ir: &WordIr, o: &LowerOpts) -> Lowered {
    lower(ir, sky130(), match_lib(), o).unwrap_or_else(|d| panic!("{d:#?}"))
}

fn top(bit: &BitIr) -> BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == "top")
        .unwrap()
}

/// The outputs of `a` against `b` by SAT; the statuses of every output.
fn compare(a: &Lowered, b: &Lowered) -> Vec<OutStatus> {
    let (ma, mb) = (top(&a.bit), top(&b.bit));
    let (ka, kb) = (name_key(&a.bit, ma), name_key(&b.bit, mb));
    let pairs = pair(&comb_cut(&a.bit, ma), &comb_cut(&b.bit, mb), &ka, &kb).unwrap();
    let o = CheckOpts {
        sim_words: 8,
        budget: Budget::conflicts(2_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = BatSolver::new();
    let report = check_comb(
        (&a.bit, ma),
        (&b.bit, mb),
        &pairs,
        &o,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    report.outputs.into_iter().map(|(_, s)| s).collect()
}

#[test]
fn exhaustive_widths_1_to_6_against_the_evaluator() {
    for width in 1..=6u32 {
        let (ir, _, _) = module(width);
        let l = lowered(&ir, &opts(true, ScanFault::None));
        // 4096 patterns cover every value of x at every width up to 6, and the self-check
        // compares every output against `sc_word::ParallelEvaluator`.
        let found = self_check(&ir, &l, 64, 11).unwrap();
        assert!(found.is_empty(), "width {width}: {found:#?}");
        // The scan form is really used: it is not the adder form.
        let adder = lowered(&ir, &opts(false, ScanFault::None));
        if width > 2 {
            assert_ne!(l.bit.node_count(), adder.bit.node_count(), "width {width}");
        }
    }
}

#[test]
fn scan_form_equals_adder_form_by_sat_at_8_16_32_64() {
    for width in [8u32, 16, 32, 64] {
        let (ir, _, _) = module(width);
        let scan = lowered(&ir, &opts(true, ScanFault::None));
        let adder = lowered(&ir, &opts(false, ScanFault::None));
        let st = compare(&scan, &adder);
        assert_eq!(st.len(), 6 * width as usize, "width {width}");
        assert!(st.iter().all(|s| *s == OutStatus::Equal), "width {width}");
    }
}

#[test]
fn a_wrong_prefix_operator_is_found() {
    let (ir, _, _) = module(8);
    let bad = lowered(&ir, &opts(true, ScanFault::WrongOperator));
    let adder = lowered(&ir, &opts(false, ScanFault::None));
    assert!(
        compare(&bad, &adder)
            .iter()
            .any(|s| matches!(s, OutStatus::Differs(_)))
    );
    let found = self_check(&ir, &bad, 8, 3).unwrap();
    assert!(found.len() > 0, "the self-check sees the fault");
}

#[test]
fn a_wrong_xor_is_found() {
    let (ir, _, _) = module(8);
    let bad = lowered(&ir, &opts(true, ScanFault::WrongXor));
    let adder = lowered(&ir, &opts(false, ScanFault::None));
    assert!(
        compare(&bad, &adder)
            .iter()
            .any(|s| matches!(s, OutStatus::Differs(_)))
    );
    let found = self_check(&ir, &bad, 8, 3).unwrap();
    assert!(found.len() > 0, "the self-check sees the fault");
}

#[test]
fn the_arithmetic_mark_is_kept() {
    let (ir, _, _) = module(8);
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..8 {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    let mut regions = Vec::new();
    for scans in [false, true] {
        let o = LowerOpts {
            arith_regions: Some(db.snapshot().design.dp_regions.len()),
            ..opts(scans, ScanFault::None)
        };
        let l = lowered(&ir, &o);
        regions.push(
            l.regions
                .iter()
                .map(|(n, r)| (n.clone(), r.kind, r.width))
                .collect::<Vec<_>>(),
        );
    }
    // Every scan is one Add region of its width. The scan form shares the gates of equal
    // results (`x + 1` and `x - -1`), so it opens one region for each distinct result: the
    // increment, and the negation with the decrement, which is its complement.
    assert!(regions[0].len() >= 3);
    assert_eq!(regions[1].len(), 2, "{:?}", regions[1]);
    assert!(
        regions[1]
            .iter()
            .all(|(_, k, w)| *k == sc_db::ArithKind::Add && *w == 8)
    );
}

/// The module of one op of the family on `x` of `width` bits.
fn single(width: u32, form: &str) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let op = ir
        .add_op(m, OpSpec::Input { name: "x", width }, None, None)
        .unwrap();
    let x = value(&ir, op);
    let one = konst(&mut ir, m, width, 1);
    let y = match form {
        "inc" => nary(&mut ir, m, OpKind::Add, &[x, one]),
        "dec" => nary(&mut ir, m, OpKind::Sub, &[x, one]),
        _ => nary(&mut ir, m, OpKind::Neg, &[x]),
    };
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    ir
}

#[test]
fn the_scan_form_never_makes_more_gates_than_the_adder_form() {
    for width in [8u32, 16, 32] {
        let count = |form: &str, scans: bool| {
            let l = lowered(&single(width, form), &opts(scans, ScanFault::None));
            l.bit.node_count()
        };
        // Never more gates than the adder form: the engine folds the constants of the adder
        // form to the same AND scan for an increment, and the OR scan of a decrement and a
        // negation has no propagate terms.
        for form in ["inc", "dec", "neg"] {
            assert!(count(form, true) <= count(form, false), "{form} at {width}");
        }
        assert!(count("neg", true) < count("neg", false), "neg at {width}");
    }
}
