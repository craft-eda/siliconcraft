//! Why this file is Rust: the tests here are about the Bit IR half of the pass `tree_arrival`
//! (`sc_synth::tree_arrival`): the sites read from the records, the function of every rebuilt
//! sum for every form of addend the lowering writes (proved against the Bit IR as lowered by the
//! sweep of `sc-check`, which does not rest on the check of the rebuild), the same Bit IR at 1
//! and 8 threads, and the final adder region that the choice of the adder architecture finds
//! afterwards. The trial map and the times are the pass's, whose cases are `sc-opt`
//! `tests/passes/tree_arrival/`.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "tests on small widths"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_bit::{BModuleId, BitIr, name_key};
use sc_check::{CheckOpts, check_comb, comb_cut, pair};
use sc_core::id::DpRegionId;
use sc_db::{ArithKind, Db, DpRegionTable};
use sc_kernel::{Job, run_at};
use sc_sat::{BatSolver, Budget};
use sc_synth::datapath::adder_sites;
use sc_synth::host::WordText;
use sc_synth::tdm::CounterModel;
use sc_synth::tree_arrival::{
    TreeFaults, TreeModel, TreeSkip, plan_trees, rebuild_trees, sum_sites,
};
use sc_synth::{Fs, LowerOpts, lower};

use crate::common::fixture::{libs, match_lib};

/// The Bit IR of `text` lowered with the arithmetic marks, and the region table with the records
/// and the addends of the lowering.
fn lowered(text: &str) -> (BitIr, DpRegionTable) {
    let w = WordText::read(text, "t.sw").unwrap_or_else(|d| panic!("{d:#?}"));
    let opts = LowerOpts {
        arith_regions: Some(0),
        ..LowerOpts::default()
    };
    let l = lower(&w.ir, libs(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let mut db = Db::new();
    let mut t = db.begin();
    for (k, (name, rec)) in l.regions.iter().enumerate() {
        let id = t.add_dp_region_with(name, *rec);
        if let Some(a) = l.region_addends.get(k).filter(|a| !a.is_empty()) {
            t.set_dp_addends(id, a.clone()).unwrap();
        }
    }
    let _ = t.commit("regions");
    (l.bit, db.snapshot().design.dp_regions.clone())
}

fn top(bit: &BitIr) -> BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == "top")
        .unwrap()
}

/// Whether the two Bit IRs give the same outputs: the sweep of `sc-check`, ports paired by name.
fn same(a: &BitIr, b: &BitIr) -> bool {
    let (ma, mb) = (top(a), top(b));
    let pairs = pair(
        &comb_cut(a, ma),
        &comb_cut(b, mb),
        &name_key(a, ma),
        &name_key(b, mb),
    )
    .unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(1_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    check_comb(
        (a, ma),
        (b, mb),
        &pairs,
        &opts,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
    .all_equal()
}

/// A module `top` with the inputs `a`, `b`, `c`, `d` of `w` bits, the ops `body` (which start at
/// `%4` and may read `%0` to `%3`) and the output `y` of the last op.
fn module(w: u32, body: &[&str]) -> String {
    let mut s = format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"a\" : i{w}\n  %1 = input \"b\" : i{w}\n  %2 = input \"c\" : i{w}\n  %3 = input \"d\" : i{w}\n"
    );
    for (k, op) in body.iter().enumerate() {
        let _ = writeln!(s, "  %{} = {op}", k + 4);
    }
    let _ = writeln!(s, "  output \"y\" %{}\n}}", body.len() + 3);
    s
}

/// Every form of addend the lowering writes into a record: plain rows with shifts, signs and
/// extensions, unsigned products, products of sign extensions, a product by a constant, a lone
/// `mul` and an `add` of three operands.
fn shapes() -> Vec<(&'static str, String)> {
    vec![
        (
            "plain rows",
            module(5, &["macc add %0, add %1, add %2, add %3 : i5"]),
        ),
        (
            "shifts and a subtraction",
            module(4, &["macc add %0 shl 1, add %1 shl 2, sub %2, add %3 : i4"]),
        ),
        (
            "extensions",
            module(
                3,
                &["macc add %0 sext, add %1 zext, add %2 sext, add %3 zext : i6"],
            ),
        ),
        (
            "a product and an addend",
            module(4, &["macc add %0 mul %1, add %2 : i4"]),
        ),
        (
            "a product of two sign extensions",
            module(3, &["macc add %0 mul %1 sext, add %2 sext, sub %3 zext : i6"]),
        ),
        (
            "a subtracted product with a shift",
            module(4, &["macc add %0 shl 1, sub %1 mul %2, add %3 : i4"]),
        ),
        (
            "a product by a constant",
            module(4, &["const 0xb : i4", "macc add %0 mul %4, add %1 : i4"]),
        ),
        ("a lone product", module(4, &["mul %0, %1 : i4"])),
        (
            "a lone product of two sign extensions",
            module(3, &["sext %0 : i6", "sext %1 : i6", "mul %4, %5 : i6"]),
        ),
        ("an add of three operands", module(4, &["add %0, %1, %2 : i4"])),
    ]
}

/// The arrival of every operand node of a site: a spread that differs by node, so the plans are
/// not the Dadda tree.
fn spread(sites: &[sc_synth::tree_arrival::SumSite]) -> Vec<BTreeMap<u32, Fs>> {
    sites
        .iter()
        .map(|s| {
            s.operands()
                .iter()
                .map(|l| (l.node().raw(), Fs::from(l.node().raw() % 7) * 150_000))
                .collect()
        })
        .collect()
}

fn model() -> TreeModel {
    TreeModel {
        counters: CounterModel::from_lib(match_lib()).unwrap(),
        and: 40_000,
    }
}

/// The whole rebuild of `bit`: sites, plans, rebuild with the check.
fn rebuild(
    bit: &BitIr,
    regions: &DpRegionTable,
    faults: TreeFaults,
) -> (BitIr, sc_synth::tree_arrival::TreeRebuilt) {
    let (sites, _) = sum_sites(bit, regions).unwrap();
    let plans = plan_trees(bit, &sites, &spread(&sites), &model(), faults).unwrap();
    let mut ir = bit.clone();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(100_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 3,
    };
    let job = Job::default();
    let done = rebuild_trees(&mut ir, &sites, &plans, 9, Some((&opts, &job)), faults)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    (ir, done)
}

/// Every form of addend is a site, is rebuilt, keeps the function of the lowered Bit IR (proved
/// by the sweep, not by the check of the rebuild) and leaves a Bit IR that the verifier takes.
/// Mutation: the rows of a product of sign extensions placed as unsigned rows, or the sign of a
/// subtracted addend dropped, make a region differ (`SYN1415`).
#[test]
fn every_form_of_addend_is_rebuilt_with_the_function_it_had() {
    for (name, text) in shapes() {
        let (bit, regions) = lowered(&text);
        let (sites, skipped) = sum_sites(&bit, &regions).unwrap();
        assert!(skipped.is_empty(), "{name}: {skipped:?}");
        assert_eq!(sites.len(), 1, "{name}");
        let (ir, done) = rebuild(&bit, &regions, TreeFaults::default());
        assert_eq!(done.rebuilt, [0], "{name}");
        assert_eq!(done.checked, 1, "{name}");
        assert!(done.open.is_empty(), "{name}");
        assert!(same(&bit, &ir), "{name}: the rebuilt sum differs");
        assert!(
            sc_bit::verify(&ir, &regions).diags.is_empty(),
            "{name}: {:?}",
            sc_bit::verify(&ir, &regions).diags
        );
    }
}

/// A fault that breaks the counters is found by the check of the rebuild (`SYN1415`), before any
/// edit is spliced in. Mutation: the check removed lets the faults through.
#[test]
fn a_wrong_counter_is_refused_by_the_check() {
    let (bit, regions) = lowered(&module(4, &["macc add %0, add %1, add %2, add %3 : i4"]));
    for faults in [
        TreeFaults {
            swap_sum_carry: true,
            ..TreeFaults::default()
        },
        TreeFaults {
            drop_counter: true,
            ..TreeFaults::default()
        },
    ] {
        let (sites, _) = sum_sites(&bit, &regions).unwrap();
        let plans = plan_trees(&bit, &sites, &spread(&sites), &model(), faults).unwrap();
        let mut ir = bit.clone();
        let opts = CheckOpts {
            sim_words: 4,
            budget: Budget::conflicts(100_000),
            escalation: 0,
            members: 1,
            local: false,
            seed: 3,
        };
        let job = Job::default();
        let e = rebuild_trees(&mut ir, &sites, &plans, 9, Some((&opts, &job)), faults)
            .unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1415", "{faults:?}: {e:?}");
        assert!(e.message.contains("differs from the region it replaces"), "{e:?}");
    }
}

/// The final adder of a rebuilt tree is an adder site of the choice that follows, with operands
/// of the width of the sum; with its roles left as they were (the fault `stale_roles`) it is
/// not, because its roles name removed gates.
#[test]
fn the_adder_choice_finds_the_final_adder_of_a_rebuilt_tree() {
    let (bit, regions) = lowered(&module(4, &["macc add %0 mul %1, add %2 : i4"]));
    let is_add = |r: DpRegionId| regions.record(r).is_some_and(|x| x.kind == ArithKind::Add);
    let (before, _) = adder_sites(&bit, &is_add);
    assert_eq!(before.len(), 1);
    let (ir, _) = rebuild(&bit, &regions, TreeFaults::default());
    let (after, skipped) = adder_sites(&ir, &is_add);
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].region, before[0].region);
    assert_eq!(after[0].a.len(), 4);
    let (stale, _) = rebuild(
        &bit,
        &regions,
        TreeFaults {
            stale_roles: true,
            ..TreeFaults::default()
        },
    );
    let (gone, _) = adder_sites(&stale, &is_add);
    assert!(gone.is_empty());
}

/// Two sums whose partial products the lowering shares (it hashes them) have no intact boundary:
/// both are left as lowered with the reason of the boundary.
#[test]
fn two_sums_that_share_partial_products_are_left_with_their_reason() {
    let (bit, regions) = lowered(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  %2 = input \"c\" : i4\n  %3 = input \"d\" : i4\n  %4 = macc add %0 mul %1, add %2 : i4\n  %5 = macc add %0 mul %1, add %3 : i4\n  output \"y\" %4\n  output \"z\" %5\n}\n",
    );
    let (sites, skipped) = sum_sites(&bit, &regions).unwrap();
    assert!(sites.is_empty(), "{sites:?}");
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(
        skipped
            .iter()
            .all(|s| matches!(s.why, TreeSkip::Boundary(_))),
        "{skipped:?}"
    );
}

/// The sites, the plans and the rebuild give the same Bit IR at 1 and 8 threads, for a design
/// with several sums. Mutation: the plans collected in the order the tasks finish would differ.
#[test]
fn the_rebuild_is_the_same_at_1_and_8_threads() {
    let body = [
        "macc add %0, add %1, add %2, add %3 : i6",
        "macc add %0 mul %1, add %2 : i6",
        "macc add %1 mul %2, sub %3 : i6",
        "macc add %2 shl 1, sub %3 mul %0, add %1 : i6",
        "add %4, %5 : i6",
        "add %8, %6 : i6",
        "add %9, %7 : i6",
    ];
    let (bit, regions) = lowered(&module(6, &body));
    let one = run_at(1, || rebuild(&bit, &regions, TreeFaults::default()).0).unwrap();
    let eight = run_at(8, || rebuild(&bit, &regions, TreeFaults::default()).0).unwrap();
    assert!(one.content_eq(&eight));
    assert!(same(&bit, &one));
}
