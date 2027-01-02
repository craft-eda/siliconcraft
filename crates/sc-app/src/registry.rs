//! The concrete registry of commands, knobs and diagnostic codes.

use std::collections::BTreeMap;

use craft_api::command::{
    CommandKind, CommandMeta, CrateEntry, ErasedCommand, ExampleKind, valid_command_id, valid_id,
};
use craft_api::diag::{CodeInfo, Diagnostic};
use craft_api::fact::FactSet;
use craft_api::knob::{KnobDef, Knobs};
use craft_kernel::Ctx;

use crate::codes::{self, registered};
use crate::equiv::knobs::all_defs;
use crate::knobs::{DiagKnobs, RunKnobs};
use crate::param_path::{classified_strings, is_file_param};
use craft_cmd_base::BuildId;
use craft_sat::SatKnobs;
use craft_worker::WorkerKnobs;
use sc_check::CheckKnobs;
use sc_place::knobs::DpKnobs;
use sc_synth::{MapKnobs, RunSelfCheck, SynthKnobs};
use sc_timing::{HfnKnobs, TimingKnobs, WireKnobs};

/// The first segments of a command ID that the CLI uses for its own subcommands.
const RESERVED: [&str; 4] = ["flow", "explain", "help", "run"];

/// The long options every CLI command takes. A parameter may not use one of these names.
pub const RESERVED_OPTIONS: [&str; 8] = [
    "run-dir", "hermetic", "set", "sarif", "color", "trace", "help", "version",
];

/// Checks the name of a parameter of command `id`: not `label` (`APP0036`) or `knobs`
/// (`APP0060`), which flow scripts give every call, and not a global option of the CLI
/// (`APP0016`).
fn check_param_name(id: &str, name: &str) -> Option<Diagnostic> {
    if name == crate::script::LABEL {
        return Some(err(
            codes::PARAM_LABEL,
            format!("command `{id}` has a parameter `{name}`, which flow scripts give every call"),
        ));
    }
    if name == crate::script::KNOBS {
        return Some(err(
            codes::PARAM_KNOBS,
            format!("command `{id}` has a parameter `{name}`, which flow scripts give every call"),
        ));
    }
    if RESERVED_OPTIONS.contains(&name.replace('_', "-").as_str()) {
        return Some(err(
            codes::PARAM_RESERVED,
            format!(
                "command `{id}` has a parameter `{name}`, which is the name of a global option"
            ),
        ));
    }
    None
}

/// The application side of the harness readers of `sc-cmd-timing`: the checkpoint loader and
/// the reader of a setting.
#[doc(hidden)]
#[must_use]
pub fn harness_host() -> sc_cmd_timing::Host<'static> {
    sc_cmd_timing::Host {
        load: &load_checkpoint,
        parse_set: &craft_cmd_base::parse_set,
    }
}

/// Loads the checkpoint `path` into a context of its own with every knob of the standard
/// registry at its default and the settings `sets` (`NAME=VALUE`) applied: the loader of the
/// harness readers of `sc-cmd-timing` (`predict`, `reference`, `regions`, `size_input`).
///
/// # Errors
/// The errors of the checkpoint read, of the registry and of a setting.
#[doc(hidden)]
pub fn load_checkpoint(
    path: &std::path::Path,
    scratch: &std::path::Path,
    sets: &[String],
) -> Result<Ctx, Diagnostic> {
    let (db, _) = craft_db::checkpoint::read(path, scratch, &crate::sections::section_registry())?;
    let mut ctx = Ctx::new(db);
    let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false))?;
    for k in reg.knobs() {
        ctx.env.knobs.insert(k.name.clone(), k.default.clone());
    }
    for s in sets {
        let (k, v) = craft_cmd_base::parse_set(s)?;
        ctx.env.knobs.insert(k, v);
    }
    Ok(ctx)
}

/// The commands, knobs and codes of the tool, each by name.
///
/// Adding never fails. A problem is recorded and [`Registry::finish`] reports the first one.
pub struct Registry {
    commands: BTreeMap<String, Box<dyn ErasedCommand<Ctx>>>,
    knobs: BTreeMap<String, KnobDef>,
    codes: BTreeMap<String, CodeInfo>,
    /// The crate whose entry registered each command, by command ID. Kept out of the schema
    /// hash and of the step key.
    owners: BTreeMap<String, &'static str>,
    /// The crate that `enter` named last.
    current: &'static str,
    problems: Vec<Diagnostic>,
}

/// The stamp of what `sc-app` registers itself.
pub(crate) const OWNER_APP: &str = "sc-app";
/// The stamp of the commands that still live in `sc-app` and move to a command crate (the
/// `[app.pending]` modules of `xtask/layers.toml`). A slice that moves a module deletes its
/// part of [`pending`].
pub(crate) const OWNER_PENDING: &str = "sc-app (pending)";

/// The commands `sc-app` registers under its own stamp.
fn infrastructure(reg: &mut dyn craft_api::command::Registry<Ctx>, _build: &BuildId) {
    crate::builtin::add_infrastructure(reg);
}

/// The commands of the modules that have not moved yet.
fn pending(reg: &mut dyn craft_api::command::Registry<Ctx>, _build: &BuildId) {
    crate::floorplan::add(reg);
    crate::cts::add_all(reg);
    crate::place::add_all(reg);
    crate::finish::add_all(reg);
    crate::route::add_all(reg);
    crate::timing::add_all(reg);
    crate::power::add_all(reg);
    crate::equiv::add_all(reg);
}

/// The knobs of the application and of the domain crates.
fn add_standard_knobs(reg: &mut Registry) {
    craft_api::command::Registry::add_knobs(reg, RunKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, SynthKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, MapKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, CheckKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, SatKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, DiagKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, WorkerKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, TimingKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, WireKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, HfnKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, sc_power::PowerKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, sc_cts::CtsKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, sc_cts::CtsClusterKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, sc_cts::CtsRefineKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, DpKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, RunSelfCheck::defs());
    craft_api::command::Registry::add_knobs(reg, all_defs());
    craft_api::command::Registry::add_knobs(reg, vec![craft_kernel::backend_knob("sta")]);
}

/// The one list of the crates that register commands, in registration order.
pub(crate) fn entries() -> [CrateEntry<Ctx, BuildId>; 9] {
    [
        CrateEntry {
            krate: OWNER_APP,
            about: "The infrastructure commands of the application core.",
            codes: &[],
            register: infrastructure,
        },
        CrateEntry {
            krate: "sc-cmd-pass",
            about: "The generic pass commands, `pass.word` and `pass.bit`.",
            codes: &[],
            register: |reg, _| sc_cmd_pass::add_pass_commands(reg),
        },
        CrateEntry {
            krate: "sc-cmd-io",
            about: "The commands that read and write design files, and the hierarchy commands.",
            codes: &[],
            register: |reg, build| sc_cmd_io::register(reg, &build.text),
        },
        CrateEntry {
            krate: "sc-cmd-blocks",
            about: "The floorplan constraint commands over the placement bundle (`BLK` of `sc-blocks`).",
            codes: &[],
            register: |reg, _| sc_cmd_blocks::register(reg),
        },
        CrateEntry {
            krate: "sc-cmd-offload",
            about: "The offload commands: jobs of engines on other hosts (`WRK02xx` of `sc-worker`).",
            codes: &[],
            register: |reg, _| sc_cmd_offload::register(reg),
        },
        CrateEntry {
            krate: "sc-cmd-synth",
            about: "The synthesis, the `uniquify` stage of `synthesize` and design for test commands (`APP`).",
            codes: &[],
            register: |reg, _| sc_cmd_synth::register(reg),
        },
        CrateEntry {
            krate: "sc-cmd-timing",
            about: "The optimisation commands: buffering, repair and remap.",
            codes: &[],
            register: |reg, _| sc_cmd_timing::register(reg),
        },
        CrateEntry {
            krate: "sc-cmd-view",
            about: "The design inspection and hierarchy view commands (`APP`).",
            codes: &[],
            register: |reg, _| {
                sc_cmd_view::register(reg, Some(std::sync::Arc::new(crate::markers::DrcMarkers)));
            },
        },
        CrateEntry {
            krate: OWNER_PENDING,
            about: "The commands that have not moved to a command crate yet.",
            codes: &[],
            register: pending,
        },
    ]
}

/// Whether `sc-app` may register command `id` under its own stamp.
fn app_owns(id: &str) -> bool {
    id == "db.migrate"
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

/// Prefixes of metric names whose values depend on whether the step before kept an analysis
/// value for this step (a value of an analysis that crosses steps, `Analysis::CROSSES_STEPS`), so
/// they differ between a straight run and a resumed one. They are `analysis.` (what the manager
/// reports of itself) and the counts of the timer of the stage `buffer` and `optimize`
/// (`sc_timing::Timing`, the one value that crosses steps): its work per round and the work
/// of its syncs. The other counters that commands write (`<command>.repair.hier.*`, of
/// `sc_opt::HierState`) come from values that do not cross steps and are not in the list. The
/// identity check of `bench corpus identity` and the test of a resumed flow leave these metrics
/// out, and no summary metric of a command may start with one (`APP0056`).
pub const CROSS_STEP_METRIC_PREFIXES: [&str; 5] = [
    "analysis.",
    "opt.repair_timing.timer.",
    "opt.repair_timing.sync.",
    "optimize.timer.",
    "optimize.sync.",
];

/// Whether the metric `name` depends on a value that crosses steps.
#[must_use]
pub fn cross_step_metric(name: &str) -> bool {
    CROSS_STEP_METRIC_PREFIXES
        .iter()
        .any(|p| name.starts_with(p))
}

/// Checks that the phases and the summary metrics of a command hold no name twice, and that no
/// summary metric depends on a value that crosses steps.
fn check_live_lists(id: &str, meta: &CommandMeta) -> Option<Diagnostic> {
    let all: Vec<&str> = meta
        .phases
        .iter()
        .chain(meta.optional_phases)
        .copied()
        .collect();
    for (i, name) in all.iter().enumerate() {
        if all[..i].contains(name) {
            return Some(err(
                codes::PHASE_DUPLICATE,
                format!("command `{id}` lists phase `{name}` twice"),
            ));
        }
    }
    for (i, (phase, _)) in meta.progress.iter().enumerate() {
        if !all.contains(phase) || meta.progress[..i].iter().any(|(p, _)| p == phase) {
            return Some(err(
                codes::PROGRESS_UNKNOWN_PHASE,
                format!(
                    "command `{id}` gives phase `{phase}` a progress unit, but does not list it once"
                ),
            ));
        }
    }
    for (i, name) in meta.summary_metrics.iter().enumerate() {
        if meta.summary_metrics[..i].contains(name) {
            return Some(err(
                codes::SUMMARY_DUPLICATE,
                format!("command `{id}` lists summary metric `{name}` twice"),
            ));
        }
        if cross_step_metric(name) {
            return Some(err(
                codes::SUMMARY_CROSS_STEP,
                format!(
                    "command `{id}` lists summary metric `{name}`, which depends on a value \
                     that crosses steps"
                ),
            ));
        }
    }
    None
}

impl Registry {
    /// The meta of command `id` for the `params` of a step or a call: the meta of the command,
    /// except for `synthesize`, which has the meta of the stages its window runs. The window
    /// reads the whole params object (`buffering`, `from`, `to` and `scan`), so the flow runner
    /// and the contract check ask the same question.
    pub(crate) fn meta_for(&self, id: &str, params: &serde_json::Value) -> Option<CommandMeta> {
        let meta = self.command(id)?.meta();
        Some(if id == "synthesize" {
            sc_cmd_synth::window_meta(params).unwrap_or(meta)
        } else {
            meta
        })
    }

    /// An empty registry.
    #[must_use]
    pub fn new() -> Registry {
        Registry {
            commands: BTreeMap::new(),
            knobs: BTreeMap::new(),
            codes: BTreeMap::new(),
            owners: BTreeMap::new(),
            current: "",
            problems: Vec::new(),
        }
    }

    /// A registry with every code table, the app knobs and the built-in commands.
    /// `build` is the build id; `lib.build` records it as the tool version.
    ///
    /// # Errors
    /// The first problem of [`Registry::finish`].
    pub fn standard(build: &BuildId) -> Result<Registry, Diagnostic> {
        Self::standard_with(build, |_| {})
    }

    /// [`Registry::standard`] with `extra` run on the registry before it is checked, so a test
    /// can add a command that sees the whole standard set.
    ///
    /// # Errors
    /// The first problem of [`Registry::finish`].
    #[cfg(test)]
    pub(crate) fn standard_with_extra(
        build: &BuildId,
        extra: impl FnOnce(&mut Registry),
    ) -> Result<Registry, Diagnostic> {
        Self::standard_with(build, extra)
    }

    fn standard_with(
        build: &BuildId,
        extra: impl FnOnce(&mut Registry),
    ) -> Result<Registry, Diagnostic> {
        let mut reg = Registry::new();
        for krate in registered() {
            for table in krate.codes {
                craft_api::command::Registry::add_codes(&mut reg, table);
            }
        }
        add_standard_knobs(&mut reg);
        for entry in entries() {
            craft_api::command::Registry::enter(&mut reg, entry.krate);
            for table in entry.codes {
                craft_api::command::Registry::add_codes(&mut reg, table);
            }
            (entry.register)(&mut reg, build);
        }
        craft_api::command::Registry::enter(&mut reg, "test");
        extra(&mut reg);
        reg.finish()
    }

    /// Checks the whole registry and returns it.
    ///
    /// # Errors
    /// The first problem found, as an `APP00xx` diagnostic.
    pub fn finish(self) -> Result<Registry, Diagnostic> {
        if let Some(p) = self.problems.first() {
            return Err(p.clone());
        }
        if let Some(d) = self.check() {
            return Err(d);
        }
        Ok(self)
    }

    /// The first command that `sc-app` registered under its own stamp and may not.
    fn check_owners(&self) -> Option<Diagnostic> {
        let (id, _) = self
            .owners
            .iter()
            .find(|(id, owner)| **owner == OWNER_APP && !app_owns(id))?;
        Some(err(
            codes::COMMAND_OWNER,
            format!("command `{id}` is registered by `sc-app` itself"),
        ))
    }

    /// The first command ID that is a prefix of another or a function of the flow script core.
    fn check_ids(&self) -> Option<Diagnostic> {
        for id in self.commands.keys() {
            if let Some(other) = longer_key(&self.commands, id) {
                return Some(err(
                    codes::COMMAND_PREFIX,
                    format!("command `{id}` is a prefix of command `{other}`"),
                ));
            }
            if crate::script::CORE_FUNCTIONS.contains(&id.as_str()) {
                return Some(err(
                    codes::COMMAND_SCRIPT_RESERVED,
                    format!("command `{id}` has the name of a flow script function"),
                ));
            }
        }
        None
    }

    fn check(&self) -> Option<Diagnostic> {
        if let Some(d) = self.check_owners().or_else(|| self.check_ids()) {
            return Some(d);
        }
        for (id, cmd) in &self.commands {
            let meta = cmd.meta();
            let schema = cmd.params_schema();
            for name in meta.inputs.iter().chain(meta.outputs) {
                if !is_file_param(&schema, name) {
                    return Some(err(
                        codes::IO_PARAM,
                        format!(
                            "command `{id}` declares `{name}` as an input or output, which is not a path parameter"
                        ),
                    ));
                }
            }
        }
        for (id, cmd) in &self.commands {
            if let Some(d) = check_classified(id, cmd.as_ref()) {
                return Some(d);
            }
        }
        for (id, cmd) in &self.commands {
            let schema = cmd.params_schema();
            for name in schema["properties"]
                .as_object()
                .into_iter()
                .flat_map(|p| p.keys())
            {
                if let Some(d) = check_param_name(id, name) {
                    return Some(d);
                }
            }
        }
        for (id, cmd) in &self.commands {
            if let Some(d) = check_facts(id, &cmd.meta()) {
                return Some(d);
            }
        }
        if let Some(d) = self.check_passes() {
            return Some(d);
        }
        for name in self.knobs.keys() {
            if let Some(other) = longer_key(&self.knobs, name) {
                return Some(err(
                    codes::KNOB_PREFIX,
                    format!("knob `{name}` is a prefix of knob `{other}`"),
                ));
            }
        }
        for def in self.knobs.values() {
            if let Err(e) = def.check(&def.default) {
                return Some(err(
                    codes::KNOB_DEFAULT,
                    format!(
                        "the default of knob `{}` fails its check: {}",
                        def.name, e.message
                    ),
                ));
            }
        }
        for (id, cmd) in &self.commands {
            for ns in cmd.meta().knobs {
                let prefix = format!("{ns}.");
                if !self.knobs.keys().any(|k| k == ns || k.starts_with(&prefix)) {
                    return Some(err(
                        codes::NAMESPACE_UNKNOWN,
                        format!(
                            "command `{id}` declares knob namespace `{ns}`, which matches no knob"
                        ),
                    ));
                }
            }
        }
        for (id, cmd) in &self.commands {
            if let Some(d) = self.check_help(id, cmd.as_ref()) {
                return Some(d);
            }
        }
        for def in self.knobs.values() {
            if def.doc.trim().is_empty() {
                return Some(err(
                    codes::HELP_KNOB_UNDOCUMENTED,
                    format!("knob `{}` has no description", def.name),
                ));
            }
        }
        None
    }

    /// Checks the default pipeline of each command that runs passes against its command.
    fn check_passes(&self) -> Option<Diagnostic> {
        self.check_hosted(crate::passes::pipelines())
    }

    /// [`Registry::check_passes`] over `list`: the pipeline against its command, then its
    /// default options.
    fn check_hosted<'a>(
        &self,
        mut list: impl Iterator<Item = &'a craft_pass::HostedPipeline>,
    ) -> Option<Diagnostic> {
        list.find_map(|p| {
            // A registry built by a test may lack a command; the standard registry has every
            // one (`every_pipeline_agrees_with_its_command`).
            self.commands.get(p.command)?;
            let meta = crate::passes::contract_of(self, p)?;
            crate::passes::check_pipeline(
                &crate::passes::label(p),
                &meta,
                p.passes,
                &(p.subject)(),
                &self.knobs,
            )
            .or_else(|| crate::passes::check_defaults(p, &self.knobs))
        })
    }

    /// Checks the help text of one command: the summary, the description, the examples, the
    /// parameter descriptions, the diagnostic codes and the related commands. Each case has
    /// its own code.
    fn check_help(&self, id: &str, cmd: &dyn ErasedCommand<Ctx>) -> Option<Diagnostic> {
        let meta = cmd.meta();
        if meta.summary.trim().is_empty() {
            return Some(err(
                codes::HELP_NO_SUMMARY,
                format!("command `{id}` has no summary"),
            ));
        }
        if meta.description.trim().is_empty() {
            return Some(err(
                codes::HELP_NO_DESCRIPTION,
                format!("command `{id}` has no description"),
            ));
        }
        if meta.examples.is_empty() {
            return Some(err(
                codes::HELP_NO_EXAMPLE,
                format!("command `{id}` has no example"),
            ));
        }
        for (n, e) in meta.examples.iter().enumerate() {
            let body = match e.kind {
                ExampleKind::Command(b) | ExampleKind::Script(b) => b,
            };
            if e.title.trim().is_empty() || body.trim().is_empty() {
                return Some(err(
                    codes::HELP_EXAMPLE_EMPTY,
                    format!(
                        "example {} of command `{id}` has an empty title or body",
                        n + 1
                    ),
                ));
            }
        }
        let schema = cmd.params_schema();
        for (name, prop) in schema["properties"]
            .as_object()
            .into_iter()
            .flat_map(|p| p.iter())
        {
            if prop["description"]
                .as_str()
                .is_none_or(|d| d.trim().is_empty())
            {
                return Some(err(
                    codes::HELP_PARAM_UNDOCUMENTED,
                    format!("command `{id}` has a parameter `{name}` with no description"),
                ));
            }
        }
        for (i, code) in meta.diagnostics.iter().enumerate() {
            if !self.codes.contains_key(*code) {
                return Some(err(
                    codes::HELP_CODE_UNKNOWN,
                    format!(
                        "command `{id}` lists diagnostic code `{code}`, which is not registered"
                    ),
                ));
            }
            if meta.diagnostics[..i].contains(code) {
                return Some(err(
                    codes::HELP_CODE_DUPLICATE,
                    format!("command `{id}` lists diagnostic code `{code}` twice"),
                ));
            }
        }
        if let Some(d) = check_live_lists(id, &meta) {
            return Some(d);
        }
        if let Some(d) = check_serving(id, &meta) {
            return Some(d);
        }
        for (i, other) in meta.see_also.iter().enumerate() {
            if *other == id {
                return Some(err(
                    codes::HELP_SEE_ALSO_SELF,
                    format!("command `{id}` lists itself as a related command"),
                ));
            }
            if !self.commands.contains_key(*other) {
                return Some(err(
                    codes::HELP_SEE_ALSO_UNKNOWN,
                    format!(
                        "command `{id}` lists related command `{other}`, which is not registered"
                    ),
                ));
            }
            if meta.see_also[..i].contains(other) {
                return Some(err(
                    codes::HELP_SEE_ALSO_DUPLICATE,
                    format!("command `{id}` lists related command `{other}` twice"),
                ));
            }
        }
        None
    }

    /// The crate whose entry registered command `id`, if registered.
    #[must_use]
    pub fn owner(&self, id: &str) -> Option<&'static str> {
        self.owners.get(id).copied()
    }

    /// The command `id`, if registered.
    #[must_use]
    pub fn command(&self, id: &str) -> Option<&dyn ErasedCommand<Ctx>> {
        self.commands.get(id).map(AsRef::as_ref)
    }

    /// All commands in ID order.
    pub fn commands(&self) -> impl Iterator<Item = &dyn ErasedCommand<Ctx>> {
        self.commands.values().map(AsRef::as_ref)
    }

    /// The knob `name`, if registered.
    #[must_use]
    pub fn knob(&self, name: &str) -> Option<&KnobDef> {
        self.knobs.get(name)
    }

    /// All knobs in name order.
    pub fn knobs(&self) -> impl Iterator<Item = &KnobDef> {
        self.knobs.values()
    }

    /// The hash of the knob schema: `blake3:<hex>` over the canonical JSON array of all
    /// knob definitions in name order. A change to any knob definition changes it.
    #[must_use]
    pub fn schema_hash(&self) -> String {
        let defs: Vec<&KnobDef> = self.knobs.values().collect();
        // A KnobDef always serialises; the fallback only keeps this function total.
        let value = serde_json::to_value(defs).unwrap_or(serde_json::Value::Null);
        let bytes = craft_api::json::canonical_bytes(&value);
        format!("blake3:{}", blake3::hash(&bytes).to_hex())
    }

    /// The description of diagnostic code `code`, if registered.
    #[must_use]
    pub fn code(&self, code: &str) -> Option<&CodeInfo> {
        self.codes.get(code)
    }

    /// All diagnostic codes in code order.
    pub fn codes(&self) -> impl Iterator<Item = &CodeInfo> {
        self.codes.values()
    }
}

impl craft_api::command::Registry<Ctx> for Registry {
    fn add(&mut self, cmd: Box<dyn ErasedCommand<Ctx>>) {
        let id = cmd.meta().id;
        if !valid_command_id(id) {
            self.problems.push(err(
                codes::COMMAND_ID,
                format!("command ID `{id}` is not valid"),
            ));
        } else if RESERVED.contains(&id.split('.').next().unwrap_or_default()) {
            self.problems.push(err(
                codes::COMMAND_RESERVED,
                format!("command ID `{id}` starts with a reserved word"),
            ));
        } else if self.commands.contains_key(id) {
            self.problems.push(err(
                codes::COMMAND_DUPLICATE,
                format!("command `{id}` is registered twice"),
            ));
        } else {
            self.commands.insert(id.to_owned(), cmd);
            self.owners.insert(id.to_owned(), self.current);
        }
    }

    fn enter(&mut self, krate: &'static str) {
        self.current = krate;
    }

    fn add_knobs(&mut self, defs: Vec<KnobDef>) {
        for def in defs {
            if !valid_id(&def.name) {
                self.problems.push(err(
                    codes::KNOB_NAME,
                    format!("knob name `{}` is not valid", def.name),
                ));
            } else if self.knobs.contains_key(&def.name) {
                self.problems.push(err(
                    codes::KNOB_DUPLICATE,
                    format!("knob `{}` is registered twice", def.name),
                ));
            } else {
                self.knobs.insert(def.name.clone(), def);
            }
        }
    }

    fn add_codes(&mut self, codes: &[CodeInfo]) {
        for info in codes {
            let s = info.code.as_str();
            if !info.code.is_valid() {
                self.problems.push(err(
                    codes::CODE_INVALID,
                    format!("diagnostic code `{s}` is not valid"),
                ));
            } else if self.codes.contains_key(s) {
                self.problems.push(err(
                    codes::CODE_DUPLICATE,
                    format!("diagnostic code `{s}` is registered twice"),
                ));
            } else {
                self.codes.insert(s.to_owned(), info.clone());
            }
        }
    }
}

fn err(code: craft_api::diag::Code, message: String) -> Diagnostic {
    Diagnostic::new(code, message)
}

/// Checks that a servable command is a query that writes no file when it is served.
fn check_serving(id: &str, meta: &CommandMeta) -> Option<Diagnostic> {
    if meta.servable() && meta.kind != CommandKind::Query {
        return Some(err(
            codes::SERVABLE_MUTATION,
            format!("command `{id}` is servable but is not a query"),
        ));
    }
    // A command served on a job refuses its file parameters when it is served
    // (`Command::served_job`), so it may name outputs for a session.
    if meta.servable()
        && meta.serving != craft_api::command::Serving::Job
        && !meta.outputs.is_empty()
    {
        return Some(err(
            codes::SERVABLE_WRITES,
            format!("command `{id}` is servable but writes files"),
        ));
    }
    None
}

/// Checks the fact lists of one command.
fn check_facts(id: &str, meta: &CommandMeta) -> Option<Diagnostic> {
    for (list, facts) in [
        ("requires", meta.requires),
        ("provides", meta.provides),
        ("invalidates", meta.invalidates),
    ] {
        let set: FactSet = facts.iter().copied().collect();
        if set.iter().count() != facts.len() {
            return Some(err(
                codes::FACT_DUPLICATE,
                format!("command `{id}` lists a fact twice in `{list}`"),
            ));
        }
    }
    if let Some(f) = meta.provides.iter().find(|f| meta.invalidates.contains(f)) {
        return Some(err(
            codes::FACT_CONFLICT,
            format!(
                "command `{id}` both provides and invalidates fact `{}`",
                f.name()
            ),
        ));
    }
    if meta.kind == CommandKind::Query && !(meta.provides.is_empty() && meta.invalidates.is_empty())
    {
        return Some(err(
            codes::FACT_QUERY,
            format!("query command `{id}` provides or invalidates a fact"),
        ));
    }
    None
}

/// A key of `map` that starts with `key` plus a dot.
fn longer_key<'a, V>(map: &'a BTreeMap<String, V>, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}.");
    map.range(prefix.clone()..)
        .next()
        .map(|(k, _)| k.as_str())
        .filter(|k| k.starts_with(&prefix))
}

/// Checks that every string param of `cmd`, nested ones included, is in `inputs`,
/// `outputs` or `plain_strings`.
fn check_classified(id: &str, cmd: &dyn ErasedCommand<Ctx>) -> Option<Diagnostic> {
    let meta = cmd.meta();
    let schema = cmd.params_schema();
    let listed = |n: &str| {
        [meta.inputs, meta.outputs, meta.plain_strings]
            .iter()
            .any(|l| l.contains(&n))
    };
    let strings = match classified_strings(&schema) {
        Ok(n) => n,
        Err(u) => {
            let field = if u.field.is_empty() {
                "the top level".to_owned()
            } else {
                format!("`{}`", u.field)
            };
            return Some(err(
                codes::SHAPE_UNSUPPORTED,
                format!(
                    "command `{id}` has {field} with a shape the registry cannot classify: {}",
                    u.why
                ),
            ));
        }
    };
    // A fixed order: shapes (`APP0019`, above), then top-level strings (`APP0017`), then
    // nested ones (`APP0018`), each in field order.
    let nested = |f: &String| f.contains(['.', '[']);
    let field = strings
        .iter()
        .find(|f| !listed(f) && !nested(f))
        .or_else(|| strings.iter().find(|f| !listed(f)))?;
    if nested(field) {
        return Some(err(
            codes::NESTED_UNCLASSIFIED,
            format!(
                "command `{id}` has a nested string parameter `{field}` that is in none of `inputs`, `outputs` and `plain_strings`"
            ),
        ));
    }
    Some(err(
        codes::PARAM_UNCLASSIFIED,
        format!(
            "command `{id}` has a string parameter `{field}` that is in none of `inputs`, `outputs` and `plain_strings`"
        ),
    ))
}

#[cfg(test)]
mod tests {
    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_api::knob::{KnobClass, KnobType, KnobValue, Provenance};
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;

    #[test]
    fn the_default_options_of_a_pipeline_are_checked_when_the_registry_is_finished() {
        use craft_pass::{DefaultValue, PassDefault};
        let reg =
            Registry::standard(&craft_cmd_base::BuildId::from_parts("0.0.0", None, false)).unwrap();
        let real = sc_cmd_synth::PIPELINES
            .iter()
            .find(|p| p.stage == "clock_gating")
            .unwrap();
        assert!(reg.check_hosted(std::iter::once(real)).is_none());
        let bad: &'static [PassDefault] = &[PassDefault {
            at: 0,
            options: &[("nope", DefaultValue::Int(1))],
        }];
        let broken = craft_pass::HostedPipeline {
            defaults: bad,
            ..*real
        };
        let d = reg.check_hosted(std::iter::once(&broken)).unwrap();
        assert_eq!(d.code().as_str(), "APP0059");
    }

    #[derive(Deserialize, JsonSchema)]
    struct P {
        /// A file.
        file: String,
        /// A count.
        count: i64,
        /// An optional string.
        opt: Option<String>,
        /// A list.
        list: Vec<String>,
        /// A nested object.
        nested: Inner,
        /// Libraries.
        libs: Vec<Lib>,
        /// A maybe object.
        maybe: Option<Inner>,
    }

    #[derive(Deserialize, JsonSchema)]
    struct Inner {
        /// The x.
        x: String,
    }

    #[derive(Deserialize, JsonSchema)]
    struct Lib {
        /// The path.
        path: String,
        /// The corners.
        corners: Vec<String>,
        /// The count.
        count: usize,
    }

    struct Cmd(CommandMeta);

    impl Command<Ctx> for Cmd {
        type Params = P;
        type Output = String;

        fn meta(&self) -> CommandMeta {
            self.0
        }

        fn run(&self, _: &mut Ctx, p: P) -> Result<String, Diagnostic> {
            Ok(format!(
                "{} {} {:?} {:?} {} {} {:?}",
                p.file,
                p.count,
                p.opt,
                p.list,
                p.nested.x,
                p.libs
                    .iter()
                    .map(|l| l.count + l.path.len() + l.corners.len())
                    .sum::<usize>(),
                p.maybe.map(|m| m.x)
            ))
        }
    }

    fn meta(id: &'static str) -> CommandMeta {
        CommandMeta::new(
            id,
            "A test command.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
        .with_plain_strings(&[
            "file",
            "opt",
            "list",
            "nested.x",
            "libs[].path",
            "libs[].corners",
            "maybe.x",
        ])
    }

    fn knob(name: &str, default: KnobValue) -> KnobDef {
        KnobDef {
            name: name.into(),
            doc: "A test knob.".into(),
            ty: KnobType::Int { min: 0, max: 10 },
            default,
            provenance: Provenance::Proposed,
            stability: Stability::Experimental,
            class: KnobClass::Semantic,
        }
    }

    fn code_of(r: Result<Registry, Diagnostic>) -> String {
        r.err()
            .map(|d| d.code().as_str().to_owned())
            .unwrap_or_default()
    }

    fn with(cmds: Vec<CommandMeta>) -> Result<Registry, Diagnostic> {
        let mut reg = Registry::new();
        for m in cmds {
            reg.add(Box::new(Cmd(m)));
        }
        reg.finish()
    }

    #[test]
    fn registry_has_timing_codes_and_sta_backend_knob() {
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
        assert!(reg.code("TIM0002").is_none(), "TIM0002 is retired");
        for c in ["TIM0001", "DB0225"] {
            assert!(reg.codes().any(|i| i.code.as_str() == c), "{c}");
        }
        let backend = reg.knob("kernel.backend.sta").expect("sta backend knob");
        assert_eq!(backend.default, KnobValue::Str("cpu".into()));
        let grain = reg.knob("timing.grain").expect("grain knob");
        assert_eq!(grain.default, KnobValue::Int(4));
    }

    #[test]
    fn a_command_stamped_sc_app_must_be_infrastructure() {
        use craft_api::command::Registry as _;
        let build = BuildId::from_parts("0.0.0", None, false);
        let err = Registry::standard_with_extra(&build, |reg| {
            reg.enter("sc-app");
            reg.add(Box::new(Cmd(meta("zzz.owned_by_the_app"))));
        })
        .err()
        .expect("a command of sc-app itself is refused");
        assert_eq!(err.code().as_str(), "APP0055");
        assert!(
            err.message.contains("zzz.owned_by_the_app"),
            "{}",
            err.message
        );
        // A command crate may register under its own stamp.
        let reg = Registry::standard_with_extra(&build, |reg| {
            reg.enter("sc-cmd-front");
            reg.add(Box::new(Cmd(meta("zzz.owned_by_a_crate"))));
        })
        .unwrap();
        assert_eq!(reg.owner("zzz.owned_by_a_crate"), Some("sc-cmd-front"));
    }

    #[test]
    fn the_entries_stamp_what_they_register() {
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
        assert_eq!(reg.owner("db.migrate"), Some("sc-app"));
        assert_eq!(reg.owner("db.stats"), Some("sc-cmd-io"));
        assert_eq!(reg.owner("synth.check"), Some("sc-cmd-synth"));
        assert_eq!(reg.owner("dft.check"), Some("sc-cmd-synth"));
        assert_eq!(reg.owner("synthesize"), Some("sc-cmd-synth"));
        assert_eq!(reg.owner("no.such_command"), None);
        assert_eq!(reg.owner("pass.run"), Some("sc-cmd-pass"));
        assert_eq!(reg.owner("optimize"), Some("sc-cmd-timing"));
        assert_eq!(reg.owner("io.read_verilog"), Some("sc-cmd-io"));
        assert_eq!(reg.owner("design.flatten"), Some("sc-cmd-io"));
        for cmd in reg.commands() {
            let owner = reg.owner(cmd.meta().id).unwrap();
            assert!(
                owner == "sc-app" || owner == "sc-app (pending)" || owner.starts_with("sc-cmd-"),
                "{}",
                cmd.meta().id
            );
        }
    }

    #[test]
    fn standard_registry_builds() {
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
        for krate in registered() {
            for table in krate.codes {
                for c in *table {
                    assert!(reg.code(c.code.as_str()).is_some(), "{}", c.code.as_str());
                }
            }
        }
        for c in [
            "API0001", "DB0001", "DB0106", "SCL0001", "LB0030", "KRN0001", "APP0001", "WRD0101",
            "BIT0201", "WRK0103", "SAT0001",
        ] {
            assert!(reg.codes().any(|i| i.code.as_str() == c), "{c}");
        }
        for k in [
            "run.seed",
            "run.threads",
            "run.work_budget",
            "diag.policy",
            "diag.deny_warnings",
            "word.onehot_conflicts",
            "worker.hang_guard",
        ] {
            assert!(reg.knob(k).is_some(), "{k}");
        }
    }

    fn demo_registry(extra: bool) -> Registry {
        let mut reg = Registry::new();
        reg.add_knobs(vec![KnobDef {
            name: "demo.k".into(),
            doc: "Demo.".into(),
            ty: KnobType::Int { min: 0, max: 10 },
            default: KnobValue::Int(5),
            provenance: Provenance::Proposed,
            stability: Stability::Stable,
            class: KnobClass::Semantic,
        }]);
        if extra {
            reg.add_knobs(vec![knob("demo.z", KnobValue::Int(1))]);
        }
        reg.finish().unwrap()
    }

    #[test]
    fn schema_hash_golden() {
        let reg = demo_registry(false);
        let defs: Vec<&KnobDef> = reg.knobs().collect();
        let bytes = craft_api::json::canonical_bytes(&serde_json::to_value(defs).unwrap());
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            r#"[{"class":"semantic","default":5,"doc":"Demo.","name":"demo.k","provenance":"proposed","stability":"stable","ty":{"int":{"max":10,"min":0}}}]"#
        );
        assert_eq!(
            reg.schema_hash(),
            "blake3:e347948d358cc459d1642777ee8fcc20e1e738953722f11bcded6b8921010d51"
        );
    }

    #[test]
    fn schema_hash_is_stable() {
        assert_eq!(
            demo_registry(false).schema_hash(),
            demo_registry(false).schema_hash()
        );
        assert_ne!(
            demo_registry(false).schema_hash(),
            demo_registry(true).schema_hash()
        );
    }

    #[test]
    fn duplicate_command_rejected() {
        let r = with(vec![meta("a.b"), meta("a.b")]);
        assert_eq!(code_of(r), "APP0002");
    }

    #[test]
    fn invalid_command_id_rejected() {
        assert_eq!(code_of(with(vec![meta("No.dot")])), "APP0001");
    }

    #[test]
    fn a_command_of_the_flow_may_be_one_word() {
        assert!(with(vec![meta("read")]).is_ok());
    }

    #[test]
    fn typo_namespace_rejected() {
        let mut m = meta("a.b");
        m.knobs = &["dmeo"];
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("demo.x", KnobValue::Int(1))]);
        reg.add(Box::new(Cmd(m)));
        assert_eq!(code_of(reg.finish()), "APP0008");
        let mut ok = meta("a.b");
        ok.knobs = &["demo"];
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("demo.x", KnobValue::Int(1))]);
        reg.add(Box::new(Cmd(ok)));
        assert!(reg.finish().is_ok());
    }

    /// A registry with the API codes, so a command can list `API0001`.
    fn with_codes(cmds: Vec<CommandMeta>) -> Result<Registry, Diagnostic> {
        let mut reg = Registry::new();
        reg.add_codes(craft_api::diag::CODES);
        for m in cmds {
            reg.add(Box::new(Cmd(m)));
        }
        reg.finish()
    }

    #[test]
    fn command_without_description_is_refused() {
        let mut m = meta("a.b");
        m.description = "";
        let e = with(vec![m]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0020");
        assert!(e.message.contains("`a.b`"), "{}", e.message);
        let mut blank = meta("a.b");
        blank.description = "  
 ";
        assert_eq!(code_of(with(vec![blank])), "APP0020");
        let mut no_summary = meta("a.b");
        no_summary.summary = "";
        assert_eq!(code_of(with(vec![no_summary])), "APP0026");
    }

    #[test]
    fn command_without_example_is_refused() {
        let mut m = meta("a.b");
        m.examples = &[];
        let e = with(vec![m]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0021");
        assert!(e.message.contains("`a.b`"), "{}", e.message);
        let mut empty = meta("a.b");
        empty.examples = const { &[craft_api::command::Example::command("", "x")] };
        assert_eq!(code_of(with(vec![empty])), "APP0027");
        let mut empty_body = meta("a.b");
        empty_body.examples = const { &[craft_api::command::Example::script("Title", " ")] };
        assert_eq!(code_of(with(vec![empty_body])), "APP0027");
    }

    #[derive(Deserialize, JsonSchema)]
    struct Bare {
        /// Documented.
        said: i64,
        silent: i64,
    }

    struct BareCmd;

    impl Command<Ctx> for BareCmd {
        type Params = Bare;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            meta("a.bare")
        }

        fn run(&self, _: &mut Ctx, p: Bare) -> Result<(), Diagnostic> {
            let _ = (p.said, p.silent);
            Ok(())
        }
    }

    #[test]
    fn undocumented_param_is_refused() {
        let mut reg = Registry::new();
        reg.add(Box::new(BareCmd));
        let e = reg.finish().err().unwrap();
        assert_eq!(e.code().as_str(), "APP0022");
        assert!(
            e.message.contains("`a.bare`") && e.message.contains("`silent`"),
            "{}",
            e.message
        );
    }

    #[test]
    fn unknown_diagnostic_code_is_refused() {
        let mut ok = meta("a.b");
        ok.diagnostics = &["API0001", "API0002"];
        assert!(with_codes(vec![ok]).is_ok());
        let mut bad = meta("a.b");
        bad.diagnostics = &["API0001", "ZZZ9999"];
        let e = with_codes(vec![bad]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0023");
        assert!(e.message.contains("ZZZ9999"), "{}", e.message);
        let mut twice = meta("a.b");
        twice.diagnostics = &["API0001", "API0001"];
        assert_eq!(code_of(with_codes(vec![twice])), "APP0028");
    }

    #[test]
    fn unknown_see_also_is_refused() {
        let mut ok = meta("a.b");
        ok.see_also = &["c.d"];
        assert!(with(vec![ok, meta("c.d")]).is_ok());
        let mut bad = meta("a.b");
        bad.see_also = &["c.zzz"];
        let e = with(vec![bad, meta("c.d")]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0024");
        assert!(e.message.contains("c.zzz"), "{}", e.message);
        let mut itself = meta("a.b");
        itself.see_also = &["a.b"];
        let e = with(vec![itself]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0029");
        assert!(e.message.contains("`a.b` lists itself"), "{}", e.message);
    }

    #[test]
    fn duplicate_see_also_is_refused() {
        let mut twice = meta("a.b");
        twice.see_also = &["c.d", "c.d"];
        let e = with(vec![twice, meta("c.d")]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0030");
        assert!(e.message.contains("`c.d` twice"), "{}", e.message);
    }

    #[test]
    fn duplicate_phase_is_app0031() {
        let mut ok = meta("a.b");
        ok.phases = &["init", "solve"];
        assert!(with(vec![ok]).is_ok());
        let mut twice = meta("a.b");
        twice.phases = &["init", "solve", "init"];
        let e = with(vec![twice]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0031");
        assert!(
            e.message.contains("`a.b`") && e.message.contains("`init`"),
            "{}",
            e.message
        );
    }

    #[test]
    fn a_progress_unit_needs_a_listed_phase_app0033() {
        let mut ok = meta("a.b");
        ok.phases = &["init"];
        ok.optional_phases = &["solve"];
        ok.progress = &[("init", "modules"), ("solve", "iterations")];
        assert!(with(vec![ok]).is_ok());
        let mut unknown = meta("a.b");
        unknown.phases = &["init"];
        unknown.progress = &[("other", "modules")];
        let e = with(vec![unknown]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0033");
        assert!(e.message.contains("`other`"), "{}", e.message);
        let mut twice = meta("a.b");
        twice.phases = &["init"];
        twice.progress = &[("init", "modules"), ("init", "nodes")];
        assert_eq!(with(vec![twice]).err().unwrap().code().as_str(), "APP0033");
    }

    #[test]
    fn a_phase_in_both_lists_is_app0031() {
        let mut ok = meta("a.b");
        ok.phases = &["init"];
        ok.optional_phases = &["solve"];
        assert!(with(vec![ok]).is_ok());
        let mut both = meta("a.b");
        both.phases = &["init", "solve"];
        both.optional_phases = &["solve"];
        let e = with(vec![both]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0031");
        assert!(e.message.contains("`solve`"), "{}", e.message);
    }

    #[test]
    fn a_servable_command_must_be_a_query_app0034() {
        let ok = meta("a.b").with_serving(craft_api::command::Serving::WithTimer);
        assert!(with(vec![ok]).is_ok());
        let mut bad = meta("a.b").with_serving(craft_api::command::Serving::Yes);
        bad.kind = CommandKind::Mutation;
        let e = with(vec![bad]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0034");
        assert!(e.message.contains("`a.b`"), "{}", e.message);
    }

    #[test]
    fn a_servable_command_must_write_no_file_app0035() {
        let mut bad = meta("a.b").with_serving(craft_api::command::Serving::Yes);
        bad.outputs = &["file"];
        let e = with(vec![bad]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0035");
        assert!(e.message.contains("`a.b`"), "{}", e.message);
    }

    #[test]
    fn a_summary_metric_of_a_value_that_crosses_steps_is_app0056() {
        let mut ok = meta("a.b");
        ok.summary_metrics = &["opt.buffer.repair.hier.builds", "hpwl"];
        assert!(with(vec![ok]).is_ok());
        for name in [
            "analysis.timing.work",
            "opt.repair_timing.timer.built",
            "opt.repair_timing.sync.rows",
        ] {
            let mut m = meta("a.b");
            m.summary_metrics = std::slice::from_ref(Box::leak(Box::new(name)));
            let e = with(vec![m]).err().unwrap();
            assert_eq!(e.code().as_str(), "APP0056", "{name}");
            assert!(e.message.contains(name), "{}", e.message);
        }
    }

    #[test]
    fn duplicate_summary_metric_is_app0032() {
        let mut ok = meta("a.b");
        ok.summary_metrics = &["hpwl", "overflow"];
        assert!(with(vec![ok]).is_ok());
        let mut twice = meta("a.b");
        twice.summary_metrics = &["hpwl", "hpwl"];
        let e = with(vec![twice]).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0032");
        assert!(
            e.message.contains("`a.b`") && e.message.contains("`hpwl`"),
            "{}",
            e.message
        );
    }

    #[test]
    fn knob_without_description_is_refused() {
        let mut k = knob("demo.x", KnobValue::Int(1));
        k.doc = " ".into();
        let mut reg = Registry::new();
        reg.add_knobs(vec![k]);
        let e = reg.finish().err().unwrap();
        assert_eq!(e.code().as_str(), "APP0025");
        assert!(e.message.contains("demo.x"), "{}", e.message);
    }

    #[test]
    fn reserved_id_rejected() {
        assert_eq!(code_of(with(vec![meta("flow.x")])), "APP0003");
        assert_eq!(code_of(with(vec![meta("run.x")])), "APP0003");
    }

    #[test]
    fn prefix_id_rejected() {
        assert_eq!(code_of(with(vec![meta("a.b"), meta("a.b.c")])), "APP0004");
        assert!(with(vec![meta("a.b"), meta("a.bc")]).is_ok());
    }

    #[test]
    fn knob_prefix_rejected() {
        let mut reg = Registry::new();
        reg.add_knobs(vec![
            knob("a.b", KnobValue::Int(1)),
            knob("a.b.c", KnobValue::Int(1)),
        ]);
        assert_eq!(code_of(reg.finish()), "APP0007");
    }

    #[test]
    fn knob_name_and_duplicate_rejected() {
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("Bad", KnobValue::Int(1))]);
        assert_eq!(code_of(reg.finish()), "APP0005");
        let mut reg = Registry::new();
        reg.add_knobs(vec![
            knob("a.b", KnobValue::Int(1)),
            knob("a.b", KnobValue::Int(1)),
        ]);
        assert_eq!(code_of(reg.finish()), "APP0006");
    }

    #[test]
    fn bad_knob_default_rejected() {
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("a.b", KnobValue::Int(11))]);
        assert_eq!(code_of(reg.finish()), "APP0009");
    }

    #[test]
    fn duplicate_code_rejected() {
        let mut reg = Registry::new();
        reg.add_codes(craft_api::diag::CODES);
        reg.add_codes(craft_api::diag::CODES);
        assert_eq!(code_of(reg.finish()), "APP0011");
    }

    #[test]
    fn invalid_code_rejected() {
        let bad = [CodeInfo {
            code: craft_api::diag::Code::error("x1"),
            summary: "s",
            explanation: "e",
        }];
        let mut reg = Registry::new();
        reg.add_codes(&bad);
        assert_eq!(code_of(reg.finish()), "APP0010");
    }

    #[test]
    fn bad_input_param_rejected() {
        let with_inputs = |inputs: &'static [&'static str]| {
            let mut m = meta("a.b");
            m.inputs = inputs;
            code_of(with(vec![m]))
        };
        assert_eq!(with_inputs(&["nope"]), "APP0012");
        assert_eq!(with_inputs(&["count"]), "APP0012");
        assert_eq!(with_inputs(&["nested"]), "APP0012");
        assert_eq!(with_inputs(&["file"]), "");
        assert_eq!(with_inputs(&["opt"]), "");
        assert_eq!(with_inputs(&["list"]), "");
        let mut m = meta("a.b");
        m.outputs = &["file", "opt", "list"];
        assert!(with(vec![m]).is_ok());
    }

    #[test]
    fn nested_input_paths() {
        let with_inputs = |inputs: &'static [&'static str]| {
            let mut m = meta("a.b");
            m.inputs = inputs;
            code_of(with(vec![m]))
        };
        assert_eq!(with_inputs(&["nested.x"]), "");
        assert_eq!(with_inputs(&["maybe.x"]), "");
        assert_eq!(with_inputs(&["libs[].path"]), "");
        assert_eq!(with_inputs(&["libs[].corners"]), "");
        // Not strings, not fields, or a wrong form.
        assert_eq!(with_inputs(&["libs[].count"]), "APP0012");
        assert_eq!(with_inputs(&["libs[].nope"]), "APP0012");
        assert_eq!(with_inputs(&["libs.path"]), "APP0012");
        assert_eq!(with_inputs(&["nested[].x"]), "APP0012");
        assert_eq!(with_inputs(&["nested.x[]"]), "APP0012");
        assert_eq!(with_inputs(&["libs[]"]), "APP0012");
        assert_eq!(with_inputs(&["libs"]), "APP0012");
        assert_eq!(with_inputs(&["nested..x"]), "APP0012");
        let mut m = meta("a.b");
        m.outputs = &["libs[].path"];
        assert!(with(vec![m]).is_ok());
    }

    const ALL: [&str; 7] = [
        "file",
        "opt",
        "list",
        "nested.x",
        "libs[].path",
        "libs[].corners",
        "maybe.x",
    ];

    fn plain(list: &'static [&'static str]) -> Result<Registry, Diagnostic> {
        let mut m = meta("a.b");
        m.plain_strings = list;
        with(vec![m])
    }

    #[test]
    fn unclassified_string_param_rejected() {
        let code = |f: fn(CommandMeta) -> CommandMeta| code_of(with(vec![f(meta("a.b"))]));
        // `file`, `opt` and `list` are strings; each must be an input, an output or plain.
        assert_eq!(code(|m| m.with_plain_strings(&[])), "APP0017");
        // Only `file` is unclassified.
        assert_eq!(
            code(|m| m.with_plain_strings(&[
                "opt",
                "list",
                "nested.x",
                "libs[].path",
                "libs[].corners",
                "maybe.x"
            ])),
            "APP0017"
        );
        // All are classified, plain or as a file.
        assert!(plain(&ALL).is_ok());
        let mut m = meta("a.b").with_plain_strings(&["opt", "list", "nested.x", "maybe.x"]);
        m.inputs = &["libs[].path", "libs[].corners"];
        m.outputs = &["file"];
        assert!(with(vec![m]).is_ok());
        let e = plain(&[]).err().unwrap();
        assert!(
            e.message.contains("`a.b`") && e.message.contains("`file`"),
            "{}",
            e.message
        );
    }

    #[test]
    fn unclassified_nested_string_rejected() {
        let cases: [(&'static [&'static str], &str); 4] = [
            (
                &[
                    "file",
                    "opt",
                    "list",
                    "libs[].path",
                    "libs[].corners",
                    "maybe.x",
                ],
                "nested.x",
            ),
            (
                &[
                    "file",
                    "opt",
                    "list",
                    "nested.x",
                    "libs[].corners",
                    "maybe.x",
                ],
                "libs[].path",
            ),
            (
                &["file", "opt", "list", "nested.x", "libs[].path", "maybe.x"],
                "libs[].corners",
            ),
            (
                &[
                    "file",
                    "opt",
                    "list",
                    "nested.x",
                    "libs[].path",
                    "libs[].corners",
                ],
                "maybe.x",
            ),
        ];
        for (list, field) in cases {
            let e = plain(list).err().unwrap();
            assert_eq!(e.code().as_str(), "APP0018", "{field}");
            assert!(
                e.message.contains("`a.b`") && e.message.contains(&format!("`{field}`")),
                "{}",
                e.message
            );
        }
        // A listed top-level name does not classify a nested field of the same name.
        let e = plain(&["file", "opt", "list", "nested", "libs", "maybe"])
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), "APP0018");
    }

    /// A command whose only param is `T`, with no declared files.
    struct Shaped<T>(std::marker::PhantomData<fn() -> T>);

    impl<T: serde::de::DeserializeOwned + JsonSchema + 'static> Command<Ctx> for Shaped<T> {
        type Params = T;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "a.shaped",
                "A test command.",
                CommandKind::Query,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
        }

        fn run(&self, _: &mut Ctx, _: T) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    /// Like `Shaped`, with a given meta.
    struct MetaShaped<T>(CommandMeta, std::marker::PhantomData<fn() -> T>);

    impl<T: serde::de::DeserializeOwned + JsonSchema + 'static> Command<Ctx> for MetaShaped<T> {
        type Params = T;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            self.0
        }

        fn run(&self, _: &mut Ctx, _: T) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    /// Like `Shaped`, with `plain_strings` declared.
    struct PlainShaped<T>(std::marker::PhantomData<fn() -> T>, &'static [&'static str]);

    impl<T: serde::de::DeserializeOwned + JsonSchema + 'static> Command<Ctx> for PlainShaped<T> {
        type Params = T;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "a.plain",
                "A test command.",
                CommandKind::Query,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_plain_strings(self.1)
        }

        fn run(&self, _: &mut Ctx, _: T) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    fn plain_shaped<T: serde::de::DeserializeOwned + JsonSchema + 'static>(
        plain: &'static [&'static str],
    ) -> Result<Registry, Diagnostic> {
        let mut reg = Registry::new();
        reg.add(Box::new(PlainShaped::<T>(std::marker::PhantomData, plain)));
        reg.finish()
    }

    fn shaped<T: serde::de::DeserializeOwned + JsonSchema + 'static>()
    -> Result<Registry, Diagnostic> {
        let mut reg = Registry::new();
        reg.add(Box::new(Shaped::<T>(std::marker::PhantomData)));
        reg.finish()
    }

    #[expect(dead_code, reason = "only the schemas are read")]
    mod shapes {
        use super::*;

        #[derive(Deserialize, JsonSchema)]
        pub struct Item {
            /// The path.
            path: String,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct OptList {
            /// The libs.
            libs: Option<Vec<Item>>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct ListOfOpt {
            /// The libs.
            libs: Vec<Option<Item>>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct ListOfList {
            /// The libs.
            libs: Vec<Vec<Item>>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct MapParam {
            /// The by name.
            by_name: std::collections::BTreeMap<String, String>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct MapOfObjects {
            /// The by name.
            by_name: std::collections::BTreeMap<String, Item>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct TupleParam {
            /// The pair.
            pair: (String, u32),
        }

        #[derive(Deserialize, JsonSchema)]
        pub enum Choice {
            Unit,
            Fields { path: String },
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct EnumParam {
            /// The choice.
            choice: Choice,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct Flat {
            #[serde(flatten)]
            extra: std::collections::BTreeMap<String, String>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct Tree {
            /// The label.
            label: String,
            /// The children.
            children: Vec<Tree>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct TreeParam {
            /// The root.
            root: Tree,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L7 {
            /// The s.
            s: String,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L6 {
            /// The n.
            n: L7,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L5 {
            /// The n.
            n: L6,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L4 {
            /// The n.
            n: L5,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L3 {
            /// The n.
            n: L4,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L2 {
            /// The n.
            n: L3,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L1 {
            /// The n.
            n: L2,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct L0 {
            /// The n.
            n: L1,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct Deep {
            /// The n.
            n: L0,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct NoStrings {
            /// The counts.
            counts: std::collections::BTreeMap<String, u32>,
            /// The pair.
            pair: (u32, u32),
            /// The grid.
            grid: Vec<Vec<u32>>,
            /// The mode.
            mode: Mode,
        }

        #[derive(Deserialize, JsonSchema)]
        pub enum Mode {
            A,
            B,
        }
    }

    use shapes::*;

    #[test]
    fn optional_and_listed_objects_are_walked() {
        // `Option<Vec<_>>` has the schema type `["array","null"]`; it must be walked.
        for e in [shaped::<OptList>(), shaped::<ListOfOpt>()] {
            let e = e.err().unwrap();
            assert_eq!(e.code().as_str(), "APP0018");
            assert!(e.message.contains("`libs[].path`"), "{}", e.message);
        }
        // A declared path through them resolves; a list of lists has no such path.
        let value = |s: schemars::Schema| s.to_value();
        assert!(is_file_param(
            &value(schemars::schema_for!(OptList)),
            "libs[].path"
        ));
        assert!(is_file_param(
            &value(schemars::schema_for!(ListOfOpt)),
            "libs[].path"
        ));
        assert!(!is_file_param(
            &value(schemars::schema_for!(ListOfList)),
            "libs[].path"
        ));
    }

    #[test]
    fn shapes_that_hold_strings_are_refused() {
        let cases = [
            (shaped::<MapParam>(), "by_name", "a map"),
            (shaped::<MapOfObjects>(), "by_name", "a map"),
            (shaped::<TupleParam>(), "pair", "a tuple"),
            (shaped::<EnumParam>(), "choice", "an enum with fields"),
            (shaped::<ListOfList>(), "libs", "a list of lists"),
            (shaped::<TreeParam>(), "root.children", "a recursive type"),
            (shaped::<Deep>(), "n.n.n.n.n.n.n.n", "too deeply"),
        ];
        for (r, field, why) in cases {
            let e = r.err().unwrap();
            assert_eq!(e.code().as_str(), "APP0019", "{field}: {}", e.message);
            assert!(
                e.message.contains("`a.shaped`")
                    && e.message.contains(&format!("`{field}`"))
                    && e.message.contains(why),
                "{field}: {}",
                e.message
            );
        }
        // A flattened map is a map at the top level.
        let e = shaped::<Flat>().err().unwrap();
        assert_eq!(e.code().as_str(), "APP0019");
        assert!(e.message.contains("the top level"), "{}", e.message);
        // Shapes without strings need no classification.
        assert!(shaped::<NoStrings>().is_ok());
    }

    #[expect(dead_code, reason = "only the schemas are read")]
    mod refs {
        use super::*;

        /// A newtype: a string behind a `$ref`.
        #[derive(Deserialize, JsonSchema)]
        pub struct Name(String);

        #[derive(Deserialize, JsonSchema)]
        pub struct TopName {
            /// The name.
            name: Name,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct TopOptName {
            /// The name.
            name: Option<Name>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct TopNames {
            /// The names.
            names: Vec<Name>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct Inner {
            /// The name.
            name: Name,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct NestedName {
            /// The inner.
            inner: Inner,
        }

        /// Without doc comments: `{"type": "string", "enum": [...]}`.
        #[derive(Deserialize, JsonSchema)]
        pub enum Plain {
            A,
            B,
        }

        /// With doc comments: a `oneOf` of constants.
        #[derive(Deserialize, JsonSchema)]
        pub enum Documented {
            /// The first.
            A,
            /// The second.
            B,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct Enums {
            /// The plain.
            plain: Plain,
            /// The documented.
            documented: Documented,
            /// The maybe.
            maybe: Option<Plain>,
            /// The list.
            list: Vec<Documented>,
            /// The inner.
            inner: EnumInner,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct EnumInner {
            /// The mode.
            mode: Plain,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct TopValue {
            /// The any.
            any: serde_json::Value,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct TopOptValue {
            /// The any.
            any: Option<serde_json::Value>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct ListValue {
            /// The any.
            any: Vec<serde_json::Value>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct ValueInside {
            /// The n.
            n: ValueField,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct ValueField {
            /// The any.
            any: serde_json::Value,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct ValueInList {
            /// The items.
            items: Vec<ValueField>,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct NestedFirst {
            /// The a.
            a: Inner,
            /// The z.
            z: String,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct StringThenValue {
            /// The a.
            a: String,
            /// The z.
            z: serde_json::Value,
        }

        #[derive(Deserialize, JsonSchema)]
        pub struct ValueMap {
            /// The any.
            any: std::collections::BTreeMap<String, serde_json::Value>,
        }
    }

    #[test]
    fn top_level_ref_strings_are_classified_like_nested_ones() {
        use refs::*;
        // A newtype or a list of newtypes at the top level is a string param: `APP0017`.
        for r in [
            shaped::<TopName>(),
            shaped::<TopOptName>(),
            shaped::<TopNames>(),
        ] {
            let e = r.err().unwrap();
            assert_eq!(e.code().as_str(), "APP0017", "{}", e.message);
        }
        // A newtype below an object is nested: `APP0018`.
        let e = shaped::<NestedName>().err().unwrap();
        assert_eq!(e.code().as_str(), "APP0018");
        assert!(e.message.contains("`inner.name`"), "{}", e.message);
        // A declared path reaches a newtype, so it can be an input or an output.
        let value = |s: schemars::Schema| s.to_value();
        assert!(is_file_param(
            &value(schemars::schema_for!(TopName)),
            "name"
        ));
        assert!(is_file_param(
            &value(schemars::schema_for!(TopOptName)),
            "name"
        ));
        assert!(is_file_param(
            &value(schemars::schema_for!(TopNames)),
            "names"
        ));
        assert!(is_file_param(
            &value(schemars::schema_for!(NestedName)),
            "inner.name"
        ));
        // Declared plain, they register.
        assert!(plain_shaped::<TopName>(&["name"]).is_ok());
        assert!(plain_shaped::<TopNames>(&["names"]).is_ok());
        assert!(plain_shaped::<NestedName>(&["inner.name"]).is_ok());
    }

    #[test]
    fn closed_enums_need_no_classification() {
        // A closed set of values cannot be a file path, in either form schemars emits, as
        // an option, as a list, and below an object.
        assert!(shaped::<refs::Enums>().is_ok());
    }

    #[test]
    fn open_schemas_are_refused() {
        use refs::*;
        let cases = [
            (shaped::<TopValue>(), "any"),
            (shaped::<TopOptValue>(), "any"),
            (shaped::<ListValue>(), "any"),
            (shaped::<ValueInside>(), "n.any"),
            (shaped::<ValueInList>(), "items[].any"),
        ];
        for (r, field) in cases {
            let e = r.err().unwrap();
            assert_eq!(e.code().as_str(), "APP0019", "{field}: {}", e.message);
            assert!(
                e.message.contains(&format!("`{field}`"))
                    && e.message.contains("serde_json::Value"),
                "{field}: {}",
                e.message
            );
        }
        // A map of values is a map.
        let e = shaped::<ValueMap>().err().unwrap();
        assert_eq!(e.code().as_str(), "APP0019");
        assert!(e.message.contains("a map"), "{}", e.message);
        // An open schema at the root, as the whole params type.
        for r in [
            shaped::<serde_json::Value>(),
            shaped::<Option<serde_json::Value>>(),
            shaped::<Vec<serde_json::Value>>(),
        ] {
            let e = r.err().unwrap();
            assert_eq!(e.code().as_str(), "APP0019", "{}", e.message);
            assert!(
                e.message.contains("the top level") && e.message.contains("serde_json::Value"),
                "{}",
                e.message
            );
        }
    }

    #[test]
    fn classification_errors_have_a_fixed_order() {
        use refs::*;
        // A top-level string (`APP0017`) comes before a nested one (`APP0018`), whatever the
        // field order.
        let e = shaped::<NestedFirst>().err().unwrap();
        assert_eq!(e.code().as_str(), "APP0017");
        assert!(e.message.contains("`z`"), "{}", e.message);
        // A shape error (`APP0019`) comes before an unclassified string.
        let e = shaped::<StringThenValue>().err().unwrap();
        assert_eq!(e.code().as_str(), "APP0019");
        assert!(e.message.contains("`z`"), "{}", e.message);
    }

    #[test]
    fn enum_is_not_an_input() {
        // A closed enum is not a file, so declaring it as an input is `APP0012`.
        let code = |f: fn(CommandMeta) -> CommandMeta| {
            let mut reg = Registry::new();
            let m = f(CommandMeta::new(
                "a.enums",
                "A test command.",
                CommandKind::Query,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help());
            reg.add(Box::new(MetaShaped::<refs::Enums>(
                m,
                std::marker::PhantomData,
            )));
            code_of(reg.finish())
        };
        assert_eq!(code(|m| m.with_outputs(&["plain"])), "APP0012");
        assert_eq!(code(|m| m.with_outputs(&["documented"])), "APP0012");
        assert_eq!(code(|m| m.with_outputs(&["inner.mode"])), "APP0012");
    }

    use craft_api::fact::Fact;

    fn mutation(f: impl FnOnce(&mut CommandMeta)) -> String {
        let mut m = meta("a.b");
        m.kind = CommandKind::Mutation;
        f(&mut m);
        code_of(with(vec![m]))
    }

    #[test]
    fn provides_and_invalidates_same_fact() {
        let c = mutation(|m| {
            m.provides = &[Fact::Placed, Fact::Legal];
            m.invalidates = &[Fact::Legal];
        });
        assert_eq!(c, "APP0013");
        let ok = mutation(|m| {
            m.requires = &[Fact::Placed];
            m.provides = &[Fact::Placed];
            m.invalidates = &[Fact::Legal];
        });
        assert_eq!(ok, "");
    }

    #[test]
    fn query_cannot_change_facts() {
        let query = |f: fn(&mut CommandMeta)| {
            let mut m = meta("a.b");
            f(&mut m);
            code_of(with(vec![m]))
        };
        assert_eq!(query(|m| m.provides = &[Fact::Placed]), "APP0014");
        assert_eq!(query(|m| m.invalidates = &[Fact::Placed]), "APP0014");
        assert_eq!(query(|m| m.requires = &[Fact::Placed]), "");
    }

    #[test]
    fn duplicate_fact_rejected() {
        assert_eq!(
            mutation(|m| m.requires = &[Fact::Placed, Fact::Placed]),
            "APP0015"
        );
        assert_eq!(
            mutation(|m| m.provides = &[Fact::Netlist, Fact::Netlist]),
            "APP0015"
        );
        assert_eq!(
            mutation(|m| m.invalidates = &[Fact::Legal, Fact::Legal]),
            "APP0015"
        );
    }
}
