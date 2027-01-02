//! A registry of the commands and knobs of the crate, for tests that run a command.

use std::collections::BTreeMap;

use craft_api::command::{ErasedCommand, Registry};
use craft_api::knob::{KnobDef, KnobValue, Knobs as _};
use craft_db::Db;
use craft_kernel::Ctx;

#[derive(Default)]
pub(crate) struct Collect {
    pub(crate) commands: BTreeMap<&'static str, Box<dyn ErasedCommand<Ctx>>>,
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

impl Collect {
    /// The commands of the crate with their knobs, and the knobs that they share with other
    /// crates.
    pub(crate) fn standard() -> Self {
        let mut reg = Self::default();
        sc_cmd_synth::register(&mut reg);
        // A stage of `synthesize` reads the knobs of the timing commands.
        sc_cmd_timing::register(&mut reg);
        for defs in [
            sc_synth::SynthKnobs::defs(),
            sc_synth::MapKnobs::defs(),
            sc_synth::EquivPortKnobs::defs(),
            sc_synth::RunSelfCheck::defs(),
            sc_check::CheckKnobs::defs(),
            craft_sat::SatKnobs::defs(),
            sc_timing::TimingKnobs::defs(),
            sc_timing::WireKnobs::defs(),
            sc_timing::HfnKnobs::defs(),
        ] {
            reg.add_knobs(defs);
        }
        reg
    }

    /// A context on `db` with every knob at its default and the self-checks of the passes on.
    pub(crate) fn ctx(&self, db: Db) -> Ctx {
        let mut ctx = Ctx::new(db);
        for d in &self.knobs {
            ctx.env.knobs.insert(d.name.clone(), d.default.clone());
        }
        let check = "run.self_check".to_owned();
        ctx.env.knobs.insert(check, KnobValue::Bool(true));
        ctx
    }
}
