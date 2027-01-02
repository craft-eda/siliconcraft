//! A trivial offload engine (contract `sc.offload.request` v1) for checks of the offload
//! runtime: `sc-test-engine --job <dir> --cas <dir>`.
//!
//! It runs `steps` steps of `step_ms` milliseconds (at most `limits.iterations`), writes its
//! progress to `status.json`, and copies the input named by `copy` to the output `copy`.
//! Parameters: `steps` (default 5), `step_ms` (default 1000), `copy` (an input name, no copy
//! when absent), `fail` (end with state `failed`, code `test`), `die` (exit after the first
//! step without a result), `exit` (exit with this status after the first step, without a
//! result), `ignore_cancel` (ignore `SIGTERM`). Any other key fails with code
//! `param`; a request for another engine version fails with code `version`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use craft_worker::offload::job::{EngineId, FileRef, JobResult, Progress, Request, State, Status};
use serde_json::{Value, json};

/// The version this engine reports.
const VERSION: &str = "test-1";
/// The variable that marks the run after the re-start that ignores `SIGTERM`.
const TRAPPED: &str = "SC_TEST_ENGINE_TRAPPED";

#[allow(
    clippy::disallowed_methods,
    reason = "an engine reports the time of its status"
)]
fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64().floor())
}

/// Writes `value` to `dir/name` by rename.
fn write_json(dir: &Path, name: &str, value: &Value) -> std::io::Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&craft_api::json::canonical_bytes(value))?;
    f.sync_all()?;
    std::fs::rename(&tmp, dir.join(name))
}

struct Run {
    job: PathBuf,
    started: f64,
}

impl Run {
    fn status(&self, state: State, step: u64, of: u64, message: &str) {
        let s = Status {
            state,
            pid: Some(std::process::id()),
            started: Some(self.started),
            updated: Some(now()),
            progress: Some(Progress {
                step,
                of: Some(of),
                metrics: BTreeMap::from([("value".to_owned(), json!(step * 3))]),
            }),
            message: Some(message.to_owned()),
        };
        if let Ok(v) = serde_json::to_value(&s) {
            let _ = write_json(&self.job, "status.json", &v);
        }
    }

    fn result(
        &self,
        state: State,
        code: Option<&str>,
        message: &str,
        steps: u64,
        outputs: BTreeMap<String, FileRef>,
    ) -> ExitCode {
        let r = JobResult {
            state,
            code: code.map(str::to_owned),
            message: Some(message.to_owned()),
            engine: EngineId {
                name: "test".to_owned(),
                version: VERSION.to_owned(),
            },
            metrics: BTreeMap::from([("steps".to_owned(), json!(steps))]),
            outputs,
        };
        let ok = serde_json::to_value(&r)
            .is_ok_and(|v| write_json(&self.job, "result.json", &v).is_ok());
        self.status(state, steps, steps, message);
        eprintln!("sc-test-engine: {} {message}", state.as_str());
        if ok && state == State::Done {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }
    }
}

fn parse_args() -> Option<(PathBuf, PathBuf)> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [a, j, b, c] if a == "--job" && b == "--cas" => Some((PathBuf::from(j), PathBuf::from(c))),
        _ => None,
    }
}

/// Starts this program again under `sh` with `SIGTERM` ignored (an ignored signal stays
/// ignored across `exec`), so a cancel needs `SIGKILL`.
fn restart_ignoring_term() -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("sc-test-engine"));
    std::process::Command::new("sh")
        .arg("-c")
        .arg("trap '' TERM; exec \"$0\" \"$@\"")
        .arg(exe)
        .args(std::env::args_os().skip(1))
        .env(TRAPPED, "1")
        .exec()
}

fn copy_into_store(cas: &Path, f: &FileRef) -> std::io::Result<FileRef> {
    let from = cas.join(&f.blake3);
    let tmp = cas.join(format!(".tmp-out-{}", std::process::id()));
    std::fs::copy(&from, &tmp)?;
    let (h, n) = craft_worker::offload::hash_file(&tmp)?;
    let hex = h.to_hex().to_string();
    std::fs::rename(&tmp, cas.join(&hex))?;
    Ok(FileRef {
        blake3: hex,
        bytes: n,
    })
}

/// The output `copy`: the input named by the parameter `copy`, put into the store. No
/// outputs without the parameter; the failure code and message of the result otherwise.
fn copy_output(
    req: &Request,
    cas: &Path,
) -> Result<BTreeMap<String, FileRef>, (&'static str, String)> {
    let mut outputs = BTreeMap::new();
    if let Some(name) = req.params.get("copy").and_then(Value::as_str) {
        let f = req
            .inputs
            .get(name)
            .ok_or_else(|| ("param", format!("`copy` names no input `{name}`")))?;
        let r = copy_into_store(cas, f).map_err(|e| ("io", e.to_string()))?;
        outputs.insert("copy".to_owned(), r);
    }
    Ok(outputs)
}

fn main() -> ExitCode {
    let Some((job, cas)) = parse_args() else {
        eprintln!("usage: sc-test-engine --job <dir> --cas <dir>");
        return ExitCode::from(2);
    };
    let run = Run {
        job: job.clone(),
        started: now(),
    };
    let req = match std::fs::read(job.join("request.json"))
        .map_err(|e| e.to_string())
        .and_then(|b| Request::parse(&b).map_err(|d| d.message))
    {
        Ok(r) => r,
        Err(e) => return run.result(State::Failed, Some("request"), &e, 0, BTreeMap::new()),
    };
    if req.engine.version != VERSION {
        return run.result(
            State::Failed,
            Some("version"),
            &format!(
                "this engine is {VERSION}, the request pins {}",
                req.engine.version
            ),
            0,
            BTreeMap::new(),
        );
    }
    let known = [
        "steps",
        "step_ms",
        "copy",
        "fail",
        "die",
        "exit",
        "ignore_cancel",
    ];
    if let Some(k) = req.params.keys().find(|k| !known.contains(&k.as_str())) {
        return run.result(
            State::Failed,
            Some("param"),
            &format!("unknown parameter `{k}`"),
            0,
            BTreeMap::new(),
        );
    }
    let flag = |k: &str| req.params.get(k).and_then(Value::as_bool).unwrap_or(false);
    if flag("ignore_cancel") && std::env::var_os(TRAPPED).is_none() {
        let e = restart_ignoring_term();
        return run.result(
            State::Failed,
            Some("start"),
            &e.to_string(),
            0,
            BTreeMap::new(),
        );
    }
    let steps = req
        .params
        .get("steps")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .min(req.limits.iterations.unwrap_or(u64::MAX));
    let step_ms = req
        .params
        .get("step_ms")
        .and_then(Value::as_u64)
        .unwrap_or(1000);
    run.status(State::Running, 0, steps, "started");
    eprintln!("sc-test-engine: {steps} steps of {step_ms} ms");
    for i in 1..=steps {
        std::thread::sleep(std::time::Duration::from_millis(step_ms));
        run.status(State::Running, i, steps, "running");
        eprintln!("sc-test-engine: step {i} of {steps}");
        if i == 1 && flag("die") {
            eprintln!("sc-test-engine: dying without a result");
            std::process::exit(3);
        }
        if let (1, Some(code)) = (i, req.params.get("exit").and_then(Value::as_i64)) {
            eprintln!("sc-test-engine: exiting with status {code}");
            std::process::exit(i32::try_from(code).unwrap_or(1));
        }
    }
    if flag("fail") {
        return run.result(
            State::Failed,
            Some("test"),
            "asked to fail",
            steps,
            BTreeMap::new(),
        );
    }
    let outputs = match copy_output(&req, &cas) {
        Ok(o) => o,
        Err((code, message)) => {
            return run.result(State::Failed, Some(code), &message, steps, BTreeMap::new());
        }
    };
    run.result(State::Done, None, "done", steps, outputs)
}
