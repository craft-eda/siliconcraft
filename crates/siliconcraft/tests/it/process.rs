//! The `siliconcraft` binary as a process: its version, its allocator, the run directory that a
//! run writes and the exit codes. The command line itself is tested in `craft-cli`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;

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

/// `siliconcraft run FLOW` with a flow file that has no step is `APP0419` in the real binary
/// too: without `--run-dir` it would number one under `./.sc/runs`, and none is made.
#[test]
fn a_flow_without_steps_claims_no_run_directory() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "empty.toml", "");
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
