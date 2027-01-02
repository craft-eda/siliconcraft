//! Lightweight one-command runner for command-crate tests.
//!
//! Command crates register their commands into a [`Runner`] and call them directly on a
//! [`craft_kernel::Ctx`] without depending on `sc-app`.

use std::collections::BTreeMap;

use craft_api::command::{ErasedCommand, Registry};
use craft_api::diag::{CodeInfo, Diagnostic};
use craft_api::knob::{KnobDef, KnobValues};
use craft_kernel::Ctx;
use serde_json::Value;

/// Minimal command and knob registry for tests of a command crate.
#[derive(Default)]
pub struct Runner {
    commands: BTreeMap<String, Box<dyn ErasedCommand<Ctx>>>,
    knobs: Vec<KnobDef>,
}

impl Runner {
    /// An empty runner.
    #[must_use]
    pub fn new() -> Runner {
        Runner::default()
    }

    /// Looks up a registered command by its id.
    #[must_use]
    pub fn command(&self, id: &str) -> Option<&dyn ErasedCommand<Ctx>> {
        self.commands.get(id).map(AsRef::as_ref)
    }

    /// Every knob registered with the runner, at its default value.
    #[must_use]
    pub fn default_knobs(&self) -> KnobValues {
        let mut out = KnobValues::new();
        for def in &self.knobs {
            out.insert(def.name.clone(), def.default.clone());
        }
        out
    }

    /// Inserts default values of every registered knob that is not yet set in `ctx.env.knobs`.
    pub fn fill_default_knobs(&self, ctx: &mut Ctx) {
        for def in &self.knobs {
            if ctx.env.knobs.get(&def.name).is_none() {
                ctx.env.knobs.insert(def.name.clone(), def.default.clone());
            }
        }
    }

    /// Runs command `id` with JSON parameters `params` on `ctx`.
    ///
    /// # Panics
    /// If `id` is not registered in this runner.
    ///
    /// # Errors
    /// The diagnostic returned by the command.
    pub fn run(&self, ctx: &mut Ctx, id: &str, params: Value) -> Result<Value, Diagnostic> {
        let cmd = self
            .command(id)
            .unwrap_or_else(|| panic!("command `{id}` not registered in test runner"));
        cmd.run_json(ctx, params)
    }
}

impl Registry<Ctx> for Runner {
    fn enter(&mut self, _krate: &'static str) {}

    fn add(&mut self, cmd: Box<dyn ErasedCommand<Ctx>>) {
        let id = cmd.meta().id.to_owned();
        let prev = self.commands.insert(id.clone(), cmd);
        assert!(prev.is_none(), "duplicate test command `{id}`");
    }

    fn add_knobs(&mut self, defs: Vec<KnobDef>) {
        self.knobs.extend(defs);
    }

    fn add_codes(&mut self, _codes: &[CodeInfo]) {}
}
