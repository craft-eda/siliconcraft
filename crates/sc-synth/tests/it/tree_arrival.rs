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

use craft_bit::{BModuleId, BitIr, name_key};
use craft_core::id::DpRegionId;
use craft_db::{ArithKind, Db, DpRegionTable};
use craft_kernel::{Job, run_at};
use craft_sat::{BatSolver, Budget};
use sc_check::{CheckOpts, check_comb, comb_cut, pair};
use sc_synth::datapath::adder_sites;
use sc_synth::host::WordText;
use sc_synth::tdm::{self, CounterModel, GateArcs, TdmFault};
use sc_synth::tree_arrival::{
    TreeFaults, TreeModel, TreeSkip, plan_trees, rebuild_trees, sum_sites,
};
use sc_synth::tree_row::dadda_rows;
use sc_synth::{DontUse, MatchLib};
use sc_synth::{Fs, LowerOpts, lower};

use crate::common::fixture::{asap7_libs, asap7_match_lib, libs, match_lib};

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
            module(
                3,
                &["macc add %0 mul %1 sext, add %2 sext, sub %3 zext : i6"],
            ),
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
        (
            "an add of three operands",
            module(4, &["add %0, %1, %2 : i4"]),
        ),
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
    // Every plan is taken: these tests are about the function of the rebuild, not the gain.
    let faults = TreeFaults {
        no_judgement: true,
        ..faults
    };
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
            craft_bit::verify(&ir, &regions).diags.is_empty(),
            "{name}: {:?}",
            craft_bit::verify(&ir, &regions).diags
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
            no_judgement: true,
            ..TreeFaults::default()
        },
        TreeFaults {
            drop_counter: true,
            no_judgement: true,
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
        let e = rebuild_trees(&mut ir, &sites, &plans, 9, Some((&opts, &job)), faults).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1415", "{faults:?}: {e:?}");
        assert!(
            e.message.contains("differs from the region it replaces"),
            "{e:?}"
        );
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

/// The columns of the `n` by `n` array of partial products plus one addend of `2 n` bits, all
/// ready at 0 (the AND of a partial product is the same for every bit and left out).
fn product_plus_addend(n: usize) -> Vec<Vec<u64>> {
    let mut cols = vec![Vec::new(); 2 * n];
    for i in 0..n {
        for j in 0..n {
            cols[i + j].push(0);
        }
    }
    for c in &mut cols {
        c.push(0);
    }
    cols
}

/// The ASAP7 full adder has complemented outputs (the complements of the sum and the carry): it
/// is read as the full adder of the model, with its arcs in fs. The corpus kit leaves its half
/// adder out, so the half adder is timed as the gates it is built of, in fs too. Mutation: the
/// complement not accepted in `counter_arcs` leaves the full adder to the gates.
#[test]
fn the_asap7_full_adder_with_complemented_outputs_is_the_full_adder_of_the_model() {
    let lib = asap7_match_lib();
    let gates = GateArcs::from_lib(asap7_libs(), lib).unwrap();
    let (m, parts) = CounterModel::of_library(lib, &gates);
    assert!(parts.full_cell, "the full adder of ASAP7 is not read");
    for pin in m.fa {
        assert!(pin.iter().all(|a| *a > 1_000 && *a < 1_000_000), "{pin:?}");
    }
    if !parts.half_cell {
        assert_eq!(m.ha[0], [gates.xor, gates.and]);
    }
}

/// With no full adder and no half adder cell the counters are timed as their gates, in the
/// same unit as the cells: a counter of the gate model is within a factor of 3 of twice the XOR
/// arc of the library and of the slowest arc of the real full adder cell. Mutation: the units of
/// `CounterModel::gates` in place of the gates of the library fail both.
#[test]
fn the_counters_of_the_gate_model_are_in_the_time_of_the_library() {
    for (libset, globs, full) in [
        (
            asap7_libs(),
            vec!["*x1p*_ASAP7*", "*xp*_ASAP7*", "SDF*", "FA*", "HA*"],
            CounterModel::of_library(
                asap7_match_lib(),
                &GateArcs::from_lib(asap7_libs(), asap7_match_lib()).unwrap(),
            )
            .0,
        ),
        (
            libs(),
            vec!["sky130_fd_sc_hd__fa*", "sky130_fd_sc_hd__ha*"],
            CounterModel::from_lib(match_lib()).unwrap(),
        ),
    ] {
        let dont =
            DontUse::new(&globs.iter().map(|g| (*g).to_owned()).collect::<Vec<_>>()).unwrap();
        let lib = MatchLib::new(libset, &dont).unwrap();
        let gates = GateArcs::from_lib(libset, &lib).unwrap();
        let (m, parts) = CounterModel::of_library(&lib, &gates);
        assert!(!parts.full_cell && !parts.half_cell, "{globs:?}");
        let counter = m.fa[0][0].max(m.fa[0][1]);
        let within = |a: u64, b: u64| a <= 3 * b && b <= 3 * a;
        assert!(within(counter, 2 * gates.xor), "{counter} {gates:?}");
        let cell = full.fa[0][0].max(full.fa[0][1]);
        assert!(within(counter, cell), "{counter} against the cell {cell}");
    }
}

/// The depth in counter levels and the time of the rows of the planned tree and of the Dadda
/// tree on the columns `cols`, in `model`.
fn both(cols: &[Vec<u64>], model: &CounterModel) -> ((u32, u64), (u32, u64)) {
    let plan = tdm::plan(cols, model, TdmFault::None);
    let flat: Vec<u64> = cols.iter().flatten().copied().collect();
    let planned = tdm::rows_key(&tdm::row_times(&plan, &flat, model)).0;
    let (dadda, levels) = dadda_rows(cols, model).unwrap();
    ((plan.levels(), planned), (levels, tdm::rows_key(&dadda).0))
}

/// The regression of the ripple: a 17 by 17 product plus a 34 bit addend, planned with the model
/// of ASAP7 and of sky130 (fs), its bits ready together or spread over 40 ps as a trial map
/// gives them. The planned tree is no deeper in counter levels than the Dadda tree plus three and
/// its rows are ready no later in the model. The counters of the papers (units of 1 and 2)
/// against arrivals in fs, the fault of the first measurement, make the counters free next to
/// the spread, and the greedy choice chains them: that tree is far deeper, so the test can fail.
#[test]
fn a_product_plus_an_addend_is_no_deeper_and_no_later_than_dadda() {
    let asap7 = CounterModel::of_library(
        asap7_match_lib(),
        &GateArcs::from_lib(asap7_libs(), asap7_match_lib()).unwrap(),
    )
    .0;
    let sky130 = CounterModel::from_lib(match_lib()).unwrap();
    let equal = product_plus_addend(17);
    let spread: Vec<Vec<u64>> = equal
        .iter()
        .enumerate()
        .map(|(c, col)| {
            (0..col.len())
                .map(|i| ((c * 7 + i * 13) % 41) as u64 * 1000)
                .collect()
        })
        .collect();
    let mut seen = Vec::new();
    let mut ok = true;
    for (name, model) in [("asap7", asap7), ("sky130", sky130)] {
        for (arr, cols) in [("equal", &equal), ("spread", &spread)] {
            let ((pl, pt), (dl, dt)) = both(cols, &model);
            seen.push(format!(
                "{name} {arr}: levels {pl} against {dl}, {pt} fs against {dt}"
            ));
            ok &= pl <= dl + 3 && pt <= dt;
        }
    }
    // The fault: the units of the papers against the spread in fs.
    let ((pl, _), (dl, _)) = both(&spread, &CounterModel::gates());
    seen.push(format!("units against fs: levels {pl} against {dl}"));
    assert!(ok && pl > dl + 3, "{seen:?}");
}

/// A plan that is not ready earlier than the Dadda tree is not taken: with equal arrivals on
/// three rows the two trees are the same, so the site is kept (`kept_no_gain`) and nothing
/// changes. Mutation: the judgement removed rebuilds it.
#[test]
fn a_plan_that_gains_nothing_is_not_taken() {
    let (bit, regions) = lowered(&module(2, &["macc add %0, add %1, add %2 : i2"]));
    let (sites, _) = sum_sites(&bit, &regions).unwrap();
    let zero: Vec<BTreeMap<u32, Fs>> = sites.iter().map(|_| BTreeMap::new()).collect();
    let plans = plan_trees(&bit, &sites, &zero, &model(), TreeFaults::default()).unwrap();
    assert_eq!(plans.len(), 1);
    assert!(
        !plans[0].take,
        "{:?} {:?}",
        plans[0].planned, plans[0].dadda
    );
    let mut ir = bit.clone();
    let done = rebuild_trees(&mut ir, &sites, &plans, 9, None, TreeFaults::default()).unwrap();
    assert_eq!(done.kept_no_gain, [0]);
    assert!(done.rebuilt.is_empty() && done.plans.is_empty());
    assert!(ir.content_eq(&bit));
}
