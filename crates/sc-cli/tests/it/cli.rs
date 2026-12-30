//! End-to-end tests of the `siliconcraft` command line, through `sc_cli::run`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, Mutex};

use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_app::Registry;
use sc_cmd_base::BuildId;
use sc_kernel::Ctx;
use sc_kernel::backend::{Backend, backend_knob, opt_out_knob};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A writer whose bytes the test can read afterwards.
#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buf {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn meta(id: &'static str, knobs: &'static [&'static str]) -> CommandMeta {
    CommandMeta::new(
        id,
        "A test command.",
        CommandKind::Query,
        Stability::Experimental,
        knobs,
        &[],
    )
    .with_stub_help()
}

#[derive(Deserialize, JsonSchema)]
struct NoParams {}

/// Asks for the `demo` kernel backend with only the CPU available.
struct BackendCmd;

impl Command<Ctx> for BackendCmd {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta(
            "t.backend",
            &["kernel.backend.demo", "kernel.nondeterministic.demo"],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        ctx.env.backend("demo", &[Backend::Cpu]).map(|_| ())
    }
}

#[derive(Deserialize, JsonSchema)]
struct FilesParams {
    /// The input files.
    files: Vec<String>,
}

/// Echoes a list that is not a declared input.
struct FilesCmd;

impl Command<Ctx> for FilesCmd {
    type Params = FilesParams;
    type Output = Vec<String>;

    fn meta(&self) -> CommandMeta {
        meta("t.files", &[]).with_plain_strings(&["files"])
    }

    fn run(&self, _: &mut Ctx, p: FilesParams) -> Result<Vec<String>, Diagnostic> {
        Ok(p.files)
    }
}
/// A typed object param. A `serde_json::Value` param is refused (`APP0019`).
#[derive(Deserialize, Serialize, JsonSchema)]
struct Cfg {
    a: u32,
}

#[derive(Deserialize, JsonSchema)]
struct JsonParams {
    /// The settings, given as JSON.
    cfg: Cfg,
    /// The n.
    n: Option<u32>,
    /// The on.
    on: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
struct JsonOut {
    cfg: Cfg,
    n: Option<u32>,
    on: Option<bool>,
}

/// Echoes a JSON param.
struct JsonCmd;

impl Command<Ctx> for JsonCmd {
    type Params = JsonParams;
    type Output = JsonOut;

    fn meta(&self) -> CommandMeta {
        meta("t.json", &[])
    }

    fn run(&self, _: &mut Ctx, p: JsonParams) -> Result<JsonOut, Diagnostic> {
        Ok(JsonOut {
            cfg: p.cfg,
            n: p.n,
            on: p.on,
        })
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
enum Mode {
    /// Quick.
    Fast,
    /// Careful.
    Slow,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Level {
    Low,
    High,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct MapParams {
    /// The mode.
    mode: Mode,
    /// The level.
    level: Option<Level>,
    /// The neg.
    neg: Option<i32>,
    /// The count.
    count: Option<u32>,
    /// The ratio.
    ratio: Option<f64>,
    /// The name list.
    name_list: Option<Vec<String>>,
}

/// Echoes its parameters.
struct MapCmd;

impl Command<Ctx> for MapCmd {
    type Params = MapParams;
    type Output = MapParams;

    fn meta(&self) -> CommandMeta {
        meta("t.map", &[]).with_plain_strings(&["name_list"])
    }

    fn run(&self, _: &mut Ctx, p: MapParams) -> Result<MapParams, Diagnostic> {
        Ok(p)
    }
}

fn known() -> BuildId {
    BuildId::from_parts("0.0.0", Some("0123456789ab"), false)
}

fn registry(build: &BuildId) -> Registry {
    let mut reg = Registry::standard(build).unwrap();
    reg.add_knobs(vec![backend_knob("demo"), opt_out_knob("demo")]);
    reg.add(Box::new(BackendCmd));
    reg.add(Box::new(FilesCmd));
    reg.add(Box::new(JsonCmd));
    reg.add(Box::new(MapCmd));
    reg.finish().unwrap()
}

/// The exit code, stdout and stderr of `sc args`.
fn go_color(build: BuildId, auto: bool, args: &[&str]) -> (i32, String, String) {
    let (out, err) = (Buf::default(), Buf::default());
    let full = std::iter::once("sc")
        .chain(args.iter().copied())
        .map(Into::into)
        .collect();
    let code = sc_cli::run(
        registry(&build),
        build,
        Ok(sc_worker::Workers::default()),
        auto,
        full,
        Box::new(out.clone()),
        Box::new(err.clone()),
    );
    (code, out.text(), err.text())
}

fn go_with(build: BuildId, args: &[&str]) -> (i32, String, String) {
    go_color(build, false, args)
}

fn go(args: &[&str]) -> (i32, String, String) {
    go_with(known(), args)
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_str().unwrap().to_owned()
}

const TWO_STATS: &str = r#"
[[step]]
path = "a"
command = "db.stats"

[[step]]
path = "b"
command = "db.stats"
"#;

#[test]
fn help_lists_commands() {
    let (code, out, _) = go(&["--help"]);
    assert_eq!(code, 0);
    for word in ["run", "explain", "db"] {
        assert!(out.contains(word), "{word} missing in:\n{out}");
    }
    assert!(
        out.contains(sc_api::command_line::STATUS_NOTICE),
        "status notice missing in:\n{out}"
    );
}

#[test]
fn db_stats_prints_json() {
    let (code, out, _) = go(&["db", "stats"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["insts"], 0);
}

#[test]
fn explain_known() {
    let (code, out, _) = go(&["explain", "DB0001"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("DB0001: "), "{out}");
}

#[test]
fn explain_unknown() {
    let (code, _, err) = go(&["explain", "ZZ9999"]);
    assert_eq!(code, 1);
    assert!(err.contains("APP0401"), "{err}");
}

/// The test harness has no terminal, so `siliconcraft watch` refuses with `APP0405` before it touches
/// the run directory.
#[cfg(feature = "tui")]
#[test]
fn watch_without_terminal_is_app0405() {
    let d = tempfile::tempdir().unwrap();
    let (code, out, err) = go(&["watch", d.path().to_str().unwrap()]);
    assert_eq!(code, 1, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("APP0405"), "{err}");
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
}

/// The test harness has no terminal, so `siliconcraft run` without a flow and `siliconcraft run -i` refuse with
/// `APP0405`, before they claim a run directory. The run options are accepted (no
/// `APP0413`, which is retired).
#[cfg(feature = "tui")]
#[test]
fn run_without_flow_and_terminal_is_app0405() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let run = d.path().join("run");
    let run = run.to_str().unwrap();
    for args in [
        &["run"][..],
        &["run", "-i", &flow],
        &["--hermetic", "run"],
        &["--set", "run.seed=1", "run"],
        &["--run-dir", run, "run"],
        &["--sarif", "x.sarif", "run"],
    ] {
        let (code, out, err) = go(args);
        assert_eq!(code, 1, "{args:?}: {err}");
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("APP0405"), "{args:?}: {err}");
        assert!(!err.contains("APP0413"), "{err}");
    }
    assert!(!Path::new(run).exists());
}

/// The subcommands `sc flow run` and `sc shell` are gone, without aliases.
#[test]
fn flow_run_and_shell_subcommands_are_gone() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    for args in [&["flow", "run", &flow][..], &["shell"], &["flow"]] {
        let (code, _, err) = go(args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains("unrecognized subcommand"), "{args:?}: {err}");
    }
}

/// Without the terminal UI `siliconcraft run` needs a flow.
#[cfg(not(feature = "tui"))]
#[test]
fn run_without_the_terminal_ui_needs_a_flow() {
    let (code, _, err) = go(&["run"]);
    assert_eq!(code, 2, "{err}");
}

/// `SC_LOG` alone is read only by a run with a run directory: `siliconcraft db stats` without one
/// ignores it, also a malformed one, and writes no trace; with `--run-dir` a malformed one
/// is `APP0415` and a good one writes `trace.log`.
#[test]
fn sc_log_without_a_run_directory_is_ignored() {
    let d = tempfile::tempdir().unwrap();
    let sc = |log: &str, args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
            .args(args)
            .current_dir(d.path())
            .env("SC_LOG", log)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    for log in ["sc_app=debug", "x=notalevel"] {
        let out = sc(log, &["db", "stats"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{log}: {err}");
        assert!(
            !err.contains("APP0417") && !err.contains("APP0415"),
            "{err}"
        );
    }
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0, "no file");
    let run = d.path().join("run");
    let run = run.to_str().unwrap();
    let out = sc("x=notalevel", &["--run-dir", run, "db", "stats"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("APP0415"));
    let out = sc("sc_app=debug", &["--run-dir", run, "db", "stats"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(Path::new(run).join("trace.log").is_file());
}

/// `siliconcraft run FLOW` with a flow file that has no step is `APP0419`, before a run directory is
/// claimed.
#[test]
fn a_flow_without_steps_is_app0419() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "empty.toml", "");
    let run = d.path().join("run");
    let (code, out, err) = go(&["--run-dir", run.to_str().unwrap(), "run", &flow]);
    assert_eq!(code, 1, "{err}");
    assert_eq!(out, "");
    assert!(
        err.contains("APP0419") && err.contains("empty.toml"),
        "{err}"
    );
    assert!(!run.exists());
    // The real binary without `--run-dir` would number one under `./.sc/runs`: none is made.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["run", "empty.toml"])
        .current_dir(d.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("APP0419"));
    assert!(!d.path().join(".sc").exists());
}

/// `siliconcraft run` with a `.tcl` script and a run option of TOML flows is `APP1302`. No run
/// directory is claimed.
#[test]
fn a_flow_script_with_a_flow_option_is_app1302() {
    let d = tempfile::tempdir().unwrap();
    let script = write(d.path(), "flow.tcl", "place.global\n");
    let run = d.path().join("run");
    let run = run.to_str().unwrap();
    for option in [["--from", "a"], ["--to", "a"], ["--input-run", "x"]] {
        let (code, _, err) = go(&["--run-dir", run, "run", &script, option[0], option[1]]);
        assert_eq!(code, 1, "{err}");
        assert!(
            err.contains("APP1302") && err.contains(&format!("`{}`", option[0])),
            "{err}"
        );
    }
    assert!(!Path::new(run).exists());
}

/// `--library-folder` lets a script in another folder `source` and `glob` a kit (#1814). Without
/// it both are refused, and a TOML flow refuses the option.
#[test]
fn a_flow_script_reads_the_library_folders() {
    let d = tempfile::tempdir().unwrap();
    let kit = d.path().join("kit");
    let out = d.path().join("out");
    std::fs::create_dir_all(&kit).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    write(&kit, "a.lef", "");
    write(&kit, "steps.tcl", "proc kit_step {} { return from_kit }\n");
    let kit = kit.to_str().unwrap();
    let source = write(
        &out,
        "source.tcl",
        &format!("source {{{kit}/steps.tcl}}\nputs [kit_step]\n"),
    );
    let glob = write(&out, "glob.tcl", &format!("puts [glob {{{kit}/*.lef}}]\n"));
    for (script, code, text) in [
        (&source, "APP1311", "from_kit"),
        (&glob, "APP1329", "a.lef"),
    ] {
        let (exit, _, err) = go(&["run", script]);
        assert_eq!(exit, 1, "{err}");
        assert!(err.contains(code), "{err}");
        let run = d.path().join(code);
        let (exit, _, err) = go(&[
            "--run-dir",
            run.to_str().unwrap(),
            "run",
            script,
            "--library-folder",
            kit,
        ]);
        assert_eq!(exit, 0, "{err}");
        assert!(err.contains(text) && !err.contains(code), "{err}");
    }
    let flow = write(&out, "f.toml", TWO_STATS);
    let (exit, _, err) = go(&["run", &flow, "--library-folder", kit]);
    assert_eq!(exit, 1);
    assert!(err.contains("APP1333") && err.contains(kit), "{err}");
}

/// `siliconcraft run flow.tcl` runs the script: the steps of its calls, `puts`
/// in the run log, `script.json` with the front end. The exit status comes from the error
/// that ended the script, not from a failed call it caught.
#[test]
fn sc_run_runs_a_tcl_flow_script() {
    let d = tempfile::tempdir().unwrap();
    let script = write(
        d.path(),
        "flow.tcl",
        "set s [db.stats -label first]\nputs \"insts [dict get $s insts]\"\n\
         catch {db.stats -x 1}\ndb.stats\n",
    );
    let run = d.path().join("run");
    let (code, _, err) = go(&["--run-dir", run.to_str().unwrap(), "run", &script]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("insts 0"), "{err}");
    let rec = std::fs::read_to_string(run.join("script.json")).unwrap();
    assert!(
        rec.contains("\"name\": \"tcl\"") || rec.contains("\"name\":\"tcl\""),
        "{rec}"
    );
    let lock = std::fs::read_to_string(run.join("config.lock")).unwrap();
    assert!(
        lock.contains("\"first\"") && lock.contains("\"db.stats\""),
        "{lock}"
    );
    // An uncaught error ends the script and the run with exit 1.
    let script = write(d.path(), "bad.tcl", "db.stats\nopen x\ndb.stats\n");
    let run = d.path().join("bad");
    let (code, _, err) = go(&["--run-dir", run.to_str().unwrap(), "run", &script]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("APP1318") && err.contains("`open`"), "{err}");
}

/// `--print-output` with a Tcl script prints the output of the last call as JSON, as it does for
/// a flow, and nothing without the option.
#[test]
fn print_output_of_a_tcl_script_is_the_output_of_its_last_call() {
    let d = tempfile::tempdir().unwrap();
    let script = write(
        d.path(),
        "flow.tcl",
        "db.stats -label first\ndb.stats -label last\n",
    );
    let (code, out, err) = go(&["run", &script, "--print-output"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.starts_with("{\n") && out.contains("\"insts\": 0"),
        "{out}"
    );
    assert_eq!(out.matches("\"insts\"").count(), 1, "{out}");
    let (code, out, err) = go(&["run", &script]);
    assert_eq!(code, 0, "{err}");
    assert!(out.is_empty(), "{out}");
}

/// A last call that fails inside `catch` prints nothing, never the output of an earlier call:
/// a call the call table refuses and a call whose step cannot start (a fact it requires does not
/// hold). Neither is a step, so the last step is the earlier call.
#[test]
fn print_output_after_a_caught_failure_prints_nothing() {
    let d = tempfile::tempdir().unwrap();
    for (name, tail) in [
        ("refused.tcl", "catch {db.stats -nope 1}\n"),
        ("unprepared.tcl", "catch {place.global -init center}\n"),
    ] {
        let script = write(d.path(), name, &format!("db.stats -label first\n{tail}"));
        let (code, out, err) = go(&["run", &script, "--print-output"]);
        assert_eq!(code, 0, "{err}");
        assert!(out.is_empty(), "{name}: {out}");
    }
    // A failed call followed by one that ran prints the output of the one that ran.
    let script = write(
        d.path(),
        "after.tcl",
        "catch {db.stats -nope 1}\ndb.stats -label last\n",
    );
    let (code, out, err) = go(&["run", &script, "--print-output"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("\"insts\": 0"), "{out}");
}

/// `--trace` with `siliconcraft <command>` needs `--run-dir`; a bad filter is `APP0415` first.
#[test]
fn trace_needs_a_run_dir_and_a_good_filter() {
    let (code, _, err) = go(&["--trace", "x=debug", "db", "stats"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("APP0417"), "{err}");
    let (code, _, err) = go(&["--trace", "x=notalevel", "db", "stats"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("APP0415"), "{err}");
}

#[cfg(feature = "tui")]
#[test]
fn watch_needs_a_run_argument() {
    let (code, _, err) = go(&["watch"]);
    assert_eq!(code, 2, "{err}");
}

/// The real binary without a terminal and without `--run-dir` writes `./.sc/runs/001`, then
/// `002`, with the record, the metrics, the step checkpoints and `stream.jsonl`, and prints
/// plain lines on standard error only.
#[test]
fn run_flow_writes_the_run_directory() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "f.toml", TWO_STATS);
    let sc = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
            .args(["run", "f.toml"])
            .current_dir(d.path())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let out = sc();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    assert!(
        err.contains("\u{2713} a") && err.contains("\u{2713} b"),
        "{err}"
    );
    assert!(!err.contains('\x1b'), "{err:?}");
    let run = d.path().join(".sc/runs/001");
    for f in [
        "config.lock",
        "events.jsonl",
        "metrics.parquet",
        "stream.jsonl",
        "checkpoints",
    ] {
        assert!(run.join(f).exists(), "{f} in {}", run.display());
    }
    let ckpts: Vec<String> = std::fs::read_dir(run.join("checkpoints"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(ckpts.iter().any(|n| n.starts_with("a.")), "{ckpts:?}");
    let live = std::fs::read_to_string(run.join("stream.jsonl")).unwrap();
    assert!(live.contains("step_end"), "{live}");
    assert_eq!(sc().status.code(), Some(0));
    assert!(d.path().join(".sc/runs/002/events.jsonl").is_file());
    // A run that fails its check leaves no numbered directory behind.
    write(
        d.path(),
        "f.toml",
        "[[step]]\npath = \"a\"\ncommand = \"place.split_ties\"\n",
    );
    assert_eq!(sc().status.code(), Some(1));
    assert!(!d.path().join(".sc/runs/003").exists());
}

#[test]
fn flow_run_writes_run_dir() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let run = d.path().join("run");
    let (code, _, err) = go(&["--run-dir", run.to_str().unwrap(), "run", &flow]);
    assert_eq!(code, 0, "{err}");
    for f in [
        "config.lock",
        "config.local",
        "events.jsonl",
        "metrics.parquet",
        "checkpoints",
        "report",
    ] {
        assert!(run.join(f).exists(), "{f} missing");
    }
}

/// Like `go`, with the result of loading the worker manifest.
fn go_workers(workers: Result<sc_worker::Workers, Diagnostic>, args: &[&str]) -> (i32, String) {
    let err = Buf::default();
    let build = known();
    let full = std::iter::once("sc")
        .chain(args.iter().copied())
        .map(Into::into)
        .collect();
    let code = sc_cli::run(
        registry(&build),
        build,
        workers,
        false,
        full,
        Box::new(Buf::default()),
        Box::new(err.clone()),
    );
    (code, err.text())
}

#[test]
fn bad_worker_manifest_fails_the_run_with_wrk0002() {
    let d = tempfile::tempdir().unwrap();
    let manifest = write(d.path(), "workers.json", "not json");
    let workers = sc_worker::Workers::from_manifest(std::path::Path::new(&manifest));
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let run = d.path().join("run");
    let (code, err) = go_workers(
        workers.clone(),
        &["--run-dir", run.to_str().unwrap(), "run", &flow],
    );
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("WRK0002"), "{err}");
    assert!(err.contains("workers.json"), "{err}");
    assert!(!run.exists());
    // Help and explain do not read the manifest.
    let (code, err) = go_workers(workers.clone(), &["explain", "WRK0002"]);
    assert_eq!(code, 0, "{err}");
    let (code, err) = go_workers(workers, &["--help"]);
    assert_eq!(code, 0, "{err}");
}

#[test]
fn worker_pins_reach_config_lock() {
    let d = tempfile::tempdir().unwrap();
    let digest = "ef".repeat(32);
    let manifest = write(
        d.path(),
        "workers.json",
        &format!(
            "{{\"format\": 1, \"workers\": {{\"sat\": {{\"path\": \"/opt/sat\", \"version\": \"9.1\", \"blake3\": \"{digest}\"}}}}}}"
        ),
    );
    let workers = sc_worker::Workers::from_manifest(std::path::Path::new(&manifest));
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let run = d.path().join("run");
    let (code, err) = go_workers(workers, &["--run-dir", run.to_str().unwrap(), "run", &flow]);
    assert_eq!(code, 0, "{err}");
    let lock: serde_json::Value =
        serde_json::from_slice(&std::fs::read(run.join("config.lock")).unwrap()).unwrap();
    assert_eq!(
        lock["identity"]["workers"],
        serde_json::json!({"sat": format!("9.1 blake3:{digest}")})
    );
}

#[test]
fn hermetic_rejects_python_hook() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(
        d.path(),
        "f.toml",
        "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\npre = [{ python = \"m:f\" }]\n",
    );
    let run = d.path().join("run");
    let (code, _, err) = go(&[
        "--hermetic",
        "--run-dir",
        run.to_str().unwrap(),
        "run",
        &flow,
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("APP0403"), "{err}");
    assert!(!run.exists());
}

#[test]
fn python_hook_without_hermetic() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(
        d.path(),
        "f.toml",
        "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\npre = [{ python = \"m:f\" }]\n",
    );
    let run = d.path().join("run");
    let (code, _, err) = go(&["--run-dir", run.to_str().unwrap(), "run", &flow]);
    assert_eq!(code, 1);
    assert!(err.contains("APP0404"), "{err}");
    assert!(!run.exists());
}

#[test]
fn backend_fallback_warns() {
    let (code, _, err) = go(&["--set", "kernel.backend.demo=gpu", "t", "backend"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("warning[KRN0001]"), "{err}");
}

/// `--set` before a subcommand and after it: all of them count, the later one wins (#1854).
#[test]
fn set_of_every_level_counts_and_the_later_one_wins() {
    let gpu = "kernel.backend.demo=gpu";
    let cpu = "kernel.backend.demo=cpu";
    let seed = "run.seed=1";
    for (args, warns) in [
        (&["--set", gpu, "t", "backend", "--set", seed][..], true),
        (&["t", "--set", gpu, "backend", "--set", seed], true),
        (&["--set", seed, "t", "backend", "--set", gpu], true),
        (&["--set", cpu, "t", "backend", "--set", gpu], true),
        (&["--set", gpu, "t", "backend", "--set", cpu], false),
    ] {
        let (code, _, err) = go(args);
        assert_eq!(code, 0, "{args:?}: {err}");
        assert_eq!(err.contains("warning[KRN0001]"), warns, "{args:?}: {err}");
    }
    // A bad value of the outer level is not dropped either.
    let (code, _, err) = go(&["--set", "no.such=1", "t", "backend", "--set", seed]);
    assert_eq!(code, 1);
    assert!(err.contains("no.such"), "{err}");
}

#[test]
fn hermetic_backend_fallback_is_error() {
    let (code, _, err) = go(&[
        "--hermetic",
        "--set",
        "kernel.backend.demo=gpu",
        "t",
        "backend",
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("error[KRN0008]"), "{err}");
}

#[test]
fn hermetic_rejects_opt_out_set() {
    let d = tempfile::tempdir().unwrap();
    let run = d.path().join("run");
    let run = run.to_str().unwrap();
    let set = ["--set", "kernel.nondeterministic.demo=true"];
    // The same command without `--hermetic` is fine.
    let (code, _, err) = go(&[&set[..], &["--run-dir", run, "t", "backend"]].concat());
    assert_eq!(code, 0, "{err}");
    std::fs::remove_dir_all(run).unwrap();
    let args = [
        &["--hermetic"][..],
        &set,
        &["--run-dir", run, "t", "backend"],
    ]
    .concat();
    let (code, _, err) = go(&args);
    assert_eq!(code, 1);
    assert!(err.contains("APP0402"), "{err}");
    assert!(!Path::new(run).exists());
}

#[test]
fn unknown_build_prints_note() {
    let unknown = || BuildId::from_parts("0.0.0", None, false);
    let (code, _, err) = go_with(unknown(), &["db", "stats"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("note[APP0302]"), "{err}");
    // `diag.policy` applies to the note.
    let allow = r#"diag.policy={APP0302="allow"}"#;
    let (code, _, err) = go_with(unknown(), &["--set", allow, "db", "stats"]);
    assert_eq!(code, 0, "{err}");
    assert!(!err.contains("APP0302"), "{err}");
    let deny = r#"diag.policy={APP0302="deny"}"#;
    let (code, _, err) = go_with(unknown(), &["--set", deny, "db", "stats"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("error[APP0302]"), "{err}");
    // Under `--hermetic` the unknown build is an error and the note is not printed.
    let (code, _, err) = go_with(unknown(), &["--hermetic", "db", "stats"]);
    assert_eq!(code, 1);
    assert!(err.contains("error[APP0307]"), "{err}");
    assert!(!err.contains("APP0302"), "{err}");
}

#[test]
fn bad_json_param_exits_two() {
    let (code, _, err) = go(&["t", "json", "--cfg", "{bad"]);
    assert_eq!(code, 2, "{err}");
    let (code, out, err) = go(&["t", "json", "--cfg", r#"{"a":1}"#, "--n", "3", "--on"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["cfg"]["a"], 1);
    assert_eq!(v["n"], 3);
    assert_eq!(v["on"], true);
}

#[test]
fn unreadable_flow_file() {
    let (code, _, err) = go(&["run", "/no/such/dir/flow.toml"]);
    assert_eq!(code, 1);
    assert!(err.contains("IO0002"), "{err}");
}

#[test]
fn array_param_takes_values() {
    let (code, out, err) = go(&["t", "files", "--files", "a", "b"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!(["a", "b"]));
    let (code, out, _) = go(&["t", "files", "--files", "a", "--files", "b", "c"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!(["a", "b", "c"]));
}

#[test]
fn bad_set() {
    let (code, _, err) = go(&["--set", "nope", "db", "stats"]);
    assert_eq!(code, 1);
    assert!(err.contains("APP0202"), "{err}");
}

#[test]
fn unknown_knob() {
    let (code, _, err) = go(&["--set", "no.such=1", "db", "stats"]);
    assert_eq!(code, 1);
    assert!(err.contains("APP0201"), "{err}");
}

#[test]
fn usage_error_exits_two() {
    let (code, _, _) = go(&["--no-such-option"]);
    assert_eq!(code, 2);
    let (code, _, _) = go(&["db", "nothing"]);
    assert_eq!(code, 2);
}

/// The steps that began in a run directory, in order.
fn ran(run: &Path) -> Vec<String> {
    std::fs::read_to_string(run.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["kind"] == "step_begin")
        .map(|v| v["step"].as_str().unwrap().to_owned())
        .collect()
}

const THREE_STATS: &str = r#"
[[step]]
path = "a"
command = "db.stats"

[[step]]
path = "b"
command = "db.stats"

[[step]]
path = "c"
command = "db.stats"
"#;

#[test]
fn from_to_and_input_run_still_work() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let (a, b) = (d.path().join("a"), d.path().join("b"));
    let (code, _, err) = go(&["--run-dir", a.to_str().unwrap(), "run", &flow]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(ran(&a), ["a", "b"]);
    let (code, _, err) = go(&[
        "--run-dir",
        b.to_str().unwrap(),
        "run",
        &flow,
        "--from",
        "b",
        "--input-run",
        a.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(ran(&b), ["b"]);
    assert!(b.join("checkpoints/b.sckpt").exists());
    assert!(!b.join("checkpoints/a.sckpt").exists());
}

#[test]
fn to_stops_after_step() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", THREE_STATS);
    let run = d.path().join("run");
    let (code, _, err) = go(&[
        "--run-dir",
        run.to_str().unwrap(),
        "run",
        &flow,
        "--to",
        "b",
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(ran(&run), ["a", "b"]);
    assert!(!run.join("checkpoints/c.sckpt").exists());
}

#[test]
fn from_root_without_input_run() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", THREE_STATS);
    let run = d.path().join("run");
    let (code, _, err) = go(&[
        "--run-dir",
        run.to_str().unwrap(),
        "run",
        &flow,
        "--from",
        "a",
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(ran(&run), ["a", "b", "c"]);
}

#[test]
fn failing_flow_exits_one() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(
        d.path(),
        "f.toml",
        "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\nparams = { x = 1 }\n",
    );
    let (code, _, err) = go(&["run", &flow]);
    assert_eq!(code, 1);
    assert!(err.contains("API0001"), "{err}");
}

#[test]
fn sarif_file_is_written() {
    let d = tempfile::tempdir().unwrap();
    let sarif = d.path().join("out.sarif");
    let (code, _, err) = go(&["--sarif", sarif.to_str().unwrap(), "db", "stats"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&sarif).unwrap()).unwrap();
    assert_eq!(v["version"], "2.1.0");
}

#[test]
fn version_flag() {
    let (code, out, _) = go(&["--version"]);
    assert_eq!(code, 0);
    assert_eq!(
        out.trim(),
        format!(
            "siliconcraft 0.0.0+0123456789ab\n{}",
            sc_api::command_line::STATUS_NOTICE
        )
    );
}

#[test]
fn binary_prints_version() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let head = format!("siliconcraft {}+", env!("CARGO_PKG_VERSION"));
    assert!(text.starts_with(&head), "{text}");
}

/// The binary allocates with mimalloc: asked to be verbose, it says so at start.
#[cfg(not(feature = "tracy-alloc"))]
#[test]
fn binary_allocates_with_mimalloc() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .arg("--version")
        .env("MIMALLOC_VERBOSE", "1")
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("mimalloc: "), "{text}");
}

#[test]
fn help_shows_value_names_and_file_hints() {
    let (code, out, _) = go(&["db", "migrate", "-h"]);
    assert_eq!(code, 0);
    assert!(out.contains("--path <PATH>"), "{out}");
    assert!(out.contains("(input file)"), "{out}");
    assert!(out.contains("--out <OUT>"), "{out}");
    assert!(out.contains("(output file)"), "{out}");
    assert!(!out.contains("param:"), "{out}");
}

#[test]
fn explain_has_help_text() {
    let (code, out, _) = go(&["explain", "--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("diagnostic code"), "{out}");
}

#[test]
fn flow_without_terminal_prints_plain_lines() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let (code, out, err) = go(&["run", &flow]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "");
    assert_eq!(err, "\u{2713} a\n\u{2713} b\n");

    let bad = write(
        d.path(),
        "bad.toml",
        "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\nparams = { x = 1 }\n",
    );
    let (code, _, err) = go(&["run", &bad]);
    assert_eq!(code, 1);
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines[0], "\u{2717} a  failed", "{err}");
    assert!(lines[1].starts_with("error[API0001]: "), "{err}");
}

#[test]
fn stdout_to_file_has_no_escape_codes() {
    // The caller says the error stream is not a terminal: no escape byte anywhere.
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let (code, out, err) = go_color(known(), false, &["run", &flow]);
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains('\x1b') && !err.contains('\x1b'), "{err:?}");
}

#[test]
fn plain_output_is_the_same_twice() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let a = go(&["run", &flow]);
    let b = go(&["run", &flow]);
    assert_eq!(a, b);
    for word in ["ms", " s\n", "thread", env!("CARGO_PKG_VERSION")] {
        assert!(!a.2.contains(word), "{word}: {}", a.2);
    }
}

const ESC: &str = "\x1b[";

#[test]
fn color_never_has_no_escapes() {
    let (code, out, err) = go_color(known(), true, &["--color", "never", "db", "stats"]);
    assert_eq!(code, 0);
    assert!(!err.contains(ESC), "{err:?}");
    assert!(!out.contains(ESC));
}

#[test]
fn color_always_colours_stderr_not_stdout() {
    let (code, out, err) = go(&[
        "--color",
        "always",
        "--set",
        "kernel.backend.demo=gpu",
        "t",
        "backend",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("\x1b[1;33mwarning"), "{err:?}");
    assert!(!out.contains(ESC));
    let (_, out, _) = go(&["db", "stats", "--color", "always"]);
    assert!(!out.contains(ESC), "{out:?}");
    let (_, out, _) = go(&["--color", "always", "--help"]);
    assert!(out.contains(ESC), "help follows --color");
}

#[test]
fn color_auto_follows_the_caller() {
    let (_, _, err) = go_color(known(), true, &["db", "stats"]);
    assert!(err.contains(ESC), "{err:?}");
    let (_, _, err) = go_color(known(), false, &["db", "stats"]);
    assert!(!err.contains(ESC), "{err:?}");
}

#[test]
fn no_color_turns_auto_off() {
    use std::ffi::OsStr;
    assert!(sc_cli::color_auto(true, None));
    assert!(sc_cli::color_auto(true, Some(OsStr::new(""))));
    assert!(!sc_cli::color_auto(true, Some(OsStr::new("1"))));
    assert!(!sc_cli::color_auto(false, None));
}

#[test]
fn bad_color_value_exits_two() {
    let (code, _, _) = go(&["--color", "purple", "db", "stats"]);
    assert_eq!(code, 2);
}

/// A writer that always fails.
struct Broken;

impl std::io::Write for Broken {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("closed"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("closed"))
    }
}

fn go_broken_out(args: &[&str]) -> (i32, String) {
    let err = Buf::default();
    let build = known();
    let full = std::iter::once("sc")
        .chain(args.iter().copied())
        .map(Into::into)
        .collect();
    let code = sc_cli::run(
        registry(&build),
        build,
        Ok(sc_worker::Workers::default()),
        false,
        full,
        Box::new(Broken),
        Box::new(err.clone()),
    );
    (code, err.text())
}

#[test]
fn stdout_write_errors_exit_one() {
    for args in [&["db", "stats"][..], &["explain", "DB0001"], &["--help"]] {
        let (code, err) = go_broken_out(args);
        assert_eq!(code, 1, "{args:?}");
        assert!(err.contains("IO0002"), "{args:?}: {err}");
    }
}

fn map(args: &[&str]) -> (i32, String, String) {
    go(&[&["t", "map"][..], args].concat())
}

#[test]
fn enum_params_take_listed_values() {
    let (code, out, err) = map(&["--mode", "Fast", "--level", "high"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (v["mode"].as_str(), v["level"].as_str()),
        (Some("Fast"), Some("high"))
    );
    assert_eq!(map(&["--mode", "Fast", "--level", "mid"]).0, 2);
    assert_eq!(map(&["--mode", "bogus"]).0, 2);
    // An optional enum may be left out; the key is then null.
    let (code, out, _) = map(&["--mode", "Slow"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v["level"].is_null());
}

#[test]
fn enum_help_lists_values() {
    let (_, out, _) = map(&["-h"]);
    assert!(out.contains("--mode <MODE>"), "{out}");
    assert!(out.contains("Fast") && out.contains("Slow"), "{out}");
    assert!(out.contains("low") && out.contains("high"), "{out}");
}

#[test]
fn required_param_is_required() {
    let (code, _, err) = map(&[]);
    assert_eq!(code, 2);
    assert!(err.contains("--mode"), "{err}");
}

#[test]
fn integer_params_check_sign() {
    let (code, out, err) = map(&["--mode", "Fast", "--neg", "-5", "--count", "7"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (v["neg"].as_i64(), v["count"].as_u64()),
        (Some(-5), Some(7))
    );
    assert_eq!(map(&["--mode", "Fast", "--count", "-1"]).0, 2);
    assert_eq!(map(&["--mode", "Fast", "--neg", "1.5"]).0, 2);
}

#[test]
fn float_params_are_finite() {
    let (code, out, err) = map(&["--mode", "Fast", "--ratio", "-1.5"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["ratio"], -1.5);
    for bad in ["nan", "inf", "-inf", "x"] {
        assert_eq!(map(&["--mode", "Fast", "--ratio", bad]).0, 2, "{bad}");
    }
}

#[test]
fn underscore_params_use_dashes() {
    let (code, out, err) = map(&["--mode", "Fast", "--name-list", "a", "b"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["name_list"], serde_json::json!(["a", "b"]));
}

#[test]
fn command_prefix_is_a_registry_error() {
    let mut reg = Registry::standard(&known()).unwrap();
    reg.add(Box::new(FilesCmd));
    reg.add(Box::new(PrefixCmd));
    let e = reg.finish().err().unwrap();
    assert_eq!(e.code().as_str(), "APP0004");
}

#[test]
fn builtin_name_is_a_registry_error() {
    let mut reg = Registry::standard(&known()).unwrap();
    reg.add(Box::new(ReservedCmd));
    let e = reg.finish().err().unwrap();
    assert_eq!(e.code().as_str(), "APP0003");
}

#[test]
fn global_option_name_is_a_registry_error() {
    let mut reg = Registry::standard(&known()).unwrap();
    reg.add(Box::new(ClashCmd));
    let e = reg.finish().err().unwrap();
    assert_eq!(e.code().as_str(), "APP0016");
}

#[derive(Deserialize, JsonSchema)]
#[allow(dead_code, reason = "only the schema matters")]
struct ClashParams {
    /// The run dir.
    run_dir: String,
}

/// Has a parameter named like a global option.
struct ClashCmd;

impl Command<Ctx> for ClashCmd {
    type Params = ClashParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.clash", &[]).with_plain_strings(&["run_dir"])
    }

    fn run(&self, _: &mut Ctx, _: ClashParams) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// Its ID is a prefix of `t.files.more`.
struct PrefixCmd;

impl Command<Ctx> for PrefixCmd {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.files.more", &[])
    }

    fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// Its ID starts with the built-in `flow`.
struct ReservedCmd;

impl Command<Ctx> for ReservedCmd {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("flow.extra", &[])
    }

    fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        Ok(())
    }
}

#[test]
fn reserved_options_match_the_global_arguments() {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    let reg = Registry::standard(&build).unwrap();
    let mut root = sc_cli::args::command(&reg, &build);
    root.build();
    let mut globals: Vec<String> = root
        .get_arguments()
        .filter(|a| a.is_global_set() || matches!(a.get_id().as_str(), "help" | "version"))
        .filter_map(|a| a.get_long().map(str::to_owned))
        .collect();
    globals.sort();
    let mut reserved: Vec<String> = sc_app::registry::RESERVED_OPTIONS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    reserved.sort();
    assert_eq!(globals, reserved);
}

#[cfg(unix)]
#[test]
fn root_process_and_help_contract_survives() {
    use clap::error::ErrorKind;
    let build = known();
    let reg = registry(&build);
    let root = sc_cli::args::command(&reg, &build);
    assert_eq!(root.get_version(), Some(build.text.as_str()));
    // The leased view relay is gone; `serve` is the HTTP service and needs `--run`.
    assert_eq!(
        root.clone()
            .try_get_matches_from(["siliconcraft", "rpc-proxy", "x"])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidSubcommand
    );
    assert_eq!(
        root.clone()
            .try_get_matches_from(["siliconcraft", "serve", "x"])
            .unwrap_err()
            .kind(),
        ErrorKind::MissingRequiredArgument
    );
    let (short_code, short, short_err) = go(&["t", "map", "-h"]);
    let (full_code, full, full_err) = go(&["t", "map", "--help"]);
    let (help_code, help, help_err) = go(&["help", "t.map"]);
    assert_eq!((short_code, full_code, help_code), (0, 0, 0));
    assert_eq!(
        (short_err, full_err, help_err),
        (String::new(), String::new(), String::new())
    );
    assert!(
        short.contains("--mode") && !short.contains("SYNOPSIS"),
        "{short}"
    );
    assert!(full.contains("SYNOPSIS"), "{full}");
    assert_eq!(full, help);
}

#[test]
fn help_command_prints_the_full_help_of_a_command() {
    let (code, out, err) = go(&["help", "place.legalize"]);
    assert_eq!(code, 0, "{err}");
    for section in [
        "NAME",
        "SYNOPSIS",
        "DESCRIPTION",
        "OPTIONS",
        "FACTS",
        "DIAGNOSTICS",
        "EXAMPLES",
        "SEE ALSO",
    ] {
        assert!(
            out.contains(&format!("\n{section}\n")) || out.starts_with(section),
            "{section}:\n{out}"
        );
    }
    assert!(out.contains("--scope <all|illegal|changed>"), "{out}");
    assert!(out.contains("PLC0601"), "{out}");
    // Not a terminal: no escape codes, wrapped at 80.
    assert!(!out.contains('\x1b'), "{out}");
    assert!(
        out.lines()
            .filter(|l| !l.starts_with("        "))
            .all(|l| l.chars().count() <= 80),
        "{out}"
    );
    // The words can be separate, as on the command line.
    let (code2, out2, _) = go(&["help", "place", "legalize"]);
    assert_eq!(code2, 0);
    assert_eq!(out, out2);
}

#[test]
fn command_help_flag_prints_the_same_text() {
    let (_, help, _) = go(&["help", "db.migrate"]);
    let (code, long, _) = go(&["db", "migrate", "--help"]);
    assert_eq!(code, 0);
    assert_eq!(long, help);
    // A global option before the command does not hide it.
    let (_, with_global, _) = go(&["--color", "never", "db", "migrate", "--help"]);
    assert_eq!(with_global, help);
    // `-h` keeps the short help of the command tree.
    let (_, short, _) = go(&["db", "migrate", "-h"]);
    assert!(
        short.contains("Usage:") && !short.contains("DESCRIPTION"),
        "{short}"
    );
}

#[test]
fn help_lists_commands_and_knobs() {
    let (code, out, _) = go(&["help"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("place.legalize") && out.contains("Legalise the placement"),
        "{out}"
    );
    let (code, out, _) = go(&["help", "knob"]);
    assert_eq!(code, 0);
    assert!(out.contains("run.seed"), "{out}");
}

#[test]
fn help_knob_prints_type_default_and_provenance() {
    let (code, out, err) = go(&["help", "knob", "run.seed"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("NAME") && out.contains("run.seed - "), "{out}");
    assert!(
        out.contains("provenance") && out.contains("default") && out.contains("stability"),
        "{out}"
    );
    assert!(out.contains("--set run.seed="), "{out}");
}

#[test]
fn help_for_a_built_in_or_a_group_uses_the_command_tree() {
    let (code, out, _) = go(&["help", "run"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("--print-output") && out.contains("--input-run"),
        "{out}"
    );
    let (code, out, _) = go(&["help", "place"]);
    assert_eq!(code, 0);
    assert!(out.contains("legalize") && out.contains("global"), "{out}");
}

#[test]
fn help_for_an_unknown_topic_is_app0414() {
    let (code, out, err) = go(&["help", "no.such"]);
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("APP0414") && err.contains("no.such"), "{err}");
    let (code, _, err) = go(&["help", "knob", "no.such"]);
    assert_eq!(code, 1);
    assert!(err.contains("APP0414"), "{err}");
}

#[test]
fn flow_run_prints_the_last_output_only_with_print_output() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let (code, out, err) = go(&["run", &flow]);
    assert_eq!(code, 0, "{err}");
    assert!(out.is_empty(), "{out}");
    let (code, out, err) = go(&["run", &flow, "--print-output"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["modules"], 0, "{out}");
    // A failed last step prints nothing: the output of an earlier step would mislead.
    let bad = write(
        d.path(),
        "bad.toml",
        &format!(
            "{TWO_STATS}\n[[step]]\npath = \"c\"\ncommand = \"db.migrate\"\nparams = {{ path = \"/no/such.sckpt\", out = \"/no/out.sckpt\" }}\n"
        ),
    );
    let (code, out, err) = go(&["run", &bad, "--print-output"]);
    assert_eq!(code, 1, "{err}");
    assert!(out.is_empty(), "{out}");
    // `--to` ends the run at a step: its output is the one printed.
    let (code, out, err) = go(&["run", &flow, "--to", "a", "--print-output"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("\"modules\""), "{out}");
    // A disabled last step produced no output: the output of step `b` is not printed for it.
    let off = write(
        d.path(),
        "off.toml",
        &format!("{TWO_STATS}\n[[step]]\npath = \"c\"\ncommand = \"db.stats\"\nenabled = false\n"),
    );
    let (code, out, err) = go(&["run", &off, "--print-output"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.is_empty(), "{out}");
}

#[test]
fn a_single_command_prints_its_output_as_before() {
    let (code, out, err) = go(&["db", "stats"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["modules"], 0, "{out}");
}

/// A run with a run directory writes `phases.json` (the version, the thread count and the
/// rows), and `--no-phases` leaves it out. Each run is a process of its own: the recorder and
/// the subscriber are global.
#[test]
fn a_run_writes_phases_json_unless_no_phases_is_given() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let sc = |run: &str, extra: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
            .args(["run", &flow, "--color", "never", "--run-dir", run])
            .args(extra)
            .current_dir(d.path())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let on = d.path().join("on");
    sc(on.to_str().unwrap(), &[]);
    let text = std::fs::read_to_string(on.join("phases.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["schema_version"], 1, "{text}");
    assert!(v["threads"].as_u64().unwrap() >= 1, "{text}");
    assert!(v["phases"].is_array(), "{text}");
    let off = d.path().join("off");
    sc(off.to_str().unwrap(), &["--no-phases"]);
    assert!(off.join("config.lock").is_file());
    assert!(!off.join("phases.json").exists());
}

/// Runs `read` (root `CC`) and `elaborate` on `g.sv` with the pinned slang worker and
/// returns the exit code, standard error and the host directory of the source.
fn run_rtl_flow(sv: &str) -> (i32, String, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    std::fs::create_dir(&src).unwrap();
    write(&src, "g.sv", sv);
    let flow = write(
        d.path(),
        "f.toml",
        &format!(
            "[[step]]\npath = \"read\"\ncommand = \"read\"\nparams = {{ sources = [\"{0}/g.sv\"], roots = [\"CC={0}\"], compilation_unit = \"single\" }}\n\n[[step]]\npath = \"elab\"\ncommand = \"elaborate\"\nparams = {{ top = [\"g\"] }}\n",
            src.display()
        ),
    );
    let (err, build) = (Buf::default(), known());
    let args = ["siliconcraft", "run", flow.as_str()]
        .map(Into::into)
        .to_vec();
    let code = sc_cli::run(
        registry(&build),
        build,
        sc_worker::Workers::from_env(),
        false,
        args,
        Box::new(Buf::default()),
        Box::new(err.clone()),
    );
    (code, err.text(), src)
}

/// An RTL diagnostic with a span is drawn with the file and the line of the text that
/// `read` stored under its logical path (`CC/...`), not with the bytes of the span.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn rtl_diagnostics_have_snippets_from_the_stored_text() {
    let (code, err, src) = run_rtl_flow(
        "module g(input logic a, output logic y);\n  if (1) begin\n    assign y = a;\n  end\nendmodule\n",
    );
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("RTL0402"), "{err}");
    assert!(err.contains("CC/g.sv:2:"), "{err}");
    assert!(err.contains("if (1) begin"), "{err}");
    assert!(!err.contains("bytes"), "{err}");
    assert!(!err.contains(src.to_str().unwrap()), "{err}");
}

/// `WRD0110` of the Word IR verifier points at the `unique case` of the RTL.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn an_assumed_one_hot_select_has_a_snippet_of_its_case() {
    let (code, err, src) = run_rtl_flow(
        "module g(input logic [1:0] s, input logic a, input logic b, output logic y);\n  always_comb begin\n    y = 1'b0;\n    unique case (s)\n      2'b01: y = a;\n      2'b10: y = b;\n      default: y = 1'b0;\n    endcase\n  end\nendmodule\n",
    );
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("note[WRD0110]"), "{err}");
    assert!(err.contains("CC/g.sv:4:"), "{err}");
    assert!(err.contains("unique case (s)"), "{err}");
    assert!(!err.contains("bytes"), "{err}");
    assert!(!err.contains(src.to_str().unwrap()), "{err}");
}
