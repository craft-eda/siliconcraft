//! End-to-end tests of the `sc` command line, through `sc_cli::run`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, Mutex};

use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_app::{BuildId, Registry};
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
    CommandMeta {
        id,
        doc: "A test command.",
        kind: CommandKind::Query,
        undoable: false,
        cancellable: false,
        stability: Stability::Experimental,
        knobs,
        inputs: &[],
        outputs: &[],
        requires: &[],
        provides: &[],
        invalidates: &[],
    }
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
    files: Vec<String>,
}

/// Echoes a list that is not a declared input.
struct FilesCmd;

impl Command<Ctx> for FilesCmd {
    type Params = FilesParams;
    type Output = Vec<String>;

    fn meta(&self) -> CommandMeta {
        meta("t.files", &[])
    }

    fn run(&self, _: &mut Ctx, p: FilesParams) -> Result<Vec<String>, Diagnostic> {
        Ok(p.files)
    }
}

#[derive(Deserialize, JsonSchema)]
struct JsonParams {
    cfg: serde_json::Value,
    n: Option<u32>,
    on: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
struct JsonOut {
    cfg: serde_json::Value,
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

fn known() -> BuildId {
    BuildId::from_parts("0.0.0", Some("0123456789ab"), false)
}

fn registry(build: &BuildId) -> Registry {
    let mut reg = Registry::standard(build).unwrap();
    reg.add_knobs(vec![backend_knob("demo"), opt_out_knob("demo")]);
    reg.add(Box::new(BackendCmd));
    reg.add(Box::new(FilesCmd));
    reg.add(Box::new(JsonCmd));
    reg.finish().unwrap()
}

/// The exit code, stdout and stderr of `sc args`.
fn go_with(build: BuildId, args: &[&str]) -> (i32, String, String) {
    let (out, err) = (Buf::default(), Buf::default());
    let full = std::iter::once("sc")
        .chain(args.iter().copied())
        .map(Into::into)
        .collect();
    let code = sc_cli::run(
        registry(&build),
        build,
        full,
        Box::new(out.clone()),
        Box::new(err.clone()),
    );
    (code, out.text(), err.text())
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
    for word in ["flow", "explain", "db"] {
        assert!(out.contains(word), "{word} missing in:\n{out}");
    }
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

#[test]
fn flow_run_writes_run_dir() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let run = d.path().join("run");
    let (code, _, err) = go(&["--run-dir", run.to_str().unwrap(), "flow", "run", &flow]);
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
        "flow",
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
    let (code, _, err) = go(&["--run-dir", run.to_str().unwrap(), "flow", "run", &flow]);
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
    assert!(err.contains("error[KRN0001]"), "{err}");
}

#[test]
fn hermetic_rejects_opt_out_set() {
    let (code, _, err) = go(&[
        "--hermetic",
        "--set",
        "kernel.nondeterministic.demo=true",
        "t",
        "backend",
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("APP0402"), "{err}");
}

#[test]
fn unknown_build_prints_note() {
    let unknown = || BuildId::from_parts("0.0.0", None, false);
    let (code, _, err) = go_with(unknown(), &["db", "stats"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("note[APP0302]"), "{err}");
    let (code, _, err) = go_with(unknown(), &["--hermetic", "db", "stats"]);
    assert_eq!(code, 1);
    assert!(err.contains("note[APP0302]"), "{err}");
    assert!(err.contains("error[APP0302]"), "{err}");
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
    let (code, _, err) = go(&["flow", "run", "/no/such/dir/flow.toml"]);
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

#[test]
fn resume_from_input_run() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let (a, b) = (d.path().join("a"), d.path().join("b"));
    let (code, _, err) = go(&["--run-dir", a.to_str().unwrap(), "flow", "run", &flow]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = go(&[
        "--run-dir",
        b.to_str().unwrap(),
        "flow",
        "run",
        &flow,
        "--from",
        "b",
        "--input-run",
        a.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(b.join("config.lock").exists());
}

#[test]
fn from_root_without_input_run() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(d.path(), "f.toml", TWO_STATS);
    let (code, _, err) = go(&["flow", "run", &flow, "--from", "a"]);
    assert_eq!(code, 0, "{err}");
}

#[test]
fn failing_flow_exits_one() {
    let d = tempfile::tempdir().unwrap();
    let flow = write(
        d.path(),
        "f.toml",
        "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\nparams = { x = 1 }\n",
    );
    let (code, _, err) = go(&["flow", "run", &flow]);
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
    assert_eq!(out.trim(), "sc 0.0.0+0123456789ab");
}

#[test]
fn binary_prints_version() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_sc"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("sc 0.0.0+"), "{text}");
}
