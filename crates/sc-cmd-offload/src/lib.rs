//! The offload commands: submit a job to an engine on another host, follow it, fetch its
//! outputs, cancel it and remove it. The runtime is `craft_worker::offload`.

pub mod config;
mod view;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use craft_worker::codes;
use craft_worker::offload::job::printable;
use craft_worker::offload::{self, Host, InputSpec, JobId, JobState, Limits, Resources, Source};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::view::{FetchedView, JobView};

/// The job id of the example job `copy` of the help examples (the request is fixed, so its id is).
macro_rules! example_copy_job {
    () => {
        "7cb858bf0b2b1e29289aa7acdd10c83fe9886dbb25e754ad29e3ae4e8af32cf1"
    };
}

/// The job id of the example job `count` of the help examples.
macro_rules! example_count_job {
    () => {
        "5e24d7817b4c9ad76b286a760575af1076bb3175c5a17325eebc82d78fb113f7"
    };
}

/// The most progress records one waiting step makes.
const PROGRESS_RECORDS: u32 = 4096;

/// Adds the offload commands to `reg`.
pub fn register(reg: &mut dyn craft_api::command::Registry<Ctx>) {
    reg.add(Box::new(SubmitCmd));
    reg.add(Box::new(AttachCmd));
    reg.add(Box::new(StatusCmd));
    reg.add(Box::new(FetchCmd));
    reg.add(Box::new(CancelCmd));
    reg.add(Box::new(CleanCmd));
    reg.add(Box::new(HostsCmd));
}

fn default_poll() -> u64 {
    2
}
fn default_true() -> bool {
    true
}
fn default_threads() -> u32 {
    1
}

/// An input of a request: exactly one of `path`, `blake3` and `from`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputParam {
    /// The input name the engine knows it by (`A-Z a-z 0-9 . _ -`).
    pub name: String,
    /// A local file, sent to the store of the host when it lacks it.
    #[serde(default)]
    pub path: Option<String>,
    /// An object already in the store of the host, by its blake3 hash.
    #[serde(default)]
    pub blake3: Option<String>,
    /// An output of a done job of the host: `<job id>:<output name>`.
    #[serde(default)]
    pub from: Option<String>,
}

impl InputParam {
    fn spec(&self) -> Result<InputSpec, Diagnostic> {
        let source = match (&self.path, &self.blake3, &self.from) {
            (Some(p), None, None) => Source::Path(PathBuf::from(p)),
            (None, Some(h), None) => {
                if !offload::job::is_hex_hash(h) {
                    return Err(bad_request(format!(
                        "input `{}`: `blake3` is not 64 lower-case hex digits",
                        self.name
                    )));
                }
                Source::Stored(offload::Hash::from_hex(h).map_err(|e| bad_request(e.to_string()))?)
            }
            (None, None, Some(f)) => {
                let Some((job, output)) = f.split_once(':') else {
                    return Err(bad_request(format!(
                        "input `{}`: `from` is `<job id>:<output name>`",
                        self.name
                    )));
                };
                Source::From {
                    job: JobId::parse(job)?,
                    output: output.to_owned(),
                }
            }
            _ => {
                return Err(bad_request(format!(
                    "input `{}` needs exactly one of `path`, `blake3` and `from`",
                    self.name
                )));
            }
        };
        Ok(InputSpec {
            name: self.name.clone(),
            source,
        })
    }
}

/// The parameters of `offload.submit`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitParams {
    /// The offload configuration file; when absent, the file named by `SC_OFFLOAD_CONFIG`, else
    /// `siliconcraft/offload.toml` under `XDG_CONFIG_HOME`, else under `$HOME/.config`.
    #[serde(default)]
    pub config: Option<String>,
    /// The host alias of the offload configuration.
    pub host: String,
    /// The engine name of the host.
    pub engine: String,
    /// The inputs, as a JSON list of `{ "name": ..., "path": ... }` (a local file),
    /// `{ "name": ..., "blake3": ... }` (an object in the store of the host) or
    /// `{ "name": ..., "from": "<job id>:<output>" }` (an output of a done job of the host).
    #[serde(default)]
    pub inputs: Vec<InputParam>,
    /// The engine parameters as the text of a JSON object (`{}` when absent).
    #[serde(default)]
    pub params: Option<String>,
    /// The wall-clock limit of the job in seconds; the far side stops the job then. None
    /// when absent.
    #[serde(default)]
    pub wall_s: Option<u64>,
    /// The iteration budget of the engine. None when absent.
    #[serde(default)]
    pub iterations: Option<u64>,
    /// GPUs to ask for (default 0).
    #[serde(default)]
    pub gpus: u32,
    /// CPU threads to ask for (default 1).
    #[serde(default = "default_threads")]
    pub threads: u32,
    /// Wait for the job to end (default true). Without it the command returns once the job is
    /// started; `offload.attach` follows it.
    #[serde(default = "default_true")]
    pub wait: bool,
    /// Seconds between two probes while waiting, 1 or more (default 2).
    #[serde(default = "default_poll")]
    pub poll_s: u64,
    /// A local directory for all outputs and `result.json` once the job is done. Nothing is
    /// fetched when absent.
    #[serde(default)]
    pub out: Option<String>,
    /// While waiting, print one line per new progress step on standard error (default false).
    #[serde(default)]
    pub print_progress: bool,
}

/// One input of a submitted request.
#[derive(Debug, Serialize, JsonSchema)]
pub struct InputView {
    /// The input name.
    pub name: String,
    /// Where it came from: `path <file>`, `blake3 <hash>` or `from <job>:<output>`.
    pub source: String,
    /// Its blake3 hash.
    pub blake3: String,
    /// Its size in bytes.
    pub bytes: u64,
    /// `<format> v<version>` when it is a document of a format.
    pub format: Option<String>,
    /// The column files its manifest names.
    pub columns: usize,
}

/// The output of `offload.submit`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SubmitOutput {
    /// The job id.
    pub job: String,
    /// `started`, `reused`, `attached` or `rerun`.
    pub how: String,
    /// The engine pid of a started job.
    pub pid: Option<u32>,
    /// The inputs of the request.
    pub inputs: Vec<InputView>,
    /// The inputs sent to the store (by hash).
    pub sent: Vec<String>,
    /// The inputs the store already had.
    pub present: Vec<String>,
    /// The bytes sent.
    pub bytes_sent: u64,
    /// The state at the end (after the wait, or right after the start).
    pub state: Option<JobView>,
    /// The fetched outputs.
    pub fetched: Vec<FetchedView>,
}

/// The parameters of a command on one job.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobParams {
    /// The offload configuration file; when absent, the file named by `SC_OFFLOAD_CONFIG`, else
    /// `siliconcraft/offload.toml` under `XDG_CONFIG_HOME`, else under `$HOME/.config`.
    #[serde(default)]
    pub config: Option<String>,
    /// The host alias.
    pub host: String,
    /// The job id (64 lower-case hex digits).
    pub job: String,
}

/// The parameters of `offload.attach`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachParams {
    /// The offload configuration file; when absent, the file named by `SC_OFFLOAD_CONFIG`, else
    /// `siliconcraft/offload.toml` under `XDG_CONFIG_HOME`, else under `$HOME/.config`.
    #[serde(default)]
    pub config: Option<String>,
    /// The host alias.
    pub host: String,
    /// The job id.
    pub job: String,
    /// Seconds between two probes, 1 or more (default 2).
    #[serde(default = "default_poll")]
    pub poll_s: u64,
    /// A local directory for all outputs and `result.json` once the job is done.
    #[serde(default)]
    pub out: Option<String>,
    /// Print one line per new progress step on standard error (default false).
    #[serde(default)]
    pub print_progress: bool,
}

/// The output of `offload.attach`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AttachOutput {
    /// The state at the end.
    pub state: JobView,
    /// The fetched outputs.
    pub fetched: Vec<FetchedView>,
}

/// The parameters of `offload.fetch`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FetchParams {
    /// The offload configuration file; when absent, the file named by `SC_OFFLOAD_CONFIG`, else
    /// `siliconcraft/offload.toml` under `XDG_CONFIG_HOME`, else under `$HOME/.config`.
    #[serde(default)]
    pub config: Option<String>,
    /// The host alias.
    pub host: String,
    /// The job id.
    pub job: String,
    /// The outputs to fetch; all when absent.
    #[serde(default)]
    pub outputs: Vec<String>,
    /// The local directory.
    pub out: String,
}

/// The output of `offload.fetch`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FetchOutput {
    /// The fetched outputs.
    pub fetched: Vec<FetchedView>,
}

/// The parameters of `offload.hosts`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostsParams {
    /// The offload configuration file; when absent, the file named by `SC_OFFLOAD_CONFIG`, else
    /// `siliconcraft/offload.toml` under `XDG_CONFIG_HOME`, else under `$HOME/.config`.
    #[serde(default)]
    pub config: Option<String>,
    /// Run `true` on each host to see that it can be reached (default false).
    #[serde(default)]
    pub probe: bool,
}

/// One engine of a host.
#[derive(Debug, Serialize, JsonSchema)]
pub struct EngineView {
    /// The engine name.
    pub name: String,
    /// The pinned version, when the manifest reads.
    pub version: Option<String>,
    /// The command on the far side.
    pub entry: Vec<String>,
    /// The diagnostic message when the manifest does not read.
    pub error: Option<String>,
}

/// One host.
#[derive(Debug, Serialize, JsonSchema)]
pub struct HostView {
    /// The alias.
    pub alias: String,
    /// `local` or `ssh`.
    pub transport: String,
    /// The ssh target.
    pub ssh: Option<String>,
    /// The remote root.
    pub root: String,
    /// The engines.
    pub engines: Vec<EngineView>,
    /// With `probe`: true when `true` ran on the host.
    pub reachable: Option<bool>,
    /// With `probe`: the message when it did not.
    pub error: Option<String>,
}

/// The output of `offload.hosts`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct HostsOutput {
    /// The configuration file.
    pub config: String,
    /// The hosts in alias order.
    pub hosts: Vec<HostView>,
}

fn bad_request(msg: String) -> Diagnostic {
    Diagnostic::new(codes::OFFLOAD_BAD_REQUEST, msg)
}

/// Opens host `alias` of the configuration `config` and emits the note of the defaults it
/// takes (`WRK0228`).
/// Refuses a poll interval of 0 before anything is sent.
fn check_poll(poll_s: u64) -> Result<(), Diagnostic> {
    if poll_s == 0 {
        return Err(bad_request("`poll_s` must be at least 1".to_owned()));
    }
    Ok(())
}

fn open(ctx: &mut Ctx, config: Option<&str>, alias: &str) -> Result<Host, Diagnostic> {
    let loaded = config::load(config)?;
    open_loaded(ctx, &loaded, alias)
}

fn open_loaded(ctx: &mut Ctx, loaded: &config::Loaded, alias: &str) -> Result<Host, Diagnostic> {
    let hc = loaded.host_config(alias)?;
    if let Some(note) = hc.defaults_note(alias) {
        ctx.env.events.diag(None, note);
    }
    hc.open(alias, ctx.env.job.clone())
}

/// Waits for the job, records its progress as metrics, and fetches all outputs into `out`.
fn follow(
    ctx: &mut Ctx,
    host: &Host,
    id: &JobId,
    poll_s: u64,
    out: Option<&str>,
    print: bool,
) -> Result<(JobView, Vec<FetchedView>), Diagnostic> {
    let job = ctx.env.job.clone();
    let events = &mut ctx.env.events;
    let mut records = 0u32;
    let mut last: Option<JobState> = None;
    let mut seen_step = None;
    let mut on_progress = |s: &JobState| {
        let p = s.status.as_ref().and_then(|x| x.progress.as_ref());
        if let Some(p) = p
            && seen_step != Some(p.step)
            && records < PROGRESS_RECORDS
        {
            seen_step = Some(p.step);
            records += 1;
            let iter = u32::try_from(p.step).ok();
            #[allow(
                clippy::cast_precision_loss,
                reason = "a step count, shown as a metric"
            )]
            events.metric(iter, "offload.step", p.step as f64);
            for (k, v) in &p.metrics {
                if let Some(x) = v.as_f64()
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    events.metric(iter, &format!("offload.progress.{k}"), x);
                }
            }
        }
        if print {
            print_progress(s);
        }
        last = Some(s.clone());
    };
    let poll = Duration::from_secs(poll_s);
    offload::wait(host, id, poll, &job, &mut on_progress)?;
    let state = match last {
        Some(s) => s,
        None => offload::status(host, id)?,
    };
    let fetched = match out {
        Some(dir) => offload::fetch(host, id, &[], Path::new(dir))?
            .iter()
            .map(FetchedView::of)
            .collect(),
        None => Vec::new(),
    };
    Ok((JobView::of(&host.alias, &state), fetched))
}

/// One line on standard error for a progress change of a job: the interactive view of a wait
/// that can last hours. Nothing reads it back; the metrics above are the record.
#[allow(
    clippy::print_stderr,
    reason = "the progress line of an interactive wait"
)]
fn print_progress(s: &JobState) {
    let short = &s.id.as_str()[..12];
    let p = s.status.as_ref().and_then(|x| x.progress.as_ref());
    let mut line = format!(
        "offload {short} {} {}s",
        s.phase.as_str(),
        s.elapsed_s.unwrap_or(0)
    );
    if let Some(p) = p {
        let _ = write!(line, " step {}", p.step);
        if let Some(of) = p.of {
            let _ = write!(line, " of {of}");
        }
        for (k, v) in &p.metrics {
            let _ = write!(line, " {}={}", printable(k), printable(&v.to_string()));
        }
    }
    if let Some(m) = s.status.as_ref().and_then(|x| x.message.as_deref())
        && !m.is_empty()
    {
        let _ = write!(
            line,
            " ({})",
            printable(&m.chars().take(120).collect::<String>())
        );
    }
    eprintln!("{line}");
}

struct SubmitCmd;

impl Command<Ctx> for SubmitCmd {
    type Params = SubmitParams;
    type Output = SubmitOutput;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "offload.submit",
            "Run a job of an engine on another host",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["config", "inputs[].path"],
        )
        .with_outputs(&["out"])
        .with_plain_strings(&["host", "engine", "inputs[].name", "inputs[].blake3", "inputs[].from", "params"])
        .with_description(
            "Sends the local input files to the content-addressed store of the host (only those it lacks, each checked on the far side); an input given by `blake3`, or `from` an output of a done job (`<job id>:<output>`, read from that job's `result.json`), is checked in the store and nothing is sent for it. An input that starts like a JSON object is parsed: one with a string `format` and an integer `version` (such as a bundle manifest) is a document of a format, and must be one the engine manifest `accepts` (`WRK0225`), and the column files its manifest names by hash belong to it: sent with a local manifest, required in the store for a stored one (`WRK0222`). It then writes the job directory and starts the engine there, detached from the connection. The job id is the blake3 hash of the canonical request, so an equal request finds its job: a done job is reused, a running one is waited for, one that ended without success is run again.\n\n\
            With `wait` (the default) the command follows the job to its end and fails with the code of how it ended; `out` then receives the outputs and `result.json`. The job goes on when the command stops or the connection drops; `offload.attach` follows it again.\n\n\
            Hosts and engines come from the offload configuration (`config`, else `SC_OFFLOAD_CONFIG`). The command changes nothing in the design.",
        )
        .with_examples(const { &[
            Example::command(
                "Run the test engine on a host of this machine and fetch its outputs (an equal job is done, so it is reused)",
                r#"offload submit --config out/help/offload/offload.toml --host here --engine test --inputs '[{"name":"data","path":"out/help/offload/data.txt"}]' --params '{"copy":"data","steps":1,"step_ms":0}' --out out/help/offload/submit"#,
            ),
            Example::command(
                "Run the test engine on the output copy of an earlier job",
                concat!(
                    r#"offload submit --config out/help/offload/offload.toml --host here --engine test --inputs '[{"name":"data","from":""#,
                    example_copy_job!(),
                    r#":copy"}]' --params '{"copy":"data","steps":2,"step_ms":0}'"#
                ),
            ),
        ] })
        .with_see_also(&["offload.attach", "offload.status", "offload.hosts"])
    }

    fn run(&self, ctx: &mut Ctx, p: SubmitParams) -> Result<SubmitOutput, Diagnostic> {
        check_poll(p.poll_s)?;
        let loaded = config::load(p.config.as_deref())?;
        let engine = loaded.engine(&p.host, &p.engine)?;
        let host = open_loaded(ctx, &loaded, &p.host)?;
        let params: Map<String, Value> = match p.params.as_deref() {
            None => Map::new(),
            Some(text) => match serde_json::from_str::<Value>(text) {
                Ok(Value::Object(m)) => m,
                Ok(_) => return Err(bad_request("`params` is not a JSON object".to_owned())),
                Err(e) => return Err(bad_request(format!("`params` is not JSON: {e}"))),
            },
        };
        let inputs: Vec<InputSpec> = p
            .inputs
            .iter()
            .map(InputParam::spec)
            .collect::<Result<_, _>>()?;
        let prepared = offload::prepare(
            &host,
            &engine,
            &inputs,
            params,
            Limits {
                wall_s: p.wall_s,
                iterations: p.iterations,
            },
            Resources {
                gpus: p.gpus,
                threads: p.threads,
            },
        )?;
        for note in &prepared.notes {
            ctx.env.events.diag(None, note.clone());
        }
        let sub = offload::submit(&host, &engine, &prepared)?;
        if let Some(note) = sub.how.note(&sub.id) {
            ctx.env.events.diag(None, note);
        }
        let (state, fetched) = if p.wait {
            let (v, f) = follow(
                ctx,
                &host,
                &sub.id,
                p.poll_s,
                p.out.as_deref(),
                p.print_progress,
            )?;
            (Some(v), f)
        } else {
            let s = offload::status(&host, &sub.id)?;
            (Some(JobView::of(&host.alias, &s)), Vec::new())
        };
        Ok(SubmitOutput {
            job: sub.id.to_string(),
            how: sub.how.as_str().to_owned(),
            pid: sub.pid,
            inputs: prepared
                .inputs
                .iter()
                .map(|i| InputView {
                    name: i.name.clone(),
                    source: i.source.clone(),
                    blake3: i.file.blake3.clone(),
                    bytes: i.file.bytes,
                    format: i.format.clone(),
                    columns: i.columns,
                })
                .collect(),
            sent: sub.staged.sent,
            present: sub.staged.present,
            bytes_sent: sub.staged.bytes_sent,
            state,
            fetched,
        })
    }
}

struct AttachCmd;

impl Command<Ctx> for AttachCmd {
    type Params = AttachParams;
    type Output = AttachOutput;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "offload.attach",
            "Follow an offload job to its end",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["config"],
        )
        .with_outputs(&["out"])
        .with_plain_strings(&["host", "job"])
        .with_description(
            "Probes the job every `poll_s` seconds until it ends, records its progress, and fails with the code of how it ended (failed, died without a result, wall-clock limit, cancelled). With `out` it fetches the outputs and `result.json` of a done job.\n\n\
            Use it after `offload.submit` without `wait`, or after the connection or the submitting process was lost: the job directory on the host holds the whole state. Stopping this command does not stop the job.",
        )
        .with_examples(const { &[Example::command(
            "Follow a job of a host of this machine and fetch its outputs",
            concat!("offload attach --config out/help/offload/offload.toml --host here --out out/help/offload/attach --job ", example_copy_job!()),
        )] })
        .with_see_also(&["offload.submit", "offload.status", "offload.cancel"])
    }

    fn run(&self, ctx: &mut Ctx, p: AttachParams) -> Result<AttachOutput, Diagnostic> {
        check_poll(p.poll_s)?;
        let host = open(ctx, p.config.as_deref(), &p.host)?;
        let id = JobId::parse(&p.job)?;
        let (state, fetched) = follow(
            ctx,
            &host,
            &id,
            p.poll_s,
            p.out.as_deref(),
            p.print_progress,
        )?;
        Ok(AttachOutput { state, fetched })
    }
}

struct StatusCmd;

impl Command<Ctx> for StatusCmd {
    type Params = JobParams;
    type Output = JobView;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "offload.status",
            "Show the state of an offload job",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["config"],
        )
        .with_plain_strings(&["host", "job"])
        .with_description(
            "Reads the job directory once: whether the engine lives, its last status and progress, its result and the tail of its log. It does not fail on a job that failed; the phase says how it ended (`died` when the engine is gone without a result).",
        )
        .with_examples(const { &[Example::command(
            "Show a job of a host of this machine",
            concat!("offload status --config out/help/offload/offload.toml --host here --job ", example_copy_job!()),
        )] })
        .with_see_also(&["offload.attach"])
    }

    fn run(&self, ctx: &mut Ctx, p: JobParams) -> Result<JobView, Diagnostic> {
        let host = open(ctx, p.config.as_deref(), &p.host)?;
        let id = JobId::parse(&p.job)?;
        let s = offload::status(&host, &id)?;
        Ok(JobView::of(&host.alias, &s))
    }
}

struct FetchCmd;

impl Command<Ctx> for FetchCmd {
    type Params = FetchParams;
    type Output = FetchOutput;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "offload.fetch",
            "Copy the outputs of a done offload job",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["config"],
        )
        .with_outputs(&["out"])
        .with_plain_strings(&["host", "job", "outputs"])
        .with_description(
            "Copies the outputs of a done job from the store of the host into `out`, checks each against its blake3 hash, and writes `result.json` there. A local file that already has the content is not copied again. A job that did not end with `done` fails with the code of how it ended.",
        )
        .with_examples(const { &[Example::command(
            "Fetch the output copy of a job",
            concat!("offload fetch --config out/help/offload/offload.toml --host here --outputs copy --out out/help/offload/fetch --job ", example_copy_job!()),
        )] })
        .with_see_also(&["offload.attach"])
    }

    fn run(&self, ctx: &mut Ctx, p: FetchParams) -> Result<FetchOutput, Diagnostic> {
        let host = open(ctx, p.config.as_deref(), &p.host)?;
        let id = JobId::parse(&p.job)?;
        let f = offload::fetch(&host, &id, &p.outputs, Path::new(&p.out))?;
        Ok(FetchOutput {
            fetched: f.iter().map(FetchedView::of).collect(),
        })
    }
}

struct CancelCmd;

impl Command<Ctx> for CancelCmd {
    type Params = JobParams;
    type Output = JobView;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "offload.cancel",
            "Stop an offload job",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["config"],
        )
        .with_plain_strings(&["host", "job"])
        .with_description(
            "Sends SIGTERM to the process group of the engine, SIGKILL after a grace of 10 seconds, and writes state `cancelled` unless the engine wrote a result. A job that has ended is left as it is; a starting job, whose engine has no pid yet, is refused (`WRK0237`). The output is the state after.",
        )
        .with_examples(const { &[Example::command(
            "Cancel a job that has ended: it is left as it is",
            concat!("offload cancel --config out/help/offload/offload.toml --host here --job ", example_copy_job!()),
        )] })
        .with_see_also(&["offload.clean"])
    }

    fn run(&self, ctx: &mut Ctx, p: JobParams) -> Result<JobView, Diagnostic> {
        let host = open(ctx, p.config.as_deref(), &p.host)?;
        let id = JobId::parse(&p.job)?;
        let s = offload::cancel(&host, &id)?;
        Ok(JobView::of(&host.alias, &s))
    }
}

struct CleanCmd;

impl Command<Ctx> for CleanCmd {
    type Params = JobParams;
    type Output = JobView;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "offload.clean",
            "Remove the directory of an ended offload job",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["config"],
        )
        .with_plain_strings(&["host", "job"])
        .with_description(
            "Removes the job directory (and the kept directory of an earlier run) from the host. The store keeps the files, since other jobs may name them. A job that runs or is starting is refused; cancel it first. The folder is removed under the lock a rerun takes, and only when it is still the folder that was looked at (`WRK0238` otherwise). The output is the state before the removal.",
        )
        .with_examples(const { &[Example::command(
            "Remove the directory of a job of a host of this machine",
            concat!("offload clean --config out/help/offload/offload.toml --host here --job ", example_count_job!()),
        )] })
        .with_see_also(&["offload.cancel"])
    }

    fn run(&self, ctx: &mut Ctx, p: JobParams) -> Result<JobView, Diagnostic> {
        let host = open(ctx, p.config.as_deref(), &p.host)?;
        let id = JobId::parse(&p.job)?;
        let s = offload::clean(&host, &id)?;
        Ok(JobView::of(&host.alias, &s))
    }
}

struct HostsCmd;

impl Command<Ctx> for HostsCmd {
    type Params = HostsParams;
    type Output = HostsOutput;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "offload.hosts",
            "List the offload hosts and their engines",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["config"],
        )
        .with_description(
            "Lists the hosts of the offload configuration (`config`, else `SC_OFFLOAD_CONFIG`, else `siliconcraft/offload.toml` in the XDG configuration directory) with their transport, remote root and engines, each with the version its manifest pins. With `probe` it runs `true` on each host.",
        )
        .with_examples(const { &[Example::command("List the hosts and run `true` on each", "offload hosts --config out/help/offload/offload.toml --probe")] })
        .with_see_also(&["offload.submit"])
    }

    fn run(&self, ctx: &mut Ctx, p: HostsParams) -> Result<HostsOutput, Diagnostic> {
        let loaded = config::load(p.config.as_deref())?;
        let mut hosts = Vec::new();
        for (alias, hc) in &loaded.file.host {
            let engines = hc
                .engines
                .keys()
                .map(|name| match loaded.engine(alias, name) {
                    Ok(e) => EngineView {
                        name: name.clone(),
                        version: Some(e.version.clone()),
                        entry: e.argv(),
                        error: None,
                    },
                    Err(d) => EngineView {
                        name: name.clone(),
                        version: None,
                        entry: Vec::new(),
                        error: Some(format!("{}: {}", d.code().as_str(), d.message)),
                    },
                })
                .collect();
            let (reachable, error) = if p.probe {
                match hc
                    .open(alias, ctx.env.job.clone())
                    .and_then(|h| h.transport.exec(&["true"]))
                {
                    Ok(o) if o.success() => (Some(true), None),
                    Ok(o) => (Some(false), Some(o.stderr_tail())),
                    Err(d) => (
                        Some(false),
                        Some(format!("{}: {}", d.code().as_str(), d.message)),
                    ),
                }
            } else {
                (None, None)
            };
            hosts.push(HostView {
                alias: alias.clone(),
                transport: if hc.ssh.is_some() { "ssh" } else { "local" }.to_owned(),
                ssh: hc.ssh.clone(),
                root: hc.root.clone(),
                engines,
                reachable,
                error,
            });
        }
        Ok(HostsOutput {
            config: loaded.path.display().to_string(),
            hosts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(v: serde_json::Value) -> InputParam {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_poll_of_zero_is_refused() {
        let d = check_poll(0).unwrap_err();
        assert_eq!(d.code().as_str(), "WRK0218");
        assert!(
            d.message.contains("`poll_s` must be at least 1"),
            "{}",
            d.message
        );
        check_poll(1).unwrap();
    }

    #[test]
    fn an_input_has_one_source() {
        let both = param(serde_json::json!({"name": "a", "path": "x", "blake3": "0"}));
        let d = both.spec().unwrap_err();
        assert_eq!(d.code().as_str(), "WRK0218");
        assert!(
            d.message
                .contains("exactly one of `path`, `blake3` and `from`"),
            "{}",
            d.message
        );
        let d = param(serde_json::json!({"name": "a", "blake3": "ABC"}))
            .spec()
            .unwrap_err();
        assert!(
            d.message.contains("not 64 lower-case hex digits"),
            "{}",
            d.message
        );
        let d = param(serde_json::json!({"name": "a", "from": "nojob"}))
            .spec()
            .unwrap_err();
        assert!(
            d.message.contains("`<job id>:<output name>`"),
            "{}",
            d.message
        );
        let d = param(serde_json::json!({"name": "a", "from": "xyz:copy"}))
            .spec()
            .unwrap_err();
        assert_eq!(d.code().as_str(), "WRK0232");
        let job = "c".repeat(64);
        let s = param(serde_json::json!({"name": "a", "from": format!("{job}:copy")}))
            .spec()
            .unwrap();
        assert_eq!(
            s.source,
            Source::From {
                job: JobId::parse(&job).unwrap(),
                output: "copy".to_owned()
            }
        );
    }
}
