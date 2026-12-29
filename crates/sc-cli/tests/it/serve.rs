//! `siliconcraft serve` as a process: it prints where it serves, answers, and stops on SIGTERM.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

use sc_tiles::http::{Conn, Target};

#[test]
fn sc_serve_serves_a_checkpoint_and_stops_on_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = sc_server::testing::write_checkpoint(dir.path());
    let run = sc_server::testing::run_dir(dir.path(), "run");
    let mut child = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--run"])
        .arg(&run)
        .arg(&checkpoint)
        .args(["--threads", "2"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
    let sock = run.join("session.sock");
    assert_eq!(ready["socket"], sock.display().to_string());
    assert_eq!(ready["reused"], false);
    assert!(ready["pyramid"].as_str().unwrap().ends_with(".sctiles"));
    let cid = ready["content_id"].as_str().unwrap().to_owned();

    let mut conn = Conn::connect(&Target::Unix(sock.clone())).unwrap();
    let meta = conn.get("/v1/meta").unwrap();
    assert_eq!(meta.status, 200);
    assert!(String::from_utf8_lossy(&meta.body).contains(&cid));
    let found = conn
        .get(&format!("/v1/{cid}/cmd/design.find?name=u0"))
        .unwrap();
    assert_eq!(
        found.status,
        200,
        "{}",
        String::from_utf8_lossy(&found.body)
    );
    assert!(String::from_utf8_lossy(&found.body).contains("\"u0\""));
    assert!(run.join("session.json").exists());

    // SIGTERM ends it with exit code 0 and removes its files.
    let status = Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(status.success());
    let mut waited = 0;
    let exit = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        waited += 1;
        assert!(waited < 200, "siliconcraft serve did not stop on SIGTERM");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(exit.code(), Some(0));
    assert!(!sock.exists());
    assert!(!run.join("session.json").exists());

    // A directory that others can write is refused with APP1401 and exit code 1.
    let open = sc_server::testing::run_dir(dir.path(), "open");
    std::fs::set_permissions(&open, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--run"])
        .arg(&open)
        .arg(&checkpoint)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("APP1401"), "{err}");
    assert_eq!(out.status.code(), Some(1), "{err}");
}

#[test]
fn sc_serve_live_runs_a_registry_command_and_refuses_an_existing_work_directory() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = sc_server::testing::write_checkpoint(dir.path());
    let run = sc_server::testing::run_dir(dir.path(), "run");
    let work = dir.path().join("work");
    let mut child = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--live", "--run"])
        .arg(&run)
        .arg("--work")
        .arg(&work)
        .arg(&checkpoint)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
    assert_eq!(ready["mode"], "live");
    let sock = run.join("session.sock");
    let request = |method: &str, target: &str, body: &str| -> (u16, serde_json::Value) {
        let mut s = UnixStream::connect(&sock).unwrap();
        s.write_all(
            format!(
                "{method} {target} HTTP/1.1\r\nHost: t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let status = out.split(' ').nth(1).unwrap().parse().unwrap();
        let body = out.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        (
            status,
            serde_json::from_str(body).unwrap_or(serde_json::Value::Null),
        )
    };
    let (code, status) = request("GET", "/v1/status", "");
    assert_eq!(code, 200);
    assert_eq!(status["mode"], "live");
    let body = serde_json::json!({"command": "db.stats", "params": {}, "expected": status["key"]});
    let (code, reply) = request("POST", "/v1/command", &body.to_string());
    assert_eq!(code, 200, "{reply}");
    assert_eq!(reply["outcome"], "accepted", "{reply}");
    assert!(reply["output"].is_object(), "{reply}");
    let (code, hist) = request("GET", "/v1/history", "");
    assert_eq!(code, 200);
    assert_eq!(hist["records"][0]["command"], "db.stats");
    assert_eq!(hist["max_accepted_commands"], 200);

    let status = Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(child.wait().unwrap().code(), Some(0));

    // The work directory exists now: a second live server refuses it (APP0501) and exits 1.
    let run2 = sc_server::testing::run_dir(dir.path(), "run2");
    let out = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--live", "--run"])
        .arg(&run2)
        .arg("--work")
        .arg(&work)
        .arg(&checkpoint)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("APP0501"), "{err}");
    assert_eq!(out.status.code(), Some(1), "{err}");
    // `--live` needs `--work` and the other way round, and the whole pyramid (a usage error, exit
    // code 2).
    for args in [
        vec!["--live"],
        vec!["--work", "x"],
        vec!["--live", "--work", "x", "--on-demand"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
            .arg("serve")
            .arg("--run")
            .arg(&run2)
            .args(&args)
            .arg(&checkpoint)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn sc_serve_on_demand_has_no_pyramid_and_serves_tiles() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = sc_server::testing::write_checkpoint(dir.path());
    let run = sc_server::testing::run_dir(dir.path(), "run");
    let mut child = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--on-demand", "--exit-on-stdin-close", "--run"])
        .arg(&run)
        .arg(&checkpoint)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
    assert_eq!(ready["pyramid"], serde_json::Value::Null, "{line}");
    assert_eq!(ready["reused"], false);
    assert!(!run.join("tiles").exists());
    let cid = ready["content_id"].as_str().unwrap();
    let mut conn = Conn::connect(&Target::Unix(run.join("session.sock"))).unwrap();
    let tile = conn.get(&format!("/v1/t/{cid}/p/0/0/0")).unwrap();
    assert_eq!(tile.status, 200);
    assert_eq!(tile.body[..4], [0x28, 0xb5, 0x2f, 0xfd], "a zstd frame");
    drop(child.stdin.take());
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn sc_serve_stops_when_its_standard_input_ends() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = sc_server::testing::write_checkpoint(dir.path());
    let run = sc_server::testing::run_dir(dir.path(), "run");
    let mut child = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--run"])
        .arg(&run)
        .arg(&checkpoint)
        .args(["--threads", "2", "--exit-on-stdin-close"])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let sock = run.join("session.sock");
    assert!(sock.exists(), "{line}");
    // The server runs as long as the pipe is open.
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        child.try_wait().unwrap().is_none(),
        "it stopped with its input open"
    );
    // The client goes away: the server stops, exits 0 and removes its socket.
    drop(child.stdin.take());
    let mut waited = 0;
    let exit = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        waited += 1;
        assert!(
            waited < 200,
            "siliconcraft serve did not stop at the end of its input"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(exit.code(), Some(0));
    assert!(!sock.exists());
}

#[test]
fn without_the_flag_a_closed_input_does_not_stop_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = sc_server::testing::write_checkpoint(dir.path());
    let run = sc_server::testing::run_dir(dir.path(), "run");
    let mut child = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--run"])
        .arg(&run)
        .arg(&checkpoint)
        .args(["--threads", "2"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(child.try_wait().unwrap().is_none());
    let _ = Command::new("kill").arg(child.id().to_string()).status();
    let _ = child.wait();
}

#[test]
fn sc_serve_live_says_how_many_commands_its_history_keeps() {
    use std::io::Read;
    for (extra, text) in [
        (vec![], "200 accepted commands"),
        (vec!["--history-commands", "7"], "7 accepted commands"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = sc_server::testing::write_checkpoint(dir.path());
        let run = sc_server::testing::run_dir(dir.path(), "run");
        let mut child = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
            .args(["serve", "--live", "--run"])
            .arg(&run)
            .arg("--work")
            .arg(dir.path().join("work"))
            .args(&extra)
            .arg(&checkpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let _ = Command::new("kill").arg(child.id().to_string()).status();
        let mut err = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .unwrap();
        let _ = child.wait();
        assert!(
            err.contains("APP1107") && err.contains(text),
            "{extra:?}: {err}"
        );
    }
}

/// A knob of `siliconcraft serve --set` is checked as `siliconcraft run --set` checks it: an unknown one and a value
/// that does not fit are errors at start, with the codes of `siliconcraft run`, and the server does not start.
#[test]
fn sc_serve_refuses_an_unknown_knob_and_a_bad_value_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = sc_server::testing::write_checkpoint(dir.path());
    for (n, (set, code, text)) in [
        ("no.such.knob=1", "APP0201", "unknown knob `no.such.knob`"),
        ("timing.clocks=sideways", "API0004", "timing.clocks"),
    ]
    .into_iter()
    .enumerate()
    {
        let run = sc_server::testing::run_dir(dir.path(), &format!("refused{n}"));
        let out = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
            .args(["serve", "--run"])
            .arg(&run)
            .arg(&checkpoint)
            .args(["--set", set])
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text_out = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{set}: {text_out}");
        assert!(text_out.contains(code), "{set}: {text_out}");
        assert!(text_out.contains(text), "{set}: {text_out}");
        assert!(!run.join("session.sock").exists(), "{set}: it started");
    }
}

/// A known knob that no command of the view and not the timer reads is said at start (APP1420),
/// one that the timer reads is not, and the server still starts.
#[test]
fn sc_serve_says_a_knob_that_nothing_of_the_view_reads() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = sc_server::testing::write_checkpoint(dir.path());
    let run = sc_server::testing::run_dir(dir.path(), "run");
    let mut child = Command::new(env!("CARGO_BIN_EXE_siliconcraft"))
        .args(["serve", "--run"])
        .arg(&run)
        .arg(&checkpoint)
        .args(["--set", "place.global.max_iters=7"])
        .args(["--set", "timing.clocks=ideal"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    if line.is_empty() {
        let mut e = String::new();
        child.stderr.take().unwrap().read_to_string(&mut e).unwrap();
        panic!("no ready line: {e}");
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(err.contains("APP1420"), "{err}");
    assert!(
        err.contains("knob `place.global.max_iters` of `--set` is read by no command of the view"),
        "{err}"
    );
    assert!(!err.contains("timing.clocks"), "{err}");
}
