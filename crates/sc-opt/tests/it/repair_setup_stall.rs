//! The changes of a setup repair step whose main phase stalled and rebuffered: the cells the
//! stall rebuffer resized and the buffers it inserted count with those of the searches, read
//! against the designs before and after the step.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::collections::BTreeMap;
use std::path::Path;

use craft_api::knob::{KnobDef, KnobValue, Knobs as _};
use craft_db::{Db, MasterRef};
use craft_kernel::{Ctx, Cx};
use craft_pass::{NoCheck, run_pass};
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::engine::RepairSetup;

use crate::netlist_host::print_at;

/// The knobs the pass reads, at their defaults.
fn knob_defs() -> Vec<KnobDef> {
    let mut k = Vec::new();
    k.extend(sc_opt::OptKnobs::defs());
    k.extend(sc_opt::OptBufferKnobs::defs());
    k.extend(sc_opt::OptRepairDesignKnobs::defs());
    k.extend(sc_opt::OptRebufferKnobs::defs());
    k.extend(sc_opt::OptRepairTimingKnobs::defs());
    k.extend(sc_synth::knobs::SynthKnobs::defs());
    k.extend(sc_synth::MapKnobs::defs());
    k.extend(sc_timing::TimingKnobs::defs());
    k.extend(sc_timing::WireKnobs::defs());
    k.extend(sc_timing::HfnKnobs::defs());
    k.extend(sc_check::CheckKnobs::defs());
    k.extend(craft_sat::SatKnobs::defs());
    k.push(craft_kernel::backend_knob("sta"));
    k
}

/// The library cell of each live instance with one, by name.
fn cells(db: &Db) -> BTreeMap<String, String> {
    let snap = db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .filter(|&i| d.insts.is_alive(i))
        .filter_map(|i| match *d.insts.master.get(i.raw()) {
            MasterRef::LibCell(c) => {
                Some((d.inst_name(i).into_owned(), libs.master(c).name.clone()))
            }
            MasterRef::Module(_) => None,
        })
        .collect()
}

/// What a run of the pass came to.
struct Ran {
    /// The codes it raised.
    codes: Vec<String>,
    /// The resizes it counted, to a larger and to a smaller cell together.
    resizes: u64,
    /// The cells it counted as changed.
    changed: usize,
    /// The instances of the design before that have another cell after, by name.
    resized: Vec<String>,
    /// The instances of the design after that the design before does not have.
    inserted: usize,
    /// The cell area the report says the step added, in fixed point sites.
    area_fp: i64,
    /// The cell area the design gained over the step, in the same fixed point sites.
    design_fp: i64,
}

/// The cell area of the design of `db` in um^2 and the area of one core site.
fn area(db: &Db) -> (f64, f64) {
    let snap = db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    (
        sc_opt::area::design_area(&snap).unwrap(),
        sc_opt::engine::read::site_area(libs, "").unwrap(),
    )
}

/// Runs the pass on the case `name` of `tests/passes/repair_setup` with the stall knobs `stall`
/// (rounds and area bound) and reads its changes and the designs before and after.
fn run_case(name: &str, stall: (i64, f64)) -> Ran {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_setup");
    let case = std::fs::read_to_string(dir.join(name)).unwrap();
    let mut input = case
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n");
    input.push('\n');
    let mut text = NetlistText::read(&input, name, &dir).unwrap();
    let before = cells(text.db());
    let (area_before, site) = area(text.db());
    let rc = text.wire_rc();
    let mut ctx = Ctx::new(std::mem::replace(text.db_mut(), Db::new()));
    for d in knob_defs() {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    let set = [
        ("run.self_check", KnobValue::Bool(true)),
        ("timing.wire", KnobValue::Str("steiner".to_owned())),
        ("timing.delay_calc", KnobValue::Str("correlate".to_owned())),
        ("opt.repair_timing.stuck_passes", KnobValue::Int(1)),
        ("opt.repair_timing.stall_rounds", KnobValue::Int(stall.0)),
        (
            "opt.repair_timing.stall_area_bound",
            KnobValue::Float(stall.1),
        ),
        ("opt.repair_timing.crit_window_pct", KnobValue::Float(1.0e6)),
        ("opt.repair_timing.revisits", KnobValue::Int(0)),
    ];
    for (k, v) in set {
        ctx.env.knobs.insert(k.to_owned(), v);
    }
    if let Some((r, c)) = rc {
        ctx.env
            .knobs
            .insert("wire.signal_r_kohm_per_um".to_owned(), KnobValue::Float(r));
        ctx.env
            .knobs
            .insert("wire.signal_c_ff_per_um".to_owned(), KnobValue::Float(c));
    }
    let mut pass = {
        let mut cx = Cx {
            db: &mut ctx.db,
            env: &mut ctx.env,
        };
        RepairSetup::from_knobs(&mut cx, false, "optimize").unwrap()
    };
    sc_synth::with_subject(&mut ctx.db, |s| {
        run_pass(&mut ctx.env, &mut pass, s, &NoCheck)
    })
    .unwrap();
    let codes: Vec<String> = ctx
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect();
    let after = cells(&ctx.db);
    let ch = &pass.out.changes;
    // An area in fixed point sites, as the rows of the report count it (1024 to a site).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "an area in fixed point sites"
    )]
    let design_fp = ((area(&ctx.db).0 - area_before) / site * 1024.0).round() as i64;
    Ran {
        codes,
        area_fp: pass.out.report.area_fp,
        design_fp,
        resizes: ch.upsized + ch.downsized,
        changed: ch.changed.len(),
        resized: after
            .iter()
            .filter(|(n, c)| before.get(*n).is_some_and(|b| b != *c))
            .map(|(n, _)| n.clone())
            .collect(),
        inserted: after.keys().filter(|n| !before.contains_key(*n)).count(),
    }
}

#[test]
fn the_changes_of_a_stalled_step_count_the_resizes_and_buffers_of_its_rebuffer() {
    let r = run_case(
        "a_stuck_worst_endpoint_rebuffers_the_failing_roots.sn",
        (1, 0.5),
    );
    let codes = &r.codes;
    // The step stalled, and its rebuffer resized a driver (`OPT0140`).
    assert!(codes.iter().any(|c| c == "OPT0147"), "{codes:?}");
    assert!(codes.iter().any(|c| c == "OPT0140"), "{codes:?}");
    assert!(!codes.iter().any(|c| c == "OPT0242"), "{codes:?}");
    assert_eq!(r.resizes, r.resized.len() as u64, "{:?}", r.resized);
    assert_eq!(r.changed, r.resized.len() + r.inserted, "{:?}", r.resized);
}

/// The second stall round of this case ends worse and is taken back. The cells the step counts
/// as changed are those that differ between the designs before and after, with nothing of the
/// round that is gone, the area of the report is that of the design, and the notes of that round
/// (its rebuffer raised `OPT0097`) are dropped with it. The step with one round has no such
/// round to take back and ends with the same account of itself. The two steps need not end on
/// the same design: after the round is taken back one more search starts from the state before
/// it, where the step with one round goes on in the search it is in.
#[test]
fn the_changes_of_a_step_leave_out_a_stall_round_that_was_taken_back() {
    let case = "a_stall_round_that_ends_worse_is_taken_back.sn";
    let r = run_case(case, (2, 1000.0));
    let count = |c: &str| r.codes.iter().filter(|x| *x == c).count();
    assert_eq!(count("OPT0147"), 2, "{:?}", r.codes);
    assert_eq!(count("OPT0242"), 1, "{:?}", r.codes);
    // One rebuffer report for the round that stays, none for the one taken back.
    assert_eq!(count("OPT0097"), 1, "{:?}", r.codes);
    assert_eq!(r.changed, r.resized.len() + r.inserted, "{:?}", r.resized);
    // The report counts the area the design gained: that of the searches that stay and of
    // the rebuffer of the first round, and nothing of the round that is gone.
    assert_eq!(r.area_fp, r.design_fp);
    assert!(r.area_fp > 0, "{}", r.area_fp);
    let one = run_case(case, (1, 1000.0));
    assert_eq!(one.codes.iter().filter(|x| *x == "OPT0242").count(), 0);
    assert_eq!(one.codes.iter().filter(|x| *x == "OPT0147").count(), 1);
    assert_eq!(one.changed, one.resized.len() + one.inserted);
    assert_eq!(one.area_fp, one.design_fp);
}

/// The printed result of the case `name` of `tests/passes/repair_setup` at one and at eight
/// threads: the same text, with the note `note` in it. The `RUN:` line of the case names its
/// own thread count, which is left out here.
fn same_at_one_and_eight(name: &str, note: &str) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_setup");
    let text = std::fs::read_to_string(dir.join(name)).unwrap();
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("# RUN: "))
        .unwrap();
    let (run, _) = line.rsplit_once(" threads=").unwrap();
    let mut input = text
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n");
    input.push('\n');
    let one = print_at(&format!("{run} threads=1"), &input, name, &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, name, &dir);
    assert!(one.contains(note), "{one}");
    assert_eq!(one, eight);
}

/// The design-rule repair of a stall round and the second judgement give the same design,
/// notes and rows at any thread count.
#[test]
fn a_stall_round_kept_by_its_design_rule_repair_is_the_same_at_one_and_eight_threads() {
    same_at_one_and_eight(
        "a_stall_round_that_breaks_a_design_rule_gets_the_design_rule_repair_and_is_kept.sn",
        "// diag OPT0255: the rebuffer where the main phase stalled and the repair after it left \
         the design with 1 design-rule violations, 0 before: the design-rule repair runs",
    );
}

/// A round that is taken back after its design-rule repair leaves the same design, notes and
/// rows at any thread count.
#[test]
fn a_stall_round_taken_back_after_its_design_rule_repair_is_the_same_at_one_and_eight_threads() {
    same_at_one_and_eight(
        "a_stall_round_whose_design_rule_repair_costs_its_gain_is_taken_back.sn",
        "3 design-rule violations before and worst slack -662.580 ps, total negative slack \
         -7775.461 ps, 4 design-rule violations after (worst slack -936.380 ps",
    );
}
