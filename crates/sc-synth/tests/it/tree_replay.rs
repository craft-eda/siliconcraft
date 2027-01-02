//! Why this file is Rust: the golden side of `synth.check` reads the record of the pass
//! `tree_arrival` (`lower::replay`), a library step with no text form: it needs the region
//! table and the record of a design that the netlist side made.
//!
//! The netlist side here is the stage `lower` and the Bit IR half of the pass: `csa_merge` (and
//! `legalize_booth` with its record), the lowering with the regions, then `tree_arrival` with an
//! operand that arrives late, whose plans go into the record of a design. The golden side reads
//! that design. For a sum of plain rows, a product of two sign extensions written as Booth rows
//! and an unsigned product with an addend (each with its last addend late), the plan is built (`plan_replayed`), proved where the
//! proof reads it, and every gate of the rebuilt tree of the netlist side has the function of a
//! node of the golden side (with no record it does not). Each fault of the record is refused by
//! the shape check (`SYN1735`) or built and not proved (`SYN1736`), and the comparison of the
//! correct netlist side with that golden side is never a difference.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_bit::{BModuleId, BitIr, name_key};
use sc_check::{CheckOpts, OutStatus, Patterns, check_comb, comb_cut, pair, simulate};
use sc_db::Db;
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget};
use sc_synth::booth_prove::golden_booth;
use sc_synth::host::WordText;
use sc_synth::lower::prove::TreeProof;
use sc_synth::tdm::CounterModel;
use sc_synth::tops::Tops;
use sc_synth::tree_arrival::{TreeFaults, TreeModel, plan_trees, rebuild_trees, sum_sites};
use sc_synth::{
    BoothCfg, BoothMode, BoothRecord, CsaCfg, DatapathKnobs, Fs, GoldMode, GoldenBit, GoldenHooks,
    LowerOpts, TreeRecord, TreeRecordFault, csa_merge, golden_bit_with, lower,
};
use sc_word::WordIr;

use crate::common::fixture::{libs, match_lib};

/// Eight rows of six bits, added by a chain of two-operand adds.
const ROWS: &str = "sc.word 1
module \"top\" {
  %0 = input \"a0\" : i6
  %1 = input \"a1\" : i6
  %2 = input \"a2\" : i6
  %3 = input \"a3\" : i6
  %4 = input \"a4\" : i6
  %5 = input \"a5\" : i6
  %6 = input \"a6\" : i6
  %7 = input \"a7\" : i6
  %8 = add %0, %1 : i6
  %9 = add %8, %2 : i6
  %10 = add %9, %3 : i6
  %11 = add %10, %4 : i6
  %12 = add %11, %5 : i6
  %13 = add %12, %6 : i6
  %14 = add %13, %7 : i6
  output \"y\" %14
}
";

/// A product of two sign extensions of six bits plus an addend, in twelve bits.
const SIGNED: &str = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i6
  %1 = input \"b\" : i6
  %2 = input \"c\" : i12
  %3 = sext %0 : i12
  %4 = sext %1 : i12
  %5 = mul %3, %4 : i12
  %6 = add %5, %2 : i12
  output \"y\" %6
}
";

/// An unsigned product of eight bits plus an addend: the AND rows.
const UNSIGNED: &str = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i8
  %1 = input \"b\" : i8
  %2 = input \"c\" : i8
  %3 = mul %0, %1 : i8
  %4 = add %3, %2 : i8
  output \"y\" %4
}
";

fn read(text: &str) -> WordIr {
    WordText::read(text, "t.sw")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .ir
}

fn booth_record() -> BoothRecord {
    BoothRecord::of_cfg(&BoothCfg {
        mode: BoothMode::Always,
        ..BoothCfg::default()
    })
}

/// What the netlist side made: its Bit IR after the rebuild, the rebuilt `Sum` region and the
/// design with the regions, the record `tree_arrival` and, with Booth rows, the record of
/// `legalize_booth` in `Tops`.
struct Netlist {
    bit: BitIr,
    region: sc_core::id::DpRegionId,
    db: Db,
}

/// The stage `lower` and the pass `tree_arrival` on `pre`, with the operand of the last addend
/// (the plain addend after a product) 0.5 ns late.
fn netlist_side(pre: &WordIr, booth: bool) -> Netlist {
    netlist_side_with(pre, booth, &|_| {}, TreeFaults::default())
}

/// [`netlist_side`] with `edit` applied to the lowered Bit IR before the pass (what logic
/// optimisation may do to the role literals of a region) and the faults `faults` of the pass.
fn netlist_side_with(
    pre: &WordIr,
    booth: bool,
    edit: &dyn Fn(&mut BitIr),
    faults: TreeFaults,
) -> Netlist {
    let (merged, _) = csa_merge(pre, &CsaCfg::default()).unwrap();
    let word = if booth {
        golden_booth(&merged, &booth_record(), &BTreeSet::new(), None)
            .unwrap()
            .rewritten
            .unwrap()
            .0
    } else {
        merged
    };
    let opts = LowerOpts {
        arith_regions: Some(0),
        ..LowerOpts::default()
    };
    let mut l = lower(&word, libs(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    edit(&mut l.bit);
    let mut db = Db::new();
    let mut t = db.begin();
    for (k, (name, rec)) in l.regions.iter().enumerate() {
        let id = t.add_dp_region_with(name, *rec);
        if let Some(a) = l.region_addends.get(k).filter(|a| !a.is_empty()) {
            t.set_dp_addends(id, a.clone()).unwrap();
        }
    }
    let _ = t.commit("regions");
    let regions = db.snapshot().design.dp_regions.clone();
    let (sites, skipped) = sum_sites(&l.bit, &regions).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(sites.len(), 1);
    let late: BTreeSet<u32> = sites[0]
        .a
        .last()
        .unwrap()
        .iter()
        .map(|l| l.node().raw())
        .collect();
    let arrive: Vec<BTreeMap<u32, Fs>> = sites
        .iter()
        .map(|s| {
            s.operands()
                .iter()
                .map(|l| {
                    let n = l.node().raw();
                    (n, if late.contains(&n) { 500_000 } else { 0 })
                })
                .collect()
        })
        .collect();
    let model = TreeModel {
        counters: CounterModel::from_lib(match_lib()).unwrap(),
        and: 40_000,
    };
    let plans = plan_trees(&l.bit, &sites, &arrive, &model, faults).unwrap();
    let mut ir = l.bit.clone();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(100_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 3,
    };
    let job = Job::default();
    let done = rebuild_trees(&mut ir, &sites, &plans, 9, Some((&opts, &job)), faults).unwrap();
    assert_eq!(done.rebuilt, [0], "the late operand makes the plan earlier");
    let mut t = db.begin();
    t.set_extension(Arc::new(TreeRecord::of(&done.plans)))
        .unwrap();
    if booth {
        t.set_extension(Arc::new(Tops::new(&[]).with_booth(booth_record())))
            .unwrap();
    }
    let _ = t.commit("records");
    Netlist {
        bit: ir,
        region: sites[0].region,
        db,
    }
}

/// The golden side of `pre` for the design of `n`, with the fault `record` of the record.
fn golden(pre: &WordIr, n: &Netlist, record: Option<TreeRecordFault>) -> GoldenBit {
    let design = n.db.snapshot().design;
    golden_bit_with(
        pre,
        &design,
        (libs(), match_lib()),
        &LowerOpts::for_golden(DatapathKnobs::default(), TreeProof::default()),
        (
            GoldMode::Held,
            GoldenHooks {
                booth: None,
                record,
            },
        ),
        &Job::default(),
        None,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The golden side of `pre` with no record of `tree_arrival`: the Dadda trees.
fn golden_without_record(pre: &WordIr, booth: bool) -> GoldenBit {
    let mut db = Db::new();
    if booth {
        let mut t = db.begin();
        t.set_extension(Arc::new(Tops::new(&[]).with_booth(booth_record())))
            .unwrap();
        let _ = t.commit("records");
    }
    let design = db.snapshot().design;
    golden_bit_with(
        pre,
        &design,
        (libs(), match_lib()),
        &LowerOpts::for_golden(DatapathKnobs::default(), TreeProof::default()),
        (GoldMode::Held, GoldenHooks::default()),
        &Job::default(),
        None,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"))
}

fn top(bit: &BitIr) -> BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == "top")
        .unwrap()
}

/// The function of every live node of `top` on four words of patterns that each input bit draws
/// from its name, with the polarity fixed (the first pattern is 0), so a node and its complement
/// have one signature.
fn signatures(bit: &BitIr) -> BTreeMap<u32, [u64; 4]> {
    let m = top(bit);
    let cut = comb_cut(bit, m);
    let key = name_key(bit, m);
    let mut rows = Vec::new();
    for (p, _) in &cut.inputs {
        let name = key(p).unwrap();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in name.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        for w in 0..4u64 {
            let mut x = h ^ w.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            x ^= x >> 31;
            x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
            x ^= x >> 29;
            rows.push(x);
        }
    }
    let pats = Patterns::from_rows(4, rows).unwrap();
    let vals = simulate(bit, m, &cut, &pats).unwrap();
    let mut out = BTreeMap::new();
    for n in bit.nodes_of(m) {
        if let Some(w) = vals.node(n) {
            let flip = w[0] & 1 == 1;
            let s = [w[0], w[1], w[2], w[3]].map(|x| if flip { !x } else { x });
            out.insert(n.raw(), s);
        }
    }
    out
}

/// The gates of the rebuilt tree of the netlist side (its `Sum` region: the partial products and
/// every inner point, sum and carry of its counters) whose function no node of `golden` has.
fn missing(n: &Netlist, golden: &BitIr) -> usize {
    let have: BTreeSet<[u64; 4]> = signatures(golden).into_values().collect();
    let net = signatures(&n.bit);
    let m = top(&n.bit);
    let gates: Vec<u32> = n
        .bit
        .nodes_of(m)
        .into_iter()
        .filter(|g| n.bit.node_dp_region(*g) == Some(n.region))
        .map(sc_bit::NodeId::raw)
        .collect();
    assert!(gates.len() > 10, "{}", gates.len());
    gates
        .iter()
        .filter(|g| net.get(g).is_some_and(|s| !have.contains(s)))
        .count()
}

/// The statuses of the outputs of the golden side against the netlist side.
fn statuses(golden: &BitIr, netlist: &BitIr) -> Vec<OutStatus> {
    let (ma, mb) = (top(golden), top(netlist));
    let (ka, kb) = (name_key(golden, ma), name_key(netlist, mb));
    let pairs = pair(&comb_cut(golden, ma), &comb_cut(netlist, mb), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(200_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    check_comb(
        (golden, ma),
        (netlist, mb),
        &pairs,
        &opts,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
    .outputs
    .into_iter()
    .map(|o| o.1)
    .collect()
}

fn codes(g: &GoldenBit) -> Vec<&str> {
    g.notes.iter().map(|d| d.code().as_str()).collect()
}

/// The three sums: the text, whether the product is written as Booth rows, and whether the
/// proof of the tree reads it (a sum of plain terms) or it stays out of scope with its counters
/// proved against its matrix (a product of AND rows).
fn cases() -> [(&'static str, &'static str, bool, bool); 3] {
    [
        ("eight rows", ROWS, false, true),
        ("Booth rows", SIGNED, true, true),
        ("AND rows", UNSIGNED, false, false),
    ]
}

/// The plan of each sum is built on the golden side and proved, and every gate of the rebuilt
/// tree has the function of a golden node; with no record the Dadda tree of the golden side
/// lacks some of them. Mutation: `take_plan` giving `None` fails `plan_replayed` and the shared
/// points.
#[test]
fn the_golden_side_builds_the_tree_of_the_plan_and_shares_its_points() {
    for (name, text, booth, plain) in cases() {
        let pre = read(text);
        let n = netlist_side(&pre, booth);
        let g = golden(&pre, &n, None);
        assert_eq!(g.trees.plan_replayed, 1, "{name}: {:?}", g.notes);
        assert_eq!(
            (g.trees.plan_refused, g.trees.plan_unproved, g.trees.chained),
            (0, 0, 0),
            "{name}: {:?}",
            g.notes
        );
        if plain {
            assert_eq!((g.trees.proved, g.trees.out_of_scope), (1, 0), "{name}");
        } else {
            assert_eq!((g.trees.proved, g.trees.out_of_scope), (0, 1), "{name}");
        }
        assert!(
            !codes(&g).iter().any(|c| *c == "SYN1735" || *c == "SYN1736"),
            "{name}: {:?}",
            g.notes
        );
        assert_eq!(
            missing(&n, &g.bit),
            0,
            "{name}: a gate of the tree is not shared"
        );
        let dadda = golden_without_record(&pre, booth);
        assert_eq!(dadda.trees.plan_replayed, 0);
        assert!(
            missing(&n, &dadda.bit) > 0,
            "{name}: the Dadda tree has every point of the plan"
        );
        let s = statuses(&g.bit, &n.bit);
        assert!(
            s.iter().all(|o| matches!(o, OutStatus::Equal)),
            "{name}: {s:?}"
        );
    }
}

/// Each fault of the record is refused by the shape check (`SYN1735`, the sum is the Dadda tree)
/// or, with the check left out, built and not proved (`SYN1736`, the sum is chained); the
/// correct netlist side never differs from that golden side. Mutation: the column test of
/// `TreePlan::fit` left out lets `SwapColumns` be built, and the proof then refuses it, so
/// `plan_refused` fails.
#[test]
fn a_faulted_record_is_refused_or_not_proved_and_never_differs() {
    for (name, text, booth, _) in cases() {
        let pre = read(text);
        let n = netlist_side(&pre, booth);
        for fault in [
            TreeRecordFault::SwapColumns,
            TreeRecordFault::DropCounter,
            TreeRecordFault::WrongRow,
            TreeRecordFault::HeightOffByOne,
        ] {
            let g = golden(&pre, &n, Some(fault));
            assert_eq!(
                (
                    g.trees.plan_replayed,
                    g.trees.plan_refused,
                    g.trees.plan_unproved
                ),
                (0, 1, 0),
                "{name} {fault:?}: {:?}",
                g.notes
            );
            let c = codes(&g);
            assert_eq!(
                c.iter().filter(|c| **c == "SYN1735").count(),
                1,
                "{name} {fault:?}: {:?}",
                g.notes
            );
            let s = statuses(&g.bit, &n.bit);
            assert!(
                s.iter().all(|o| !matches!(o, OutStatus::Differs(_))),
                "{name} {fault:?}: {s:?}"
            );
        }
        let g = golden(&pre, &n, Some(TreeRecordFault::SwapColumnsUnchecked));
        assert_eq!(
            (
                g.trees.plan_replayed,
                g.trees.plan_refused,
                g.trees.plan_unproved,
                g.trees.chained
            ),
            (0, 0, 1, 1),
            "{name}: {:?}",
            g.notes
        );
        let c = codes(&g);
        assert_eq!(
            c.iter().filter(|c| **c == "SYN1736").count(),
            1,
            "{name}: {:?}",
            g.notes
        );
        assert!(!c.contains(&"SYN1735"), "{name}: {:?}", g.notes);
        assert!(
            g.notes
                .iter()
                .any(|d| d.code().as_str() == "SYN1736" && d.message.contains("the plan of region")),
            "{name}: {:?}",
            g.notes
        );
        let s = statuses(&g.bit, &n.bit);
        assert!(
            s.iter().all(|o| !matches!(o, OutStatus::Differs(_))),
            "{name}: {s:?}"
        );
    }
}

/// The literal of the input bit `name[bit]` of `top`.
fn input(bit: &BitIr, name: &str, i: u32) -> sc_bit::Lit {
    let m = top(bit);
    let cut = comb_cut(bit, m);
    let key = name_key(bit, m);
    let want = format!("{name}[{i}]");
    cut.inputs
        .iter()
        .find(|(p, _)| key(p).as_deref() == Some(want.as_str()))
        .map_or_else(|| panic!("no input {want}"), |(_, l)| *l)
}

/// A role literal of the rebuilt region that is a constant on the netlist side only (a bit of a
/// plain row tied to 0), or two factor bits that are one signal in complement there (their
/// partial product is the constant 0 there): the plan numbers the structural matrix, whose
/// heights do not depend on those values, so it fits the golden matrix, where they are signals,
/// and is built and proved. With the pass on the placement of the lowering (`folded_matrix`)
/// the constant is dropped from its column on the netlist side only and the plan does not fit
/// (`SYN1735`): the regression of a plan that counts the values of the literals.
#[test]
fn a_literal_that_is_constant_on_the_netlist_side_only_keeps_the_plan() {
    type Edit = fn(&mut BitIr);
    let tie: Edit = |bit| {
        let a = input(bit, "a0", 0);
        bit.replace_uses(a, sc_bit::Lit::FALSE).unwrap();
    };
    let opposite: Edit = |bit| {
        let (a, b) = (input(bit, "a", 0), input(bit, "b", 0));
        bit.replace_uses(b, a.not()).unwrap();
    };
    for (name, text, edit, plain) in [
        ("a plain bit tied to 0", ROWS, tie, true),
        ("two factor bits in complement", UNSIGNED, opposite, false),
    ] {
        let pre = read(text);
        let n = netlist_side_with(&pre, false, &edit, TreeFaults::default());
        let g = golden(&pre, &n, None);
        assert_eq!(
            (
                g.trees.plan_replayed,
                g.trees.plan_refused,
                g.trees.plan_unproved
            ),
            (1, 0, 0),
            "{name}: {:?}",
            g.notes
        );
        if plain {
            assert_eq!((g.trees.proved, g.trees.out_of_scope), (1, 0), "{name}");
        } else {
            assert_eq!((g.trees.proved, g.trees.out_of_scope), (0, 1), "{name}");
        }
        assert!(codes(&g).is_empty(), "{name}: {:?}", g.notes);
        let folded = netlist_side_with(
            &pre,
            false,
            &edit,
            TreeFaults {
                folded_matrix: true,
                ..TreeFaults::default()
            },
        );
        let g = golden(&pre, &folded, None);
        assert_eq!(
            (g.trees.plan_replayed, g.trees.plan_refused),
            (0, 1),
            "{name}: {:?}",
            g.notes
        );
        assert!(
            g.notes
                .iter()
                .any(|d| d.code().as_str() == "SYN1735" && d.message.contains("column 0 has")),
            "{name}: {:?}",
            g.notes
        );
    }
}
