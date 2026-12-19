//! The changes of a setup repair step whose main phase stalled and rebuffered: the cells the
//! stall rebuffer resized and the buffers it inserted count with those of the searches, read
//! against the designs before and after the step.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::collections::BTreeMap;
use std::path::Path;

use sc_api::knob::{KnobDef, KnobValue, Knobs as _};
use sc_db::{Db, MasterRef};
use sc_kernel::{Ctx, Cx};
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::engine::RepairSetup;
use sc_pass::{NoCheck, run_pass};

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
    k.extend(sc_sat::SatKnobs::defs());
    k.push(sc_kernel::backend_knob("sta"));
    k
}

/// The library cell of each live instance with one, by name.
fn cells(db: &Db) -> BTreeMap<String, String> {
    let snap = db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    (0..d.insts.len())
        .map(sc_core::id::InstId::new)
        .filter(|&i| d.insts.is_alive(i))
        .filter_map(|i| match *d.insts.master.get(i.raw()) {
            MasterRef::LibCell(c) => {
                Some((d.inst_name(i).into_owned(), libs.master(c).name.clone()))
            }
            MasterRef::Module(_) => None,
        })
        .collect()
}

#[test]
fn the_changes_of_a_stalled_step_count_the_resizes_and_buffers_of_its_rebuffer() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_setup");
    let name = "a_stuck_worst_endpoint_rebuffers_the_failing_roots.sn";
    let case = std::fs::read_to_string(dir.join(name)).unwrap();
    let mut input = case
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n");
    input.push('\n');
    let mut text = NetlistText::read(&input, name, &dir).unwrap();
    let before = cells(text.db());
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
        ("opt.repair_timing.stall_rounds", KnobValue::Int(1)),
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
    // The step stalled, and its rebuffer resized a driver (`OPT0140`).
    assert!(codes.iter().any(|c| c == "OPT0147"), "{codes:?}");
    assert!(codes.iter().any(|c| c == "OPT0140"), "{codes:?}");
    let after = cells(&ctx.db);
    let resized: Vec<&String> = after
        .iter()
        .filter(|(n, c)| before.get(*n).is_some_and(|b| b != *c))
        .map(|(n, _)| n)
        .collect();
    let inserted = after.keys().filter(|n| !before.contains_key(*n)).count();
    let ch = &pass.out.changes;
    assert_eq!(
        ch.upsized + ch.downsized,
        resized.len() as u64,
        "resized {resized:?}, changes {ch:?}"
    );
    assert_eq!(
        ch.changed.len(),
        resized.len() + inserted,
        "resized {resized:?}, inserted {inserted}, changes {ch:?}"
    );
}
