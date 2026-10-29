#![cfg(unix)]
#![allow(clippy::unwrap_used, reason = "test fixtures")]
#[derive(Clone, Default)]
struct Buffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
impl std::io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn run(args: Vec<std::ffi::OsString>) -> (i32, String, String) {
    let build = sc_app::BuildId::from_parts("0.0.0", Some("0123456789ab"), false);
    let registry = sc_app::Registry::standard(&build).unwrap();
    let out = Buffer::default();
    let err = Buffer::default();
    let code = sc_cli::run(
        registry,
        build,
        Ok(sc_worker::Workers::default()),
        false,
        std::iter::once("sc".into()).chain(args).collect(),
        Box::new(out.clone()),
        Box::new(err.clone()),
    );
    let stdout = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    let stderr = String::from_utf8(err.0.lock().unwrap().clone()).unwrap();
    (code, stdout, stderr)
}

#[test]
fn serve_preserves_checkpoint_codes_and_reports_selected_policy_on_stderr() {
    let directory = tempfile::tempdir().unwrap();
    let checkpoint = directory.path().join("bad.sckpt");
    std::fs::write(&checkpoint, b"not a checkpoint").unwrap();
    let (code, out, err) = run(vec![
        "serve".into(),
        checkpoint.into_os_string(),
        "--run".into(),
        directory.path().as_os_str().into(),
    ]);
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert!(err.contains("DB0102"), "{err}");
    assert!(err.contains("APP1020"));
    assert!(err.contains("poll_ms=10"));
    assert!(err.contains("cancel_requests=1"));
}

#[test]
fn service_commands_reject_flow_options_and_bad_limits_without_stdout() {
    let (code, out, err) = run(["rpc-proxy", "literal run", "--set", "run.seed=1"]
        .into_iter()
        .map(Into::into)
        .collect());
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert!(err.contains("APP1021"));
    assert!(err.contains("--set"));
    let directory = tempfile::tempdir().unwrap();
    let limits = directory.path().join("limits.json");
    std::fs::write(&limits, br#"{"unknown":1}"#).unwrap();
    let (code, out, err) = run(vec![
        "serve".into(),
        "unused.sckpt".into(),
        "--run".into(),
        directory.path().as_os_str().into(),
        "--limits".into(),
        limits.into_os_string(),
    ]);
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert!(err.contains("APP1004"));
    assert!(err.contains("unknown field"));
    assert!(err.contains("unknown"));
}

#[test]
fn serving_commands_have_explicit_paths_and_policy_options() {
    let build = sc_app::BuildId::from_parts("0.0.0", None, false);
    let registry = sc_app::Registry::standard(&build).unwrap();
    let command = sc_cli::args::command(&registry, &build);
    let matches = command
        .clone()
        .try_get_matches_from([
            "sc",
            "serve",
            "a.sckpt",
            "--run",
            "run dir",
            "--poll-ms",
            "7",
            "--cancel-requests",
            "2",
        ])
        .unwrap();
    let serve = matches.subcommand_matches("serve").unwrap();
    assert_eq!(serve.get_one::<String>("checkpoint").unwrap(), "a.sckpt");
    assert_eq!(serve.get_one::<u64>("poll_ms"), Some(&7));
    let matches = command
        .try_get_matches_from(["sc", "rpc-proxy", "a b';$(x)"])
        .unwrap();
    assert_eq!(
        matches
            .subcommand_matches("rpc-proxy")
            .unwrap()
            .get_one::<String>("run")
            .unwrap(),
        "a b';$(x)"
    );
}

#[test]
fn remote_option_like_run_path_reaches_actual_cli_as_path_without_help_stdout() {
    use std::process::Command;
    let argv = sc_view::transport::RemoteTransport::ssh()
        .argv("fixture-host", "--help")
        .unwrap();
    let shell = format!("sc() {{ printf '%s\\0' \"$@\"; }}; {}", argv[2]);
    let decoded = Command::new("sh").args(["-c", &shell]).output().unwrap();
    assert!(decoded.status.success(), "{:?}", decoded.stderr);
    let words: Vec<&str> = std::str::from_utf8(&decoded.stdout)
        .unwrap()
        .split_terminator('\0')
        .collect();
    let build = sc_app::BuildId::from_parts("0.0.0", None, false);
    let registry = sc_app::Registry::standard(&build).unwrap();
    let parsed = sc_cli::args::command(&registry, &build)
        .try_get_matches_from(std::iter::once("sc").chain(words.iter().copied()))
        .unwrap();
    assert_eq!(
        parsed
            .subcommand_matches("rpc-proxy")
            .unwrap()
            .get_one::<String>("run")
            .unwrap(),
        "--help"
    );
    let dir = tempfile::tempdir().unwrap();
    let actual = Command::new(env!("CARGO_BIN_EXE_sc"))
        .args(&words)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(actual.status.code(), Some(1));
    assert_eq!(actual.stdout, Vec::<u8>::new());
    let stderr = String::from_utf8(actual.stderr).unwrap();
    assert!(stderr.contains("APP1012"), "{stderr}");
}
