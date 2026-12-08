//! Typed and type-erased commands.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::diag::{CodeInfo, Diagnostic};
use crate::fact::{Fact, FrameFacts};
use crate::knob::KnobDef;

/// Whether a command reads or changes the design.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    /// Reads only.
    Query,
    /// Changes the design.
    Mutation,
}

/// How settled a command or knob is.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    /// Covered by compatibility promises.
    Stable,
    /// May change without notice.
    Experimental,
}

/// How an example is run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExampleKind {
    /// The arguments of one `siliconcraft` command line, after `siliconcraft`, for example
    /// `db stats`. `$HD` stands for the directory of the sky130 files (`SC_SKY130_HD`).
    Command(&'static str),
    /// The text of a Tcl flow script (commands and options, one step per call, `-label` for the
    /// step path), run with `siliconcraft run flow.tcl`. A design lives in one process, so a
    /// command that needs a design is shown in a script.
    Script(&'static str),
}

/// What an example needs from the host, besides the repository files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExampleNeeds {
    /// Nothing: it runs wherever `cargo xtask ci` runs.
    Nothing,
    /// The pinned slang worker (`SC_WORKERS`), which the `synth` shell has. The recorded
    /// output is checked there; the gate runs the check in that shell.
    Worker,
    /// The pinned slang worker and the pinned equivalence tools (`SC_WORKERS` and
    /// `SC_EQUIV_TOOLS`), which the `synth` shell has. The recorded output is
    /// checked there; the gate runs the check in that shell.
    EquivTools,
}

/// One runnable example of a command. The expected output is never written here: it is
/// recorded by running the example (`cargo xtask help-examples --bless`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Example {
    /// A short title, for example `Legalise every cell`.
    pub title: &'static str,
    /// What to run.
    pub kind: ExampleKind,
    /// What it needs from the host.
    pub needs: ExampleNeeds,
    /// The knobs of the whole run that a script example needs, as `--set` takes them
    /// (`name=value`): a script sets its other knobs itself (`knob set`), but not one that the
    /// run fixes before the script starts, such as `run.threads`.
    pub set: &'static [&'static str],
}

impl Example {
    /// An example that is one command line (the arguments after `siliconcraft`).
    #[must_use]
    pub const fn command(title: &'static str, args: &'static str) -> Self {
        Self {
            title,
            kind: ExampleKind::Command(args),
            needs: ExampleNeeds::Nothing,
            set: &[],
        }
    }

    /// An example that is a Tcl flow script.
    #[must_use]
    pub const fn script(title: &'static str, body: &'static str) -> Self {
        Self {
            title,
            kind: ExampleKind::Script(body),
            needs: ExampleNeeds::Nothing,
            set: &[],
        }
    }

    /// The same example, run with these knobs of the whole run (`name=value`, as `--set` takes
    /// them).
    #[must_use]
    pub const fn with_set(mut self, set: &'static [&'static str]) -> Self {
        self.set = set;
        self
    }

    /// The same example, marked as needing the slang worker.
    #[must_use]
    pub const fn with_worker(mut self) -> Self {
        self.needs = ExampleNeeds::Worker;
        self
    }

    /// The same example, marked as needing the slang worker and the equivalence tools.
    #[must_use]
    pub const fn with_equiv_tools(mut self) -> Self {
        self.needs = ExampleNeeds::EquivTools;
        self
    }
}

/// Whether the viewer server may run a command on a served view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Serving {
    /// The server does not run it.
    No,
    /// The server runs it; it reads no timer of the view.
    Yes,
    /// The server runs it; it reads the served timer.
    WithTimer,
    /// The server runs it on the result of a served job of the view, which the command names
    /// for its parameters ([`Command::served_job`]): the first request starts the job, and the
    /// server answers with the job's state until the result is ready.
    Job,
}

/// Static facts about a command.
///
/// Other crates build it with [`CommandMeta::new`] and the `with_*` methods, so a new
/// field cannot be skipped by a struct literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CommandMeta {
    /// The command id, for example `place.global`. See [`valid_id`].
    pub id: &'static str,
    /// One-line summary.
    pub summary: &'static str,
    /// A few paragraphs of plain text: what the command does, when to use it and what it
    /// changes. Paragraphs are separated by a blank line. The registry refuses an empty
    /// description (`APP0020`).
    pub description: &'static str,
    /// Runnable examples. The registry refuses a command without one (`APP0021`).
    pub examples: &'static [Example],
    /// Ids of related commands. An unknown id is refused (`APP0024`).
    pub see_also: &'static [&'static str],
    /// The diagnostic codes the command can raise. An unregistered code is refused
    /// (`APP0023`).
    pub diagnostics: &'static [&'static str],
    /// Query or mutation.
    pub kind: CommandKind,
    /// True if the command can be undone.
    pub undoable: bool,
    /// True if the command can be cancelled while running.
    pub cancellable: bool,
    /// Stability level.
    pub stability: Stability,
    /// The knob namespaces the command reads. A knob matches a namespace when
    /// its name equals it or starts with it plus `.`, for example
    /// `&["place.global", "kernel.backend.place_density"]`. Only these knobs,
    /// plus `run.seed` and `diag`, go into the step's checkpoint hash.
    pub knobs: &'static [&'static str],
    /// The params that are paths of files the command reads, as field paths. A field path
    /// is a top-level param name (`path`), or field names joined by `.` into an object
    /// (`design.sdc`), where `[]` after a field name stands for every element of a list of
    /// objects (`libs[].path`; the last field has no `[]`). The last field is a `string`,
    /// optional `string` or array-of-`string` property of the params schema. A param that
    /// holds a string below a map, a tuple, a list of lists, an enum with fields, a
    /// recursive type or an open schema (`serde_json::Value`) is refused (`APP0019`). A string
    /// behind a `$ref` (a newtype) is a string and can be a path.
    pub inputs: &'static [&'static str],
    /// The params that are paths of files the command writes. Same forms as `inputs`.
    pub outputs: &'static [&'static str],
    /// The `string`, optional `string` or array-of-`string` params that are not file
    /// paths, for example a module name. Same field paths as `inputs`. The registry
    /// requires every such param, at the top level (`APP0017`) and inside objects and lists
    /// of objects (`APP0018`), to be in `inputs`, `outputs` or here, so a file param cannot
    /// be left out of the step hash by mistake. A string behind a `$ref` counts. An enum with
    /// a closed set of values does not: it cannot be a file path.
    pub plain_strings: &'static [&'static str],
    /// The design facts that must hold before the command runs.
    pub requires: &'static [Fact],
    /// The design facts that hold after the command runs.
    pub provides: &'static [Fact],
    /// The design facts the command breaks. A fact it neither provides nor invalidates
    /// is kept.
    pub invalidates: &'static [Fact],
    /// The facts of the body of the command before its passes: what it reads and makes before
    /// the first pass runs. Empty for a command without passes. With `epilogue` and the passes
    /// of the command's default pipeline it adds up to `requires`, `provides` and `invalidates`
    /// (`APP0046`).
    pub prologue: FrameFacts,
    /// The facts of the body of the command after its last pass.
    pub epilogue: FrameFacts,
    /// The phases the command opens with `Live::phase`, in the order it opens them. A name
    /// twice is refused (`APP0031`). The terminal view lists them before they start.
    pub phases: &'static [&'static str],
    /// Phases the command opens only in some runs (a mixed-size placement, a timer). They
    /// are allowed to `Live::phase` like the others, but the terminal view shows one only
    /// once it opens. A name in both lists, or twice, is refused (`APP0031`).
    pub optional_phases: &'static [&'static str],
    /// The unit of the progress a phase reports with `Live::progress`, as `(phase, unit)`:
    /// `("map", "modules")`. A phase that is not listed here reports none, and the terminal
    /// view draws no bar for it. The phase must be in `phases` or `optional_phases`
    /// (`APP0033`).
    pub progress: &'static [(&'static str, &'static str)],
    /// The metrics shown on the result line of a step and in the status line, in order. A
    /// name twice is refused (`APP0032`).
    pub summary_metrics: &'static [&'static str],
    /// The analyses (by `Analysis::NAME`) the command leases from the analysis manager. A value
    /// of one of them stays after the step before this command, brought to the epoch of the
    /// design, so the command finds it ready; the values no next step names are dropped at the
    /// end of their step.
    pub analyses: &'static [&'static str],
    /// Whether the viewer server may run the command on a served view (`POST
    /// /v1/{cid}/cmd/{id}`) and whether it then reads the served timer. Only a query can be
    /// served (`APP0034`).
    pub serving: Serving,
    /// True if the command never adds, moves or removes cells or nets, or if it keeps the power
    /// intent record valid itself. The runner refuses a mutation without it when the design has
    /// a power intent record that the mutation cannot keep valid (`PWI0014`). Default false. A
    /// command that sets it says why in the doc comment of its meta. A query never needs it.
    pub keeps_power_intent: bool,
}

impl CommandMeta {
    /// Creates the meta of a command. The arguments are what the author must decide:
    /// the identity, the kind, the stability, the knob namespaces and the input files,
    /// because the checkpoint hash covers them.
    ///
    /// The other fields start as follows; set them with the `with_*` methods.
    /// - `undoable` and `cancellable` are false: a command claims neither until it
    ///   implements it.
    /// - `outputs`, `plain_strings`, `requires`, `provides` and `invalidates` are
    ///   empty: the command writes no files, and has no string param that is not a
    ///   file. The registry rejects a string param that is in none of `inputs`,
    ///   `outputs` and `plain_strings` (`APP0017`; `APP0018` for a string inside an object
    ///   or a list of objects, `APP0019` for a param shape that cannot be classified).
    /// - `description` is empty, and `examples`, `see_also` and `diagnostics` are empty. The
    ///   registry refuses a command with no description or no example (`APP0020`, `APP0021`).
    /// - `phases` and `summary_metrics` are empty.
    /// - the step contract is empty: it has no required, provided or invalidated fact.
    #[must_use]
    pub const fn new(
        id: &'static str,
        summary: &'static str,
        kind: CommandKind,
        stability: Stability,
        knobs: &'static [&'static str],
        inputs: &'static [&'static str],
    ) -> Self {
        Self {
            id,
            summary,
            description: "",
            examples: &[],
            see_also: &[],
            diagnostics: &[],
            kind,
            undoable: false,
            cancellable: false,
            stability,
            knobs,
            inputs,
            outputs: &[],
            plain_strings: &[],
            requires: &[],
            provides: &[],
            invalidates: &[],
            prologue: FrameFacts::NONE,
            epilogue: FrameFacts::NONE,
            phases: &[],
            optional_phases: &[],
            progress: &[],
            summary_metrics: &[],
            analyses: &[],
            serving: Serving::No,
            keeps_power_intent: false,
        }
    }

    /// Declares that the command keeps the power intent record valid. See
    /// [`CommandMeta::keeps_power_intent`].
    #[must_use]
    pub const fn with_keeps_power_intent(mut self) -> Self {
        self.keeps_power_intent = true;
        self
    }

    /// Sets how the viewer server may run the command. See [`CommandMeta::serving`].
    #[must_use]
    pub const fn with_serving(mut self, serving: Serving) -> Self {
        self.serving = serving;
        self
    }

    /// Whether the viewer server may run the command. See [`CommandMeta::serving`].
    #[must_use]
    pub const fn servable(&self) -> bool {
        !matches!(self.serving, Serving::No)
    }

    /// Whether a servable command reads the served timer: the server then answers `202` or `409`
    /// with the timer state until the timer is ready.
    #[must_use]
    pub const fn needs_timer(&self) -> bool {
        matches!(self.serving, Serving::WithTimer)
    }

    /// Sets the description.
    #[must_use]
    pub const fn with_description(mut self, description: &'static str) -> Self {
        self.description = description;
        self
    }

    /// Sets the examples.
    #[must_use]
    pub const fn with_examples(mut self, examples: &'static [Example]) -> Self {
        self.examples = examples;
        self
    }

    /// Sets the related commands.
    #[must_use]
    pub const fn with_see_also(mut self, see_also: &'static [&'static str]) -> Self {
        self.see_also = see_also;
        self
    }

    /// Sets the diagnostic codes the command can raise.
    #[must_use]
    pub const fn with_diagnostics(mut self, diagnostics: &'static [&'static str]) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    /// Sets a one-line description and one example, so a fixture command of a test passes the
    /// help checks of the registry.
    #[cfg(feature = "testing")]
    #[must_use]
    pub const fn with_stub_help(self) -> Self {
        self.with_description("A test command.")
            .with_examples(const { &[Example::command("Run it", "t run")] })
    }

    /// Sets whether the command can be undone.
    #[must_use]
    pub const fn with_undoable(mut self, undoable: bool) -> Self {
        self.undoable = undoable;
        self
    }

    /// Sets whether the command can be cancelled while running.
    #[must_use]
    pub const fn with_cancellable(mut self, cancellable: bool) -> Self {
        self.cancellable = cancellable;
        self
    }

    /// Sets the params that are paths of files the command writes.
    #[must_use]
    pub const fn with_outputs(mut self, outputs: &'static [&'static str]) -> Self {
        self.outputs = outputs;
        self
    }

    /// Sets the string params that are not file paths.
    #[must_use]
    pub const fn with_plain_strings(mut self, plain_strings: &'static [&'static str]) -> Self {
        self.plain_strings = plain_strings;
        self
    }

    /// Sets the phases of the command. See [`CommandMeta::phases`].
    #[must_use]
    pub const fn with_phases(mut self, phases: &'static [&'static str]) -> Self {
        self.phases = phases;
        self
    }

    /// Sets the optional phases of the command. See [`CommandMeta::optional_phases`].
    #[must_use]
    pub const fn with_optional_phases(mut self, phases: &'static [&'static str]) -> Self {
        self.optional_phases = phases;
        self
    }

    /// Sets the progress units of the phases. See [`CommandMeta::progress`].
    #[must_use]
    pub const fn with_progress(
        mut self,
        progress: &'static [(&'static str, &'static str)],
    ) -> Self {
        self.progress = progress;
        self
    }

    /// Sets the analyses the command leases. See [`CommandMeta::analyses`].
    #[must_use]
    pub const fn with_analyses(mut self, names: &'static [&'static str]) -> Self {
        self.analyses = names;
        self
    }

    /// Sets the summary metrics of the command. See [`CommandMeta::summary_metrics`].
    #[must_use]
    pub const fn with_summary(mut self, names: &'static [&'static str]) -> Self {
        self.summary_metrics = names;
        self
    }

    /// Sets the facts of the body of the command around its passes (see
    /// [`CommandMeta::prologue`]).
    #[must_use]
    pub const fn with_frame(mut self, prologue: FrameFacts, epilogue: FrameFacts) -> Self {
        self.prologue = prologue;
        self.epilogue = epilogue;
        self
    }

    /// Sets the step contract: the facts required before, provided after and
    /// invalidated by the command.
    #[must_use]
    pub const fn with_facts(
        mut self,
        requires: &'static [Fact],
        provides: &'static [Fact],
        invalidates: &'static [Fact],
    ) -> Self {
        self.requires = requires;
        self.provides = provides;
        self.invalidates = invalidates;
        self
    }
}

/// A command with typed parameters and output. `C` is the context it runs in.
pub trait Command<C>: Send + Sync {
    /// The parameter type.
    type Params: DeserializeOwned + JsonSchema;
    /// The output type.
    type Output: Serialize + JsonSchema;

    /// Static facts about the command.
    fn meta(&self) -> CommandMeta;

    /// Runs the command.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if the command fails.
    fn run(&self, ctx: &mut C, params: Self::Params) -> Result<Self::Output, Diagnostic>;

    /// The key of the served job whose result a run with `params` reads, for a command served
    /// with [`Serving::Job`]; `None` for any other command.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] when `params` cannot be served (a file to write, for example).
    fn served_job(&self, params: &Self::Params) -> Result<Option<String>, Diagnostic> {
        let _ = params;
        Ok(None)
    }
}

/// A command seen through JSON, for the registry, CLI, bindings and GUI.
pub trait ErasedCommand<C>: Send + Sync {
    /// Static facts about the command.
    fn meta(&self) -> CommandMeta;

    /// JSON schema of the parameters, with sorted keys.
    fn params_schema(&self) -> serde_json::Value;

    /// JSON schema of the output, with sorted keys.
    fn output_schema(&self) -> serde_json::Value;

    /// Checks typed parameters without running the command.
    ///
    /// # Errors
    /// Returns `API0001` with the same decoder detail as execution.
    fn validate_json(&self, params: &serde_json::Value) -> Result<(), Diagnostic>;

    /// [`Command::served_job`] on JSON parameters.
    ///
    /// # Errors
    /// Returns code `API0001` if the parameters do not match the schema, or the command's own
    /// diagnostic when they cannot be served.
    fn served_job_json(&self, params: &serde_json::Value) -> Result<Option<String>, Diagnostic>;

    /// Runs the command on JSON parameters.
    ///
    /// # Errors
    /// Returns code `API0001` if the parameters do not match the schema, or
    /// the command's own diagnostic if it fails.
    fn run_json(
        &self,
        ctx: &mut C,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic>;
}

impl<C, T: Command<C>> ErasedCommand<C> for T {
    fn meta(&self) -> CommandMeta {
        Command::meta(self)
    }

    fn params_schema(&self) -> serde_json::Value {
        crate::json::sorted(&schemars::schema_for!(T::Params).to_value())
    }

    fn output_schema(&self) -> serde_json::Value {
        crate::json::sorted(&schemars::schema_for!(T::Output).to_value())
    }

    fn validate_json(&self, params: &serde_json::Value) -> Result<(), Diagnostic> {
        decode_params::<T::Params>(params.clone()).map(|_| ())
    }

    fn served_job_json(&self, params: &serde_json::Value) -> Result<Option<String>, Diagnostic> {
        let p = decode_params::<T::Params>(params.clone())?;
        self.served_job(&p)
    }

    fn run_json(
        &self,
        ctx: &mut C,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        let params = decode_params(params)?;
        let out = self.run(ctx, params)?;
        serde_json::to_value(out).map_err(|e| Diagnostic::new(crate::diag::API0002, e.to_string()))
    }
}

fn decode_params<T: serde::de::DeserializeOwned>(
    params: serde_json::Value,
) -> Result<T, Diagnostic> {
    serde_json::from_value(params).map_err(|e| Diagnostic::new(crate::diag::API0001, e.to_string()))
}

/// A place to register commands.
pub trait Registry<C> {
    /// Names the crate whose entry registers what follows. The loop that calls the entries of
    /// the crates calls it before each entry, and the registry stamps the commands added after
    /// it with that crate. A command crate cannot name itself: the stamp is the entry's, never a
    /// name that a command declares.
    fn enter(&mut self, krate: &'static str);

    /// Adds a command.
    fn add(&mut self, cmd: Box<dyn ErasedCommand<C>>);

    /// Adds knob definitions.
    fn add_knobs(&mut self, defs: Vec<KnobDef>);

    /// Adds diagnostic code descriptions.
    fn add_codes(&mut self, codes: &[CodeInfo]);
}

/// One crate's codes: the crate name, what the codes are for and its code tables.
pub struct CrateCodes {
    /// The crate name, which is also its directory under `crates`.
    pub krate: &'static str,
    /// What the codes are for.
    pub about: &'static str,
    /// The code tables of the crate.
    pub codes: &'static [&'static [CodeInfo]],
}

/// The entry of a crate that registers commands: its codes and the function that adds its
/// commands. `A` is what the function needs besides the registry (the build id).
pub struct CrateEntry<C, A> {
    /// The crate name, which is also its directory under `crates`. The registry stamps the
    /// commands of `register` with it.
    pub krate: &'static str,
    /// What the crate registers.
    pub about: &'static str,
    /// The code tables of the crate.
    pub codes: &'static [&'static [CodeInfo]],
    /// Adds the commands of the crate.
    pub register: fn(&mut dyn Registry<C>, &A),
}

/// True if `id` matches `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$`.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    valid_dotted(id, 2)
}

/// True if `id` is a command id: `valid_id`, or one word of `[a-z][a-z0-9_]*` (`read`,
/// `elaborate`, `synthesize`: the commands of the flow).
#[must_use]
pub fn valid_command_id(id: &str) -> bool {
    valid_dotted(id, 1)
}

fn valid_dotted(id: &str, least: usize) -> bool {
    let mut parts = 0;
    for part in id.split('.') {
        let b = part.as_bytes();
        let ok = b.first().is_some_and(u8::is_ascii_lowercase)
            && b.iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_');
        if !ok {
            return false;
        }
        parts += 1;
    }
    parts >= least
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::{CODES, CodeInfo};
    use crate::knob::KnobDef;
    use schemars::JsonSchema;
    use serde::Deserialize;
    use serde_json::json;

    struct Counter(i64);

    #[derive(Deserialize, JsonSchema)]
    struct AddParams {
        by: i64,
    }

    struct Add;

    impl Command<Counter> for Add {
        type Params = AddParams;
        type Output = i64;

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "test.add",
                "Adds to the counter.",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_undoable(true)
        }

        fn run(&self, ctx: &mut Counter, params: AddParams) -> Result<i64, Diagnostic> {
            ctx.0 += params.by;
            Ok(ctx.0)
        }
    }

    #[test]
    fn new_defaults() {
        let m = CommandMeta::new(
            "a.b",
            "d",
            CommandKind::Mutation,
            Stability::Stable,
            &["k"],
            &["i"],
        );
        assert_eq!(
            (m.id, m.summary, m.knobs, m.inputs),
            ("a.b", "d", &["k"][..], &["i"][..])
        );
        assert!(!m.undoable);
        assert!(!m.cancellable);
        assert_eq!(m.outputs, &[] as &[&str]);
        assert_eq!(m.plain_strings, &[] as &[&str]);
        assert!(m.requires.is_empty() && m.provides.is_empty() && m.invalidates.is_empty());
        let m = m
            .with_undoable(true)
            .with_cancellable(true)
            .with_outputs(&["o"]);
        assert!(m.undoable && m.cancellable);
        assert_eq!(m.outputs, &["o"]);
    }

    #[test]
    fn run_json_happy_path() {
        let mut ctx = Counter(0);
        let out = Add.run_json(&mut ctx, json!({"by": 2})).unwrap();
        assert_eq!(out, json!(2));
        assert_eq!(ctx.0, 2);
    }

    #[test]
    fn run_json_bad_params() {
        let mut ctx = Counter(0);
        let err = Add.run_json(&mut ctx, json!({"by": "x"})).unwrap_err();
        assert_eq!(err.code(), crate::diag::API0001);
        assert_eq!(ctx.0, 0);
    }

    #[test]
    fn validation_uses_the_execution_decoder_without_running() {
        let bad = json!({"by": "x"});
        let expected = Add.run_json(&mut Counter(0), bad.clone()).unwrap_err();
        let actual = Add.validate_json(&bad).unwrap_err();
        assert_eq!(actual.code(), expected.code());
        assert_eq!(actual.message, expected.message);
        assert!(actual.message.contains("invalid type"));
        Add.validate_json(&json!({"by": 2})).unwrap();
    }

    #[test]
    fn schemas_have_sorted_keys() {
        for v in [Add.params_schema(), Add.output_schema()] {
            assert_eq!(
                serde_json::to_vec(&v).unwrap(),
                crate::json::canonical_bytes(&v)
            );
        }
    }

    #[test]
    fn params_schema_has_property() {
        assert!(!Add.params_schema()["properties"]["by"].is_null());
    }

    #[test]
    fn registry_takes_boxed_commands() {
        struct Names(Vec<&'static str>);
        impl Registry<Counter> for Names {
            fn enter(&mut self, _krate: &'static str) {}
            fn add(&mut self, cmd: Box<dyn ErasedCommand<Counter>>) {
                self.0.push(cmd.meta().id);
            }
            fn add_knobs(&mut self, defs: Vec<KnobDef>) {
                self.0.extend(defs.iter().map(|_| "knob"));
            }
            fn add_codes(&mut self, codes: &[CodeInfo]) {
                self.0.extend(codes.iter().map(|_| "code"));
            }
        }
        let mut names = Names(Vec::new());
        names.add(Box::new(Add));
        names.add_knobs(Vec::new());
        names.add_codes(CODES);
        assert_eq!(names.0.len(), 1 + CODES.len());
        assert_eq!(names.0[0], "test.add");
    }

    #[test]
    fn valid_ids() {
        assert!(valid_id("place.global"));
        assert!(valid_id("a.b_c.d9"));
        assert!(!valid_id("Place.global"));
        assert!(!valid_id("place"));
        assert!(!valid_id("place..x"));
        assert!(!valid_id("place.9x"));
        assert!(!valid_id("place.x."));
        assert!(!valid_id(""));
        assert!(valid_command_id("synthesize"));
        assert!(valid_command_id("place.global"));
        assert!(!valid_command_id("Read"));
        assert!(!valid_command_id(""));
        assert!(!valid_command_id("a."));
    }
}
