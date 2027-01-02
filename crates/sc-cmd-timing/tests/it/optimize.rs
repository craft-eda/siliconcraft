//! `optimize` on the netlist of a pass case: a failing second phase takes back the commits
//! of the first.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::BTreeMap;

use craft_api::command::{ErasedCommand, Registry};
use craft_api::knob::{KnobDef, KnobValue, Knobs as _};
use craft_db::Db;
use craft_kernel::Ctx;
use sc_libbuild::netlist_text::NetlistText;

#[derive(Default)]
struct Collect {
    commands: BTreeMap<&'static str, Box<dyn ErasedCommand<Ctx>>>,
    knobs: Vec<KnobDef>,
}

impl Registry<Ctx> for Collect {
    fn enter(&mut self, _: &'static str) {}

    fn add(&mut self, cmd: Box<dyn ErasedCommand<Ctx>>) {
        self.commands.insert(cmd.meta().id, cmd);
    }

    fn add_knobs(&mut self, defs: Vec<KnobDef>) {
        self.knobs.extend(defs);
    }

    fn add_codes(&mut self, _: &[craft_api::diag::CodeInfo]) {}
}

fn collect() -> Collect {
    let mut c = Collect::default();
    sc_cmd_timing::register(&mut c);
    c.knobs.extend(sc_timing::TimingKnobs::defs());
    c.knobs.extend(sc_timing::WireKnobs::defs());
    c.knobs.extend(sc_timing::HfnKnobs::defs());
    c.knobs.extend(sc_synth::knobs::SynthKnobs::defs());
    c.knobs.extend(sc_synth::MapKnobs::defs());
    c.knobs.extend(sc_check::CheckKnobs::defs());
    c.knobs.extend(craft_sat::SatKnobs::defs());
    c.knobs.push(craft_kernel::backend_knob("sta"));
    c
}

const CASE: &str = "tests/passes/optimize/design_rules_buffer_a_net_over_its_limit.sn";

/// Runs `optimize` on the design of the case with the knob `drop` of the wrong type, and gives the
/// text of the design before and after and the result.
fn run(
    drop: Option<&str>,
) -> (
    String,
    String,
    Result<serde_json::Value, craft_api::diag::Diagnostic>,
) {
    let path = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join(CASE);
    let file = std::fs::read_to_string(&path).unwrap();
    let case = craft_lit::Case::parse(&file).unwrap();
    let base = path.parent().unwrap();
    let read = || NetlistText::read(&case.input, path.to_str().unwrap(), base).unwrap();
    let before = read().print().unwrap();
    let mut text = read();
    let reg = collect();
    let mut ctx = Ctx::new(std::mem::replace(text.db_mut(), Db::new()));
    for d in &reg.knobs {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    ctx.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(true));
    if let Some((r, c)) = text.wire_rc() {
        ctx.env
            .knobs
            .insert("wire.signal_r_kohm_per_um".to_owned(), KnobValue::Float(r));
        ctx.env
            .knobs
            .insert("wire.signal_c_ff_per_um".to_owned(), KnobValue::Float(c));
    }
    if let Some(k) = drop {
        ctx.env.knobs.insert(k.to_owned(), KnobValue::Bool(true));
    }
    let cmd = reg.commands.get("optimize").unwrap();
    let (r, ctx) = craft_kernel::run_at(1, || {
        let r = cmd.run_json(&mut ctx, serde_json::json!({}));
        (r, ctx)
    })
    .unwrap();
    *text.db_mut() = ctx.db;
    (before, text.print().unwrap(), r)
}

#[test]
fn the_default_run_changes_the_design() {
    let (before, after, r) = run(None);
    let out = r.unwrap();
    assert_eq!(out["phases"][0]["phase"], "design_rules");
    assert!(
        out["phases"][0]["design_rules"]["buffers"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(out["stage"], "placed");
    assert_eq!(out["phases"][1]["phase"], "rebuffer");
    assert_eq!(out["phases"][2]["phase"], "setup");
    assert_ne!(before, after);
}

#[test]
fn a_failing_second_phase_takes_back_the_first() {
    // The setup phase cannot read its knob (wrong type), after the design-rule phase has committed.
    let (before, after, r) = run(Some("opt.repair_timing.setup_margin"));
    let e = r.unwrap_err();
    assert_eq!(e.code().as_str(), "API0003", "{}", e.message);
    assert!(e.message.contains("setup_margin"), "{}", e.message);
    assert_eq!(before, after);
}
