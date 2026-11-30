//! Test commands and helpers shared by the `sc-app` integration tests.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::format_collect,
    reason = "the trace binary uses a part of this module; test code"
)]

use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::{Code, CodeInfo, Diagnostic};
use sc_api::event::{EventBuf, TaskKey};
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_app::codes::registered;
use sc_app::knobs::{DiagKnobs, RunKnobs};
use sc_app::prepare::RunOptions;
use sc_app::{BuildId, Registry};
use sc_db::tables::{MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const WARN: Code = Code::warning("TST0001");
const GREW: Code = Code::note("TST0002");
const SHUFFLED: Code = Code::note("TST0003");

const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: WARN,
        summary: "test warning",
        explanation: "Raised by `t.warn`. Severity: warning.",
    },
    CodeInfo {
        code: GREW,
        summary: "test note per instance",
        explanation: "Raised by `t.grow` for each instance. Severity: note.",
    },
    CodeInfo {
        code: SHUFFLED,
        summary: "test note per iteration",
        explanation: "Raised by `t.shuffle` for each iteration. Severity: note.",
    },
];

sc_api::knobs! {
    /// A semantic knob that only `t.level` declares.
    pub struct TstKnobs in "tst" {
        /// A level.
        level: i64 = 1, range(0, 100), proposed, stable, semantic;
    }
}

sc_api::knobs! {
    /// A semantic knob that `t.grow` declares, so it is on the chain of the main flow.
    pub struct ChnKnobs in "chn" {
        /// A depth.
        depth: i64 = 1, range(0, 100), proposed, stable, semantic;
    }
}

pub fn meta(
    id: &'static str,
    knobs: &'static [&'static str],
    requires: &'static [Fact],
    provides: &'static [Fact],
    inputs: &'static [&'static str],
) -> CommandMeta {
    CommandMeta::new(
        id,
        "A test command.",
        CommandKind::Mutation,
        Stability::Experimental,
        knobs,
        inputs,
    )
    .with_stub_help()
    .with_facts(requires, provides, &[])
}

/// The parameters of `t.grow`.
#[derive(Deserialize, JsonSchema)]
pub struct GrowParams {
    /// The number of instances.
    n: u32,
}

/// Adds `n` instances and one note per instance, from parallel tasks.
struct Grow;

impl Command<Ctx> for Grow {
    type Params = GrowParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        meta("t.grow", &["chn"], &[], &[Fact::Netlist], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: GrowParams) -> Result<u32, Diagnostic> {
        let step = ctx.env.step.clone();
        let mut t = ctx.db.begin();
        let top = t.add_module(&format!("top_{step}"));
        for k in 0..p.n {
            t.add_inst(&format!("{step}_{k}"), top, MasterRef::Module(top))?;
        }
        let _ = t.commit("grow");
        // Each task has its own buffer, pushed in completion order. Only the runner's sort
        // makes the output independent of the thread count.
        let bufs = Mutex::new(Vec::new());
        (0..p.n).into_par_iter().for_each(|i| {
            let mut b = EventBuf::default();
            b.diag(
                Some(TaskKey(u64::from(i))),
                Diagnostic::new(GREW, format!("added instance {i}")),
            );
            if i % 4096 == 0 {
                b.metric_in(
                    Some(TaskKey(u64::from(i))),
                    None,
                    "task_value",
                    f64::from(i),
                );
            }
            bufs.lock().unwrap().push(b);
        });
        for b in bufs.into_inner().unwrap() {
            ctx.env.events.append(b);
        }
        Ok(p.n)
    }
}

/// The parameters of `t.shuffle`.
#[derive(Deserialize, JsonSchema)]
pub struct ShuffleParams {
    /// The number of rounds.
    iters: u32,
}

/// Moves every instance to a random position, `iters` times.
struct Shuffle;

impl Command<Ctx> for Shuffle {
    type Params = ShuffleParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        meta("t.shuffle", &[], &[Fact::Netlist], &[Fact::Placed], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: ShuffleParams) -> Result<u32, Diagnostic> {
        for iter in 0..p.iters {
            let d = ctx.db.snapshot().design;
            let n = d.insts.len();
            let (mut x, mut y, mut status) =
                (d.insts.x.clone(), d.insts.y.clone(), d.insts.status.clone());
            let mut sum = 0.0;
            for i in 0..n {
                let mut r = ctx.env.rng(TaskKey((u64::from(iter) << 32) | u64::from(i)));
                let (a, b) = (r.next_u32() % 100_000, r.next_u32() % 100_000);
                x.set(i, i32::try_from(a).unwrap());
                y.set(i, i32::try_from(b).unwrap());
                status.set(i, PlaceStatus::Placed);
                sum += f64::from(a);
            }
            let mut t = ctx.db.begin();
            t.replace_place_columns(x, y, d.insts.orient.clone(), status)?;
            let _ = t.commit("shuffle");
            let spread = if n == 0 { 0.0 } else { sum / f64::from(n) };
            ctx.env.events.metric(Some(iter), "spread", spread);
            let mut note = Diagnostic::new(SHUFFLED, format!("iteration {iter}"));
            note.epoch = Some(ctx.db.snapshot().epoch);
            ctx.env.emit(note);
        }
        Ok(p.iters)
    }
}

/// The parameters of `t.read`.
#[derive(Deserialize, JsonSchema)]
pub struct ReadParams {
    /// The file to read.
    path: String,
}

/// Reads a file and returns its size.
struct Read;

impl Command<Ctx> for Read {
    type Params = ReadParams;
    type Output = u64;

    fn meta(&self) -> CommandMeta {
        meta("t.read", &[], &[], &[], &["path"])
    }

    fn run(&self, _: &mut Ctx, p: ReadParams) -> Result<u64, Diagnostic> {
        let bytes = std::fs::read(&p.path).map_err(|e| {
            Diagnostic::new(sc_format::IO0002, format!("cannot read `{}`: {e}", p.path))
        })?;
        Ok(u64::try_from(bytes.len()).unwrap())
    }
}

/// The parameters of the commands without any.
#[derive(Deserialize, JsonSchema)]
pub struct NoParams {}

/// Charges 10 work units.
struct Charge;

impl Command<Ctx> for Charge {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.charge", &[], &[], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        ctx.env.job.charge(10)
    }
}

/// Declares the knob namespace `tst` and does nothing.
struct Level;

impl Command<Ctx> for Level {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.level", &["tst"], &[], &[], &[])
    }

    fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// The Word IR and the Bit IR that `t.ir` sets, with one op, node and tag each.
pub fn sample_irs() -> (sc_word::WordIr, sc_bit::BitIr) {
    let region = Some(sc_core::id::DpRegionId::new(0));
    let mut word = sc_word::WordIr::new();
    let wm = word.add_module("top").unwrap();
    word.add_op(wm, sc_word::OpSpec::DontCare { width: 3 }, region, None)
        .unwrap();
    let mut bit = sc_bit::BitIr::new();
    let bm = bit.add_module("top");
    let a = bit.add_input(bm, "a", 0).unwrap();
    let b = bit.add_input(bm, "b", 0).unwrap();
    let and = bit.and(bm, a, b, region).unwrap();
    bit.add_output(bm, "y", 0, and).unwrap();
    (word, bit)
}

/// Adds a datapath region and sets a Word IR and a Bit IR that use it.
struct SetIr;

impl Command<Ctx> for SetIr {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.ir", &[], &[], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let (word, bit) = sample_irs();
        let mut t = ctx.db.begin();
        t.add_dp_region("mac");
        t.set_extension(Arc::new(word))?;
        t.set_extension(Arc::new(bit))?;
        let _ = t.commit("ir");
        Ok(())
    }
}

/// Commits one instance, then panics.
struct Panic;

impl Command<Ctx> for Panic {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.panic", &[], &[], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let mut t = ctx.db.begin();
        let m = t.add_module("panic_top");
        t.add_inst("panic_inst", m, MasterRef::Module(m))?;
        let _ = t.commit("panic");
        panic!("boom");
    }
}

/// What `t.env` saw in its environment.
#[derive(Serialize, JsonSchema)]
pub struct EnvSeen {
    pub scratch: String,
    pub identity: std::collections::BTreeMap<String, String>,
    pub stale: bool,
}

/// Reports the scratch folder and the worker identity of its environment. It leaves a
/// marker file, so a second run in the same folder shows whether the folder was cleaned.
struct SeeEnv;

impl Command<Ctx> for SeeEnv {
    type Params = NoParams;
    type Output = EnvSeen;

    fn meta(&self) -> CommandMeta {
        meta("t.env", &[], &[], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<EnvSeen, Diagnostic> {
        let scratch = ctx
            .env
            .scratch
            .clone()
            .expect("the step has a scratch folder");
        let workers = ctx
            .env
            .provided
            .get_ref::<sc_worker::Workers>()
            .expect("the step has the workers");
        let stale = scratch.join("marker").exists();
        std::fs::write(scratch.join("marker"), b"x").expect("the scratch folder exists");
        Ok(EnvSeen {
            scratch: scratch.display().to_string(),
            identity: workers.identity(),
            stale,
        })
    }
}

/// Emits the warning `TST0001`.
struct Warn;

impl Command<Ctx> for Warn {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.warn", &[], &[], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        ctx.env.emit(Diagnostic::new(WARN, "careful"));
        Ok(())
    }
}

/// The registry with the test commands.
pub fn registry() -> Arc<Registry> {
    registry_with(|_| {})
}

/// The registry with the test commands and those `extra` adds.
pub fn registry_with(extra: impl FnOnce(&mut Registry)) -> Arc<Registry> {
    let mut r = Registry::new();
    for krate in registered() {
        for table in krate.codes {
            r.add_codes(table);
        }
    }
    r.add_codes(CODES);
    r.add_knobs(RunKnobs::defs());
    r.add_knobs(DiagKnobs::defs());
    r.add_knobs(TstKnobs::defs());
    r.add_knobs(ChnKnobs::defs());
    r.add(Box::new(Grow));
    r.add(Box::new(Shuffle));
    r.add(Box::new(Read));
    r.add(Box::new(Charge));
    r.add(Box::new(Panic));
    r.add(Box::new(SetIr));
    r.add(Box::new(Warn));
    r.add(Box::new(SeeEnv));
    r.add(Box::new(Level));
    extra(&mut r);
    Arc::new(r.finish().unwrap())
}

/// A build id with a known commit.
pub fn build() -> BuildId {
    BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false)
}

/// Options with nothing selected, set or hermetic.
pub fn opts() -> RunOptions {
    RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build: build(),
        workers: sc_worker::Workers::default(),
    }
}

/// The main flow: `grow` (more than one 65 536-row chunk), `shuffle`, a branch `side`, a
/// disabled `off` and `tail`. `knobs` goes into the flow `[knobs]` table.
pub fn main_flow(knobs: &str) -> String {
    format!(
        r#"
[knobs]
{knobs}

[[step]]
path = "grow"
command = "t.grow"
params = {{ n = 70000 }}

[[step]]
path = "shuffle"
command = "t.shuffle"
params = {{ iters = 3 }}

[[step]]
path = "side"
command = "t.grow"
after = "grow"
params = {{ n = 10 }}

[[step]]
path = "off"
command = "t.grow"
enabled = false
params = {{ n = 5 }}

[[step]]
path = "tail"
command = "t.shuffle"
params = {{ iters = 1 }}
"#
    )
}

/// A flow of `(path, command, extra lines)` steps in file order.
pub fn flow_of(steps: &[(&str, &str, &str)]) -> String {
    steps
        .iter()
        .map(|(path, command, extra)| {
            format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\n{extra}\n")
        })
        .collect()
}

/// The `(iter, values)` of the rows or details of a loop.
pub type LoopValues = Vec<(u32, Vec<f64>)>;

/// Collects the stream of a run, for the tests that call commands on a context.
#[derive(Default)]
pub struct StreamLog {
    events: std::sync::Mutex<Vec<sc_app::stream::StreamEvent>>,
    /// The job to cancel when the first row of a loop arrives.
    cancel_on_row: std::sync::Mutex<Option<sc_kernel::Job>>,
}

impl sc_app::stream::StreamListener for StreamLog {
    fn event(&self, e: &sc_app::stream::StreamEvent) {
        if matches!(e, sc_app::stream::StreamEvent::Row { .. })
            && let Some(job) = self.cancel_on_row.lock().unwrap().take()
        {
            job.cancel();
        }
        self.events.lock().unwrap().push(e.clone());
    }
}

impl StreamLog {
    /// Cancels `job` when the first row of a loop arrives: the run stops at its next check, in the
    /// loop, after the round of that row.
    pub fn cancel_on_first_row(&self, job: sc_kernel::Job) {
        *self.cancel_on_row.lock().unwrap() = Some(job);
    }

    /// The events so far.
    pub fn events(&self) -> Vec<sc_app::stream::StreamEvent> {
        self.events.lock().unwrap().clone()
    }

    /// The phase marks of step `step`: `+a/b` when the phase `b` in `a` opens, `-a/b` when it
    /// closes.
    pub fn marks(&self, step: &str) -> Vec<String> {
        use sc_app::stream::{SpanKind, StreamEvent};
        let mut paths = std::collections::BTreeMap::<u64, String>::default();
        let mut out = Vec::new();
        for e in self.events() {
            match e {
                StreamEvent::Open {
                    step: s,
                    id,
                    parent,
                    span: SpanKind::Phase { name, .. },
                } => {
                    let path = match parent.and_then(|p| paths.get(&p)) {
                        Some(up) => format!("{up}/{name}"),
                        None => name,
                    };
                    if s == step {
                        out.push(format!("+{path}"));
                    }
                    paths.insert(id, path);
                }
                StreamEvent::Close { step: s, id } => {
                    if let Some(path) = paths.remove(&id)
                        && s == step
                    {
                        out.push(format!("-{path}"));
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The units that opened, in arrival order, each as `(name of the phase it is under, key)`.
    /// A unit whose parent is no open phase has the phase name `?`.
    pub fn units(&self) -> Vec<(String, String)> {
        use sc_app::stream::{SpanKind, StreamEvent};
        let mut phases = std::collections::BTreeMap::<u64, String>::default();
        let mut out = Vec::new();
        for e in self.events() {
            match e {
                StreamEvent::Open {
                    id,
                    span: SpanKind::Phase { name, .. },
                    ..
                } => {
                    phases.insert(id, name);
                }
                StreamEvent::Open {
                    parent,
                    span: SpanKind::Unit { key },
                    ..
                } => {
                    let phase = parent.and_then(|p| phases.get(&p)).cloned();
                    out.push((phase.unwrap_or_else(|| "?".to_owned()), key));
                }
                _ => {}
            }
        }
        out
    }

    /// The rows, stops and details of the loops of `kind` in arrival order: `(iter, values)`
    /// of each row, the stop codes, and `(iter, values)` of each detail.
    pub fn loop_events(&self, kind: &str) -> (LoopValues, Vec<String>, LoopValues) {
        use sc_app::stream::StreamEvent;
        let (mut rows, mut stops, mut details) = (Vec::new(), Vec::new(), Vec::new());
        for e in self.events() {
            match e {
                StreamEvent::Row {
                    kind: k,
                    iter,
                    values,
                    ..
                } if k == kind => rows.push((iter, values)),
                StreamEvent::Stop { kind: k, code, .. } if k == kind => stops.push(code),
                StreamEvent::Detail {
                    kind: k,
                    iter,
                    values,
                    ..
                } if k == kind => details.push((iter, values)),
                _ => {}
            }
        }
        (rows, stops, details)
    }

    /// The phases step `step` opened, as paths, in order.
    pub fn phases(&self, step: &str) -> Vec<String> {
        self.marks(step)
            .into_iter()
            .filter_map(|m| m.strip_prefix('+').map(str::to_owned))
            .collect()
    }

    /// The counts, each with the unit of the innermost open phase: `(unit, done, total)`.
    pub fn counts(&self) -> Vec<(String, u64, u64)> {
        use sc_app::stream::{SpanKind, StreamEvent};
        let mut open: Vec<(u64, String)> = Vec::new();
        let mut out = Vec::new();
        for e in self.events() {
            match e {
                StreamEvent::Open {
                    id,
                    span: SpanKind::Phase { unit, .. },
                    ..
                } => open.push((id, unit)),
                StreamEvent::Close { id, .. } => open.retain(|(i, _)| *i != id),
                StreamEvent::Count { done, total, .. } => {
                    let unit = open.last().map(|(_, u)| u.clone()).unwrap_or_default();
                    out.push((unit, done, total));
                }
                _ => {}
            }
        }
        out
    }
}

/// A live handle for the step `step` that runs `command` of `reg` (with the phase lists and
/// units of its meta), whose stream goes to `log`. The run is registered while the `step` span
/// opens; its spans and events keep their run after that.
pub fn live_to(
    reg: &Registry,
    step: &str,
    command: &str,
    log: &Arc<StreamLog>,
) -> sc_api::live::Live {
    sc_app::trace::ensure_subscriber();
    let run = sc_app::stream::RunLayer::register(
        sc_app::stream::next_run_id(),
        vec![Arc::clone(log) as Arc<dyn sc_app::stream::StreamListener>],
    );
    let m = reg
        .command(if stage_of(command).is_some() { "synthesize" } else { command })
        .unwrap()
        .meta();
    sc_api::live::Live::for_step(
        run.id(),
        step.to_owned(),
        command,
        m.phases,
        m.optional_phases,
        m.progress,
    )
}

/// The `synthesize` stage that a step of a synthesis test names. The stages are not commands;
/// a test names one by its former id and the helper runs it as a one-stage window of
/// `synthesize` and returns the output of the stage.
pub fn stage_of(id: &str) -> Option<&'static str> {
    Some(match id {
        "synth.lower" => "lower",
        "synth.remove_unread" => "dce",
        "synth.logic_opt" => "logic_opt",
        "synth.clock_gating" => "clock_gating",
        "synth.datapath" => "datapath",
        "synth.map" => "map",
        "design.uniquify" => "uniquify",
        "synth.insert_ties" => "ties",
        _ => return None,
    })
}

/// Runs a command by id; a stage id runs that stage of `synthesize` alone.
pub trait RunId {
    /// Runs `id` with `params` and returns its output (the output of the stage for a stage id).
    fn run_id(
        &self,
        id: &str,
        ctx: &mut Ctx,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic>;
}

impl RunId for Registry {
    fn run_id(
        &self,
        id: &str,
        ctx: &mut Ctx,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        let Some(stage) = stage_of(id) else {
            return self.command(id).unwrap().run_json(ctx, params);
        };
        // A stage takes no params of its own; a param a test gives reaches `synthesize`, which
        // refuses it as an unknown field.
        let mut window = serde_json::json!({"from": stage, "to": stage});
        if let Some(extra) = params.as_object() {
            window.as_object_mut().unwrap().extend(extra.clone());
        }
        let out = self
            .command("synthesize")
            .unwrap()
            .run_json(ctx, window)?;
        Ok(out[stage].clone())
    }
}
