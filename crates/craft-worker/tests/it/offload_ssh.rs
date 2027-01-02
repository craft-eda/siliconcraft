//! The ssh transport with the stand-ins `sc-test-ssh` and `sc-test-rsync`, which record their
//! arguments and working folder and act on local folders as ssh and rsync would: put, get,
//! verify, the order of the ssh options, the `--` before the target, the quoting of the `-e`
//! argument of rsync, relative and linked local paths, and an unreachable host.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use craft_worker::offload::config::{Engine, Entry};
use craft_worker::offload::{
    self, Host, InputSpec, Limits, Resources, Source, Ssh, SshConfig, TransportLimits,
};
use serde_json::{Value, json};

const SSH: &str = env!("CARGO_BIN_EXE_sc-test-ssh");
const RSYNC: &str = env!("CARGO_BIN_EXE_sc-test-rsync");
const ENGINE: &str = env!("CARGO_BIN_EXE_sc-test-engine");

fn hex(s: &str) -> String {
    use std::fmt::Write as _;
    s.bytes().fold(String::new(), |mut o, b| {
        let _ = write!(o, "{b:02x}");
        o
    })
}

/// A host reached through the stand-ins: its "far side" is the local folder `far`.
fn ssh_host(far: &Path, user: &str, options: &[&str]) -> Host {
    let cfg = SshConfig {
        target: format!("{user}@{}", hex(&far.display().to_string())),
        identity: None,
        options: options.iter().map(|s| (*s).to_owned()).collect(),
        connect_timeout_s: 5,
    };
    let limits = TransportLimits {
        command: Duration::from_secs(60),
        copy: Duration::from_secs(60),
    };
    Host {
        alias: "far".to_owned(),
        root: far.join("root").display().to_string(),
        start_timeout_s: 120,
        transport: Box::new(Ssh::with_programs(
            cfg,
            Job::default(),
            limits,
            SSH.into(),
            RSYNC.into(),
        )),
    }
}

fn engine() -> Engine {
    Engine {
        name: "test".to_owned(),
        version: "test-1".to_owned(),
        entry: Entry::Argv(vec![ENGINE.to_owned()]),
        accepts: Vec::new(),
        produces: None,
    }
}

fn log(far: &Path, tool: &str) -> Vec<Value> {
    std::fs::read_to_string(far.join(format!("{tool}.log")))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[track_caller]
fn fails<T>(r: Result<T, Diagnostic>, code: &str, parts: &[&str]) {
    let Err(d) = r else {
        panic!("expected {code}, got success")
    };
    assert_eq!(d.code().as_str(), code, "message: {}", d.message);
    for p in parts {
        assert!(d.message.contains(p), "message `{}` lacks `{p}`", d.message);
    }
}

/// The path of `p` relative to the working folder (both made canonical), with `..` steps.
fn relative_to_cwd(p: &Path) -> PathBuf {
    let to = std::fs::canonicalize(p).unwrap();
    let from = std::fs::canonicalize(".").unwrap();
    let (a, b): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut r = PathBuf::new();
    for _ in same..a.len() {
        r.push("..");
    }
    for c in &b[same..] {
        r.push(c);
    }
    r
}

/// A job over ssh, with inputs given by a relative path (`..` steps into a folder whose name
/// holds a `:`) and by a link, fetched into a relative folder: every local path reaches rsync
/// absolute, links are followed, and the tools run in `/`.
#[test]
fn a_job_over_ssh_with_relative_and_linked_paths() {
    let far = tempfile::tempdir().unwrap();
    // A folder in the system temporary folder, named with a `:`, named by a path relative to
    // the working folder of the test.
    let here = tempfile::Builder::new().prefix("x:y-").tempdir().unwrap();
    let rel = relative_to_cwd(here.path());
    assert!(rel.is_relative(), "{}", rel.display());
    std::fs::write(rel.join("data.bin"), b"data over ssh").unwrap();
    std::os::unix::fs::symlink(
        std::fs::canonicalize(rel.join("data.bin")).unwrap(),
        rel.join("link.bin"),
    )
    .unwrap();
    let host = ssh_host(far.path(), "fake", &["-o", "ConnectTimeout=3"]);
    let inputs = [
        InputSpec {
            name: "data".to_owned(),
            source: Source::Path(rel.join("data.bin")),
        },
        InputSpec {
            name: "link".to_owned(),
            source: Source::Path(rel.join("link.bin")),
        },
    ];
    let mut params = serde_json::Map::new();
    params.insert("copy".to_owned(), json!("link"));
    params.insert("steps".to_owned(), json!(0));
    let p = offload::prepare(
        &host,
        &engine(),
        &inputs,
        params,
        Limits::default(),
        Resources {
            gpus: 0,
            threads: 1,
        },
    )
    .unwrap();
    let sub = offload::submit(&host, &engine(), &p).unwrap();
    let r = offload::wait(
        &host,
        &sub.id,
        Duration::from_millis(50),
        &Job::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.outputs["copy"].bytes, 13);
    let got = offload::fetch(&host, &sub.id, &[], &rel.join("out")).unwrap();
    assert_eq!(std::fs::read(&got[0].path).unwrap(), b"data over ssh");
    // rsync: in `/`, absolute local paths, links followed, the remote side after `--`.
    let rsync = log(far.path(), "rsync");
    assert_ne!(rsync.len(), 0);
    for l in &rsync {
        assert_eq!(l["cwd"], "/", "{l}");
        let argv: Vec<&str> = l["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        let dash = argv.iter().position(|a| *a == "--").unwrap();
        assert_eq!(argv.len(), dash + 3, "{argv:?}");
        let local = if argv[dash + 1].starts_with("fake@") {
            argv[dash + 2]
        } else {
            argv[dash + 1]
        };
        assert!(local.starts_with('/'), "{argv:?}");
        if !argv.iter().any(|a| a.starts_with("--max-size=")) {
            assert!(
                argv.contains(&"-L"),
                "put and verify follow links: {argv:?}"
            );
        }
    }
    // ssh: the options of the host first (they win), ours after, `--`, then the target.
    let ssh = log(far.path(), "ssh");
    let argv: Vec<&str> = ssh[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(&argv[..2], &["-o", "ConnectTimeout=3"]);
    let batch = argv.iter().position(|a| *a == "BatchMode=yes").unwrap();
    let dash = argv.iter().position(|a| *a == "--").unwrap();
    assert!(batch > 1 && batch < dash, "{argv:?}");
    assert!(argv[dash + 1].starts_with("fake@"), "{argv:?}");
    assert_eq!(argv.len(), dash + 3, "one command argument: {argv:?}");
}

/// The `-e` argument of rsync reads back, with rsync's rules, as the ssh program and options.
#[test]
fn the_shell_of_rsync_is_quoted_as_rsync_reads_it() {
    let far = tempfile::tempdir().unwrap();
    let opts = ["-o", "SetEnv=GREETING='hello world'", "-o", "User=it's"];
    let host = ssh_host(far.path(), "fake", &opts);
    let local = far.path().join("a.bin");
    std::fs::write(&local, b"a").unwrap();
    std::fs::create_dir_all(far.path().join("root")).unwrap();
    host.transport
        .put(&local, &far.path().join("root/a.bin").display().to_string())
        .unwrap();
    let l = &log(far.path(), "rsync")[0];
    let words: Vec<&str> = l["shell"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(words[0], SSH);
    assert_eq!(&words[1..3], &["-o", "SetEnv=GREETING='hello world'"]);
    assert_eq!(&words[3..5], &["-o", "User=it's"]);
    assert!(words.contains(&"BatchMode=yes"));
}

/// A host that cannot be reached is `WRK0206`, through ssh and through rsync.
#[test]
fn an_unreachable_host() {
    let far = tempfile::tempdir().unwrap();
    let host = ssh_host(far.path(), "down", &[]);
    fails(
        host.transport.exec(&["true"]),
        "WRK0206",
        &["Connection refused"],
    );
    let local = far.path().join("a.bin");
    std::fs::write(&local, b"a").unwrap();
    fails(
        host.transport.put(&local, "/nowhere/a.bin"),
        "WRK0206",
        &["lost the connection"],
    );
}
