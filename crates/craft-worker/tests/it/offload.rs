//! The offload runtime on this machine (the local transport) with the `sc-test-engine` binary:
//! submit, wait, fetch, reuse, attach, rerun, cancel, clean, the inputs and every refused case
//! that does not need another host.

#![allow(clippy::unwrap_used, clippy::panic, clippy::many_single_char_names)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use craft_worker::offload::config::{Accepts, Engine, Entry, HostConfig};
use craft_worker::offload::job::{JobResult, Request, State, Status};
use craft_worker::offload::{
    self, Host, InputSpec, JobId, JobState, Limits, Phase, Resources, Source, Submission, Transport,
};
use serde_json::{Map, Value, json};

const ENGINE: &str = env!("CARGO_BIN_EXE_sc-test-engine");

/// A host on this machine with its root in a temporary directory.
struct Fixture {
    dir: tempfile::TempDir,
    host: Host,
    config: HostConfig,
}

fn host_config(root: &Path) -> HostConfig {
    HostConfig {
        ssh: None,
        identity: None,
        ssh_options: Vec::new(),
        connect_timeout_s: None,
        command_timeout_s: Some(60),
        copy_timeout_s: Some(60),
        start_timeout_s: Some(120),
        root: root.display().to_string(),
        engines: BTreeMap::from([("test".to_owned(), "test.toml".to_owned())]),
    }
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let config = host_config(&dir.path().join("root"));
    let host = config.open("here", Job::default()).unwrap();
    Fixture { dir, host, config }
}

fn engine(version: &str, accepts: Vec<Accepts>) -> Engine {
    Engine {
        name: "test".to_owned(),
        version: version.to_owned(),
        entry: Entry::Argv(vec![ENGINE.to_owned()]),
        accepts,
        produces: None,
    }
}

fn params(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => panic!("params are an object"),
    }
}

fn input(name: &str, source: Source) -> InputSpec {
    InputSpec {
        name: name.to_owned(),
        source,
    }
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

fn resources() -> Resources {
    Resources {
        gpus: 0,
        threads: 1,
    }
}

/// Prepares and submits a request.
fn submit(
    f: &Fixture,
    e: &Engine,
    inputs: &[InputSpec],
    p: Value,
    limits: Limits,
) -> Result<offload::Submitted, Diagnostic> {
    let prepared = offload::prepare(&f.host, e, inputs, params(p), limits, resources())?;
    offload::submit(&f.host, e, &prepared)
}

fn wait(f: &Fixture, id: &JobId) -> Result<JobResult, Diagnostic> {
    let r = offload::wait(
        &f.host,
        id,
        Duration::from_millis(50),
        &Job::default(),
        &mut |_| {},
    );
    // The result is there before the engine and its shell have ended, and until then they write into the
    // folder and the job counts as alive. A loaded host makes that long.
    for _ in 0..1200 {
        if !offload::status(&f.host, id).is_ok_and(|s| s.alive) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    r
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

/// Waits until the job is running (its engine wrote a status), at most 10 s.
fn until_running(f: &Fixture, id: &JobId) -> JobState {
    for _ in 0..200 {
        let s = offload::status(&f.host, id).unwrap();
        if s.phase == Phase::Running {
            return s;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the job did not start running");
}

#[test]
fn submit_wait_fetch_and_reuse() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let data = write(f.dir.path(), "data.bin", b"offload test input\n");
    let inputs = [input("data", Source::Path(data.clone()))];
    let p = json!({"copy": "data", "steps": 2, "step_ms": 10});
    let sub = submit(&f, &e, &inputs, p.clone(), Limits::default()).unwrap();
    assert_eq!(sub.how, Submission::Started);
    assert_eq!(sub.staged.sent.len(), 1);
    assert!(sub.pid.is_some());
    let mut seen = Vec::new();
    let r = offload::wait(
        &f.host,
        &sub.id,
        Duration::from_millis(20),
        &Job::default(),
        &mut |s| {
            seen.push(s.phase);
        },
    )
    .unwrap();
    assert_eq!(r.state, State::Done);
    assert_eq!(r.metrics["steps"], json!(2));
    let (h, n) = offload::hash_file(&data).unwrap();
    assert_eq!(r.outputs["copy"].blake3, h.to_hex().to_string());
    assert_eq!(r.outputs["copy"].bytes, n);
    assert_eq!(seen.last(), Some(&Phase::Done));
    // Fetch copies the output and checks it; a second fetch copies nothing.
    let out = f.dir.path().join("out");
    let got = offload::fetch(&f.host, &sub.id, &[], &out).unwrap();
    assert_eq!(got.len(), 1);
    assert!(got[0].copied);
    assert_eq!(
        std::fs::read(out.join("copy")).unwrap(),
        b"offload test input\n"
    );
    assert!(out.join("result.json").is_file());
    assert!(!offload::fetch(&f.host, &sub.id, &["copy".to_owned()], &out).unwrap()[0].copied);
    fails(
        offload::fetch(&f.host, &sub.id, &["nope".to_owned()], &out),
        "WRK0224",
        &["no output `nope`"],
    );
    // An equal request is the same job: done, so it is reused and nothing is sent.
    let again = submit(&f, &e, &inputs, p, Limits::default()).unwrap();
    assert_eq!((again.how, &again.id), (Submission::Reused, &sub.id));
    assert_eq!(again.staged.sent, Vec::<String>::new());
    let note = again.how.note(&again.id).unwrap();
    assert_eq!(note.code().as_str(), "WRK0219");
    // A store object and a job output are inputs too, with nothing sent.
    let by_hash = [input("data", Source::Stored(h))];
    let s2 = submit(
        &f,
        &e,
        &by_hash,
        json!({"copy": "data", "steps": 0}),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(s2.staged.sent, Vec::<String>::new());
    assert_eq!(
        wait(&f, &s2.id).unwrap().outputs["copy"].blake3,
        h.to_hex().to_string()
    );
    let from = [input(
        "data",
        Source::From {
            job: sub.id.clone(),
            output: "copy".to_owned(),
        },
    )];
    let s3 = submit(
        &f,
        &e,
        &from,
        json!({"copy": "data", "steps": 1, "step_ms": 0}),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(wait(&f, &s3.id).unwrap().state, State::Done);
}

#[test]
fn attach_cancel_rerun_and_clean() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let p = json!({"steps": 400, "step_ms": 50});
    let sub = submit(&f, &e, &[], p.clone(), Limits::default()).unwrap();
    until_running(&f, &sub.id);
    let again = submit(&f, &e, &[], p.clone(), Limits::default()).unwrap();
    assert_eq!(again.how, Submission::Attached);
    assert_eq!(
        again.how.note(&again.id).unwrap().code().as_str(),
        "WRK0220"
    );
    fails(offload::clean(&f.host, &sub.id), "WRK0216", &["still runs"]);
    fails(
        offload::outcome(&offload::status(&f.host, &sub.id).unwrap()),
        "WRK0217",
        &["running"],
    );
    let after = offload::cancel(&f.host, &sub.id).unwrap();
    assert_eq!(after.phase, Phase::Cancelled);
    assert!(!after.alive);
    fails(
        offload::outcome(&after),
        "WRK0212",
        &["cancelled by offload.cancel"],
    );
    // A cancelled job of an equal request runs again; the old directory is kept as `.prev`.
    let rerun = submit(&f, &e, &[], p, Limits::default()).unwrap();
    assert_eq!(rerun.how, Submission::Rerun);
    assert_eq!(
        rerun.how.note(&rerun.id).unwrap().code().as_str(),
        "WRK0221"
    );
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &sub.id));
    assert!(PathBuf::from(format!("{}.prev", dir.display())).is_dir());
    until_running(&f, &sub.id);
    offload::cancel(&f.host, &sub.id).unwrap();
    offload::clean(&f.host, &sub.id).unwrap();
    assert!(!dir.exists());
    fails(
        offload::status(&f.host, &sub.id),
        "WRK0215",
        &["has no job"],
    );
}

#[test]
fn engine_failures() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let s = submit(
        &f,
        &e,
        &[],
        json!({"fail": true, "steps": 0}),
        Limits::default(),
    )
    .unwrap();
    fails(
        wait(&f, &s.id),
        "WRK0209",
        &["failed: code `test`", "asked to fail"],
    );
    let s = submit(&f, &e, &[], json!({"unknown": 1}), Limits::default()).unwrap();
    fails(
        wait(&f, &s.id),
        "WRK0209",
        &["code `param`", "unknown parameter `unknown`"],
    );
    let s = submit(
        &f,
        &e,
        &[],
        json!({"die": true, "steps": 3, "step_ms": 0}),
        Limits::default(),
    )
    .unwrap();
    fails(
        wait(&f, &s.id),
        "WRK0210",
        &["ended without writing result.json"],
    );
    // The manifest pins another version than the engine reports.
    let other = engine("test-2", Vec::new());
    let s = submit(&f, &other, &[], json!({"steps": 0}), Limits::default()).unwrap();
    fails(wait(&f, &s.id), "WRK0208", &["code `version`"]);
}

#[test]
fn wall_clock_limit_stops_the_job() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let limits = Limits {
        wall_s: Some(1),
        iterations: None,
    };
    let s = submit(&f, &e, &[], json!({"steps": 100, "step_ms": 100}), limits).unwrap();
    fails(
        wait(&f, &s.id),
        "WRK0211",
        &["past its wall-clock limit of 1 s"],
    );
}

#[test]
fn inputs_that_are_refused() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let missing = blake3::hash(b"never stored");
    fails(
        submit(
            &f,
            &e,
            &[input("x", Source::Stored(missing))],
            json!({}),
            Limits::default(),
        ),
        "WRK0222",
        &["has no object"],
    );
    let unknown = JobId::parse(&"a".repeat(64)).unwrap();
    let from = |job: &JobId, output: &str| {
        [input(
            "x",
            Source::From {
                job: job.clone(),
                output: output.to_owned(),
            },
        )]
    };
    fails(
        submit(
            &f,
            &e,
            &from(&unknown, "copy"),
            json!({}),
            Limits::default(),
        ),
        "WRK0215",
        &["does not have"],
    );
    let s = submit(&f, &e, &[], json!({"steps": 0}), Limits::default()).unwrap();
    wait(&f, &s.id).unwrap();
    fails(
        submit(&f, &e, &from(&s.id, "copy"), json!({}), Limits::default()),
        "WRK0224",
        &["output `copy`"],
    );
    let running = submit(
        &f,
        &e,
        &[],
        json!({"steps": 400, "step_ms": 50}),
        Limits::default(),
    )
    .unwrap();
    until_running(&f, &running.id);
    fails(
        submit(
            &f,
            &e,
            &from(&running.id, "copy"),
            json!({}),
            Limits::default(),
        ),
        "WRK0223",
        &["running, not done"],
    );
    offload::cancel(&f.host, &running.id).unwrap();
    let data = write(f.dir.path(), "d", b"x");
    let twice = [
        input("a", Source::Path(data.clone())),
        input("a", Source::Path(data.clone())),
    ];
    fails(
        submit(&f, &e, &twice, json!({}), Limits::default()),
        "WRK0218",
        &["`a` is used twice"],
    );
    fails(
        submit(
            &f,
            &e,
            &[input("a/b", Source::Path(data))],
            json!({}),
            Limits::default(),
        ),
        "WRK0218",
        &["`a/b` is not valid"],
    );
    let gone = f.dir.path().join("gone");
    fails(
        submit(
            &f,
            &e,
            &[input("a", Source::Path(gone))],
            json!({}),
            Limits::default(),
        ),
        "WRK0218",
        &["input `a`"],
    );
    fails(JobId::parse("xyz"), "WRK0232", &["`xyz`"]);
}

#[test]
fn documents_are_checked_against_accepts() {
    let f = fixture();
    let e = engine(
        "test-1",
        vec![Accepts {
            format: "sc.place.netlist".to_owned(),
            version: 1,
        }],
    );
    let other = write(
        f.dir.path(),
        "other.json",
        br#"{"format":"sc.place.result","version":1}"#,
    );
    fails(
        offload::prepare(
            &f.host,
            &e,
            &[input("doc", Source::Path(other))],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0225",
        &["`sc.place.result` v1", "accepts: sc.place.netlist v1"],
    );
    // A manifest with columns: the columns are hashed and staged with it.
    let col = write(f.dir.path(), "node_w.bin", b"0123");
    let (h, _) = offload::hash_file(&col).unwrap();
    let doc = json!({"format": "sc.place.netlist", "version": 1, "columns": {"node_w": {"file": "node_w.bin", "blake3": h.to_hex().to_string()}}});
    let manifest = write(f.dir.path(), "netlist.json", doc.to_string().as_bytes());
    let plain = write(f.dir.path(), "plain.bin", b"not a document");
    let p = offload::prepare(
        &f.host,
        &e,
        &[
            input("netlist", Source::Path(manifest.clone())),
            input("plain", Source::Path(plain)),
        ],
        Map::new(),
        Limits::default(),
        resources(),
    )
    .unwrap();
    assert!(p.files.iter().any(|(g, path)| *g == h && path == &col));
    assert_eq!(p.inputs[0].format.as_deref(), Some("sc.place.netlist v1"));
    assert_eq!(p.inputs[0].columns, 1);
    assert_eq!(p.notes.len(), 1);
    assert_eq!(p.notes[0].code().as_str(), "WRK0227");
    assert!(
        p.notes[0].message.contains("plain"),
        "{}",
        p.notes[0].message
    );
    // A column file that is not what its manifest names is not sent.
    std::fs::write(&col, b"changed").unwrap();
    fails(
        offload::prepare(
            &f.host,
            &e,
            &[input("netlist", Source::Path(manifest))],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0226",
        &["column `node_w`", "the manifest names"],
    );
}

/// A transport that corrupts every copy it sends, so the check on the far side fails.
struct Corrupt(Box<dyn Transport>);

impl Transport for Corrupt {
    fn describe(&self) -> String {
        "corrupt".to_owned()
    }
    fn exec_input(&self, argv: &[&str], input: &[u8]) -> Result<offload::Output, Diagnostic> {
        self.0.exec_input(argv, input)
    }
    fn put(&self, local: &Path, remote: &str) -> Result<(), Diagnostic> {
        self.0.put(local, remote)?;
        std::fs::write(remote, b"corrupted").unwrap();
        Ok(())
    }
    fn get(&self, remote: &str, local: &Path, max_bytes: u64) -> Result<(), Diagnostic> {
        self.0.get(remote, local, max_bytes)
    }
    fn spawn_detached(
        &self,
        argv: &[&str],
        log: &str,
        token: &str,
    ) -> Result<Option<u32>, Diagnostic> {
        self.0.spawn_detached(argv, log, token)
    }
    fn verify(&self, local: &Path, remote: &str, hash: &blake3::Hash) -> Result<bool, Diagnostic> {
        self.0.verify(local, remote, hash)
    }
}

#[test]
fn a_bad_copy_never_enters_the_store() {
    let f = fixture();
    let host = Host {
        alias: "here".to_owned(),
        root: f.host.root.clone(),
        start_timeout_s: 120,
        transport: Box::new(Corrupt(
            f.config.open("here", Job::default()).unwrap().transport,
        )),
    };
    let e = engine("test-1", Vec::new());
    let data = write(f.dir.path(), "data.bin", b"payload");
    let p = offload::prepare(
        &host,
        &e,
        &[input("data", Source::Path(data))],
        Map::new(),
        Limits::default(),
        resources(),
    )
    .unwrap();
    fails(
        offload::submit(&host, &e, &p),
        "WRK0207",
        &["does not match blake3", "it was removed"],
    );
    let cas = Path::new(&f.host.root).join("cas");
    let names: Vec<_> = std::fs::read_dir(&cas)
        .unwrap()
        .map(|d| d.unwrap().file_name())
        .collect();
    assert_eq!(names, Vec::<std::ffi::OsString>::new());
}

#[test]
fn job_files_from_the_far_side_are_checked() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let s = submit(&f, &e, &[], json!({"steps": 0}), Limits::default()).unwrap();
    wait(&f, &s.id).unwrap();
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
    std::fs::write(dir.join("status.json"), b"{not json").unwrap();
    fails(
        offload::status(&f.host, &s.id),
        "WRK0214",
        &["status.json is not valid"],
    );
    std::fs::write(dir.join("status.json"), vec![b' '; 256 * 1024 + 1]).unwrap();
    fails(
        offload::status(&f.host, &s.id),
        "WRK0214",
        &["more than the cap"],
    );
    std::fs::remove_file(dir.join("status.json")).unwrap();
    let r = json!({"state": "running", "engine": {"name": "test", "version": "test-1"}});
    std::fs::write(dir.join("result.json"), r.to_string()).unwrap();
    fails(
        offload::status(&f.host, &s.id),
        "WRK0214",
        &["does not end a job"],
    );
    let r = json!({"state": "done", "engine": {"name": "test", "version": "test-1"}, "outputs": {"../x": {"blake3": "0".repeat(64), "bytes": 1}}});
    std::fs::write(dir.join("result.json"), r.to_string()).unwrap();
    fails(
        offload::status(&f.host, &s.id),
        "WRK0214",
        &["output name `../x`"],
    );
    fails(
        Status::parse(br#"{"state":"done","started":"yesterday"}"#),
        "WRK0214",
        &["status.json is not valid"],
    );
    fails(Request::parse(br#"{"format":"x","version":1,"engine":{"name":"a","version":"b"},"inputs":{},"params":{},"limits":{"wall_s":null,"iterations":null},"resources":{"gpus":0,"threads":1}}"#), "WRK0214", &["`x` v1"]);
}

#[test]
fn failure_codes_of_a_result() {
    let state = |code: &str| JobState {
        id: JobId::parse(&"b".repeat(64)).unwrap(),
        phase: Phase::Failed,
        alive: false,
        pid: None,
        elapsed_s: None,
        nonce: None,
        request: None,
        status: None,
        result: Some(JobResult {
            state: State::Failed,
            code: Some(code.to_owned()),
            message: Some("m".to_owned()),
            engine: craft_worker::offload::EngineId {
                name: "e".to_owned(),
                version: "1".to_owned(),
            },
            metrics: BTreeMap::new(),
            outputs: BTreeMap::new(),
        }),
        log_tail: "first\nlast \u{1b}[31mline\n".to_owned(),
    };
    for (code, want) in [
        ("version", "WRK0208"),
        ("gpu", "WRK0213"),
        ("gpu_busy", "WRK0213"),
        ("wall", "WRK0211"),
        ("own", "WRK0209"),
    ] {
        let d = offload::outcome(&state(code)).unwrap_err();
        assert_eq!(d.code().as_str(), want, "{code}");
        // The escape of the far side is written as text, never passed to the terminal.
        assert!(
            d.message.contains("last log line: last \\u{1b}[31mline"),
            "{}",
            d.message
        );
    }
}

#[test]
fn the_job_id_is_the_hash_of_the_canonical_request() {
    let r = Request::new(
        craft_worker::offload::EngineId {
            name: "e".to_owned(),
            version: "1".to_owned(),
        },
        BTreeMap::new(),
        params(json!({"b": 1, "a": 2})),
        Limits::default(),
        resources(),
    );
    let text = String::from_utf8(r.canonical()).unwrap();
    assert!(text.starts_with(r#"{"engine":{"name":"e","version":"1"},"format":"sc.offload.request","inputs":{},"limits":{"iterations":null,"wall_s":null},"params":{"a":2,"b":1}"#), "{text}");
    assert_eq!(
        r.id().as_str(),
        blake3::hash(text.as_bytes()).to_hex().as_str()
    );
    assert_eq!(Request::parse(text.as_bytes()).unwrap(), r);
}

#[test]
fn host_configuration_checks() {
    let d = tempfile::tempdir().unwrap();
    let ok = host_config(&d.path().join("root"));
    ok.check("here").unwrap();
    let bad = |f: &dyn Fn(&mut HostConfig), parts: &[&str]| {
        let mut c = host_config(&d.path().join("root"));
        f(&mut c);
        fails(c.check("here"), "WRK0201", parts);
    };
    bad(
        &|c| c.root = "relative".to_owned(),
        &["`root` must be an absolute path"],
    );
    bad(
        &|c| c.ssh = Some("-oProxyCommand=x".to_owned()),
        &["`ssh` must be"],
    );
    bad(
        &|c| c.ssh = Some("user@host name".to_owned()),
        &["`ssh` must be"],
    );
    bad(&|c| c.identity = Some("k".to_owned()), &["need `ssh`"]);
    bad(
        &|c| {
            c.ssh = Some("user@remote".to_owned());
            c.identity = Some("keys/id".to_owned());
        },
        &["`identity` must be an absolute path or start with `~/`, not `keys/id`"],
    );
    let mut c = host_config(&d.path().join("root"));
    c.ssh = Some("user@remote".to_owned());
    for i in ["/keys/id", "~/keys/id"] {
        c.identity = Some(i.to_owned());
        c.check("here").unwrap();
    }
    bad(
        &|c| c.connect_timeout_s = Some(5),
        &["`connect_timeout_s` needs `ssh`"],
    );
    bad(
        &|c| c.command_timeout_s = Some(0),
        &["`command_timeout_s` must be at least 1"],
    );
    bad(
        &|c| {
            c.engines.insert("a b".to_owned(), "x".to_owned());
        },
        &["engine name `a b`"],
    );
    fails(ok.check("a/b"), "WRK0201", &["host alias `a/b`"]);
    fails(
        ok.engine_path("here", "other", d.path()),
        "WRK0203",
        &["no engine `other`", "it has: test"],
    );
    assert_eq!(
        ok.engine_path("here", "test", d.path()).unwrap(),
        d.path().join("test.toml")
    );
    // Defaults taken are a note that names them.
    let mut c = host_config(&d.path().join("root"));
    assert!(c.defaults_note("here").is_none());
    c.copy_timeout_s = None;
    c.ssh = Some("user@remote".to_owned());
    let note = c.defaults_note("here").unwrap();
    assert_eq!(note.code().as_str(), "WRK0228");
    assert_eq!(
        note.message,
        "host `here` takes the defaults connect_timeout_s = 10, copy_timeout_s = 86400"
    );
    let mut e = engine("test-1", Vec::new());
    e.check("test").unwrap();
    fails(e.check("other"), "WRK0204", &["names `test`"]);
    e.version = String::new();
    fails(e.check("test"), "WRK0204", &["empty `version`"]);
    e.version = "1".to_owned();
    e.entry = Entry::Program(String::new());
    fails(e.check("test"), "WRK0204", &["empty `entry`"]);
}

#[test]
fn transport_failures() {
    let d = tempfile::tempdir().unwrap();
    let mut c = host_config(&d.path().join("root"));
    c.command_timeout_s = Some(1);
    let host = c.open("here", Job::default()).unwrap();
    fails(
        host.transport.exec(&["sleep", "5"]),
        "WRK0230",
        &["ran longer than 1 s"],
    );
    fails(
        host.transport
            .exec(&["no-such-program-of-the-offload-test"]),
        "WRK0231",
        &["not on PATH"],
    );
    // A store under a root that cannot be made: the listing fails on the far side.
    let mut c = host_config(Path::new("/proc/no-offload-root"));
    c.command_timeout_s = Some(10);
    let host = c.open("here", Job::default()).unwrap();
    let e = engine("test-1", Vec::new());
    let data = write(d.path(), "data.bin", b"x");
    let p = offload::prepare(
        &host,
        &e,
        &[input("data", Source::Path(data))],
        Map::new(),
        Limits::default(),
        resources(),
    )
    .unwrap();
    fails(
        offload::submit(&host, &e, &p),
        "WRK0205",
        &["listing the store"],
    );
}

/// The error of a start without a pid names the exit status and the output of the start script.
/// A folder in place of the pid file ends the script at once, with status 1 and no output.
#[test]
fn a_start_without_a_pid_names_the_status_and_the_output() {
    let d = tempfile::tempdir().unwrap();
    let host = host_config(&d.path().join("root"))
        .open("here", Job::default())
        .unwrap();
    let job = d.path().join("job");
    std::fs::create_dir_all(job.join("pid/x")).unwrap();
    std::fs::write(job.join("nonce"), "t").unwrap();
    let log = job.join("log");
    fails(
        host.transport
            .spawn_detached(&["true"], log.to_str().unwrap(), "t"),
        "WRK0205",
        &["no pid in", "(exit Some(1), output ``)", "directory"],
    );
}

#[test]
fn shell_quoting() {
    use craft_worker::offload::transport::shell_quote;
    assert_eq!(shell_quote("plain"), "'plain'");
    assert_eq!(shell_quote("it's"), r"'it'\''s'");
    assert_eq!(
        shell_quote("$(rm -rf /) `x` \"y\""),
        "'$(rm -rf /) `x` \"y\"'"
    );
    // The quoted text is one word for a POSIX shell, with nothing expanded.
    let tricky = "a'b $HOME `id` \\ \"c\"\nd";
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("printf %s {}", shell_quote(tricky)))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), tricky);
}

#[test]
fn a_bad_output_is_not_fetched() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let data = write(f.dir.path(), "data.bin", b"output to check");
    let s = submit(
        &f,
        &e,
        &[input("data", Source::Path(data))],
        json!({"copy": "data", "steps": 0}),
        Limits::default(),
    )
    .unwrap();
    let r = wait(&f, &s.id).unwrap();
    let object = Path::new(&f.host.root)
        .join("cas")
        .join(&r.outputs["copy"].blake3);
    std::fs::write(&object, b"output to chec!").unwrap();
    let out = f.dir.path().join("out");
    fails(
        offload::fetch(&f.host, &s.id, &[], &out),
        "WRK0207",
        &["output `copy`", "the result names"],
    );
    assert!(!out.join("copy").exists());
}

/// The phase of an ended job never changes: a job that died with a wall-clock limit set stays
/// died after the limit has passed, and its run time stays fixed.
#[test]
fn an_ended_job_keeps_its_phase_and_run_time() {
    // Long enough that a loaded host starts and ends the job within it.
    const LIMIT_S: u64 = 10;
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let limits = Limits {
        wall_s: Some(LIMIT_S),
        iterations: None,
    };
    let s = submit(
        &f,
        &e,
        &[],
        json!({"die": true, "steps": 2, "step_ms": 0}),
        limits,
    )
    .unwrap();
    fails(
        wait(&f, &s.id),
        "WRK0210",
        &["ended without writing result.json"],
    );
    let first = offload::status(&f.host, &s.id).unwrap();
    std::thread::sleep(Duration::from_millis(LIMIT_S * 1000 + 1200));
    let later = offload::status(&f.host, &s.id).unwrap();
    assert_eq!(later.phase, Phase::Died);
    assert_eq!(first.elapsed_s, later.elapsed_s);
    assert!(
        later.elapsed_s.is_some_and(|e| e <= LIMIT_S),
        "{:?}",
        later.elapsed_s
    );
}

/// A job folder that a submit made and whose engine has not written its pid yet reads as
/// queued, so an equal submit attaches; past the start timeout it reads as died.
#[test]
fn a_starting_job_is_not_taken_for_dead() {
    let d = tempfile::tempdir().unwrap();
    let mut c = host_config(&d.path().join("root"));
    c.start_timeout_s = Some(2);
    let host = c.open("here", Job::default()).unwrap();
    let e = engine("test-1", Vec::new());
    let p = offload::prepare(
        &host,
        &e,
        &[],
        params(json!({"steps": 0})),
        Limits::default(),
        resources(),
    )
    .unwrap();
    let id = p.request.id();
    let dir = PathBuf::from(offload::run::job_dir(&host, &id));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("request.json"), p.request.canonical()).unwrap();
    assert_eq!(offload::status(&host, &id).unwrap().phase, Phase::Queued);
    let again = offload::submit(&host, &e, &p).unwrap();
    assert_eq!(again.how, Submission::Attached);
    std::thread::sleep(Duration::from_millis(3100));
    assert_eq!(offload::status(&host, &id).unwrap().phase, Phase::Died);
}

/// Two submits of one request at once start one engine; the other attaches to its job.
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "two submitters on two threads at once"
)]
fn two_submitters_start_one_engine() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let p = offload::prepare(
        &f.host,
        &e,
        &[],
        params(json!({"steps": 40, "step_ms": 50})),
        Limits::default(),
        resources(),
    )
    .unwrap();
    let hows: Vec<Submission> = std::thread::scope(|sc| {
        let a = sc.spawn(|| offload::submit(&f.host, &e, &p).unwrap().how);
        let b = sc.spawn(|| offload::submit(&f.host, &e, &p).unwrap().how);
        vec![a.join().unwrap(), b.join().unwrap()]
    });
    let started = hows.iter().filter(|h| **h == Submission::Started).count();
    assert_eq!(started, 1, "{hows:?}");
    assert!(hows.contains(&Submission::Attached), "{hows:?}");
    let id = p.request.id();
    until_running(&f, &id);
    offload::cancel(&f.host, &id).unwrap();
    let log =
        std::fs::read_to_string(PathBuf::from(offload::run::job_dir(&f.host, &id)).join("log.txt"))
            .unwrap();
    assert_eq!(log.matches("steps of").count(), 1, "{log}");
}

/// A job whose state reads as ended while its engine still lives (a cancel in progress) is
/// attached to, never started again.
#[test]
fn a_live_engine_is_never_run_twice() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let p = json!({"steps": 20, "step_ms": 2000});
    let s = submit(&f, &e, &[], p.clone(), Limits::default()).unwrap();
    until_running(&f, &s.id);
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
    std::fs::write(dir.join("status.json"), r#"{"state":"cancelled"}"#).unwrap();
    let st = offload::status(&f.host, &s.id).unwrap();
    assert_eq!((st.phase, st.alive), (Phase::Cancelled, true));
    let again = submit(&f, &e, &[], p, Limits::default()).unwrap();
    assert_eq!(again.how, Submission::Attached);
    assert!(!PathBuf::from(format!("{}.prev", dir.display())).exists());
    offload::cancel(&f.host, &s.id).unwrap();
}

/// A request and a status larger than an argument may be go to the host as input.
#[test]
fn large_requests_and_statuses_pass() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let big = "x".repeat(200 * 1024);
    // The test engine refuses the unknown parameter, after the job was made and started.
    let s = submit(&f, &e, &[], json!({"pad": big}), Limits::default()).unwrap();
    fails(wait(&f, &s.id), "WRK0209", &["unknown parameter `pad`"]);
    let s = submit(
        &f,
        &e,
        &[],
        json!({"steps": 20, "step_ms": 2000}),
        Limits::default(),
    )
    .unwrap();
    until_running(&f, &s.id);
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
    let status = json!({"state": "running", "progress": {"step": 1, "metrics": {"note": "y".repeat(200 * 1024)}}});
    std::fs::write(dir.join("status.json"), status.to_string()).unwrap();
    let after = offload::cancel(&f.host, &s.id).unwrap();
    assert_eq!(after.phase, Phase::Cancelled);
}

/// A document of a format larger than the job file cap keeps its columns; one larger than the
/// document cap is refused, never taken as no document.
#[test]
fn large_documents_keep_their_columns() {
    let f = fixture();
    let e = engine(
        "test-1",
        vec![Accepts {
            format: "sc.place.netlist".to_owned(),
            version: 1,
        }],
    );
    let col = write(f.dir.path(), "node_w.bin", b"0123");
    let (h, _) = offload::hash_file(&col).unwrap();
    let pad = "c".repeat(300 * 1024);
    let doc = json!({"format": "sc.place.netlist", "version": 1, "columns": {"node_w": {"file": "node_w.bin", "blake3": h.to_hex().to_string()}}, "clusters": pad});
    let manifest = write(f.dir.path(), "netlist.json", doc.to_string().as_bytes());
    let p = offload::prepare(
        &f.host,
        &e,
        &[input("netlist", Source::Path(manifest.clone()))],
        Map::new(),
        Limits::default(),
        resources(),
    )
    .unwrap();
    assert!(p.files.iter().any(|(g, path)| *g == h && path == &col));
    assert_eq!(p.inputs[0].columns, 1);
    // The same document from the store, as the output of a job, is read there too.
    let copy = submit(
        &f,
        &engine("test-1", Vec::new()),
        &[input("doc", Source::Path(manifest))],
        json!({"copy": "doc", "steps": 0}),
        Limits::default(),
    )
    .unwrap();
    wait(&f, &copy.id).unwrap();
    let other = engine(
        "test-1",
        vec![Accepts {
            format: "sc.place.result".to_owned(),
            version: 1,
        }],
    );
    fails(
        offload::prepare(
            &f.host,
            &other,
            &[input(
                "doc",
                Source::From {
                    job: copy.id.clone(),
                    output: "copy".to_owned(),
                },
            )],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0225",
        &["`sc.place.netlist` v1"],
    );
}

/// An input that looks like a document and is over the cap, and a document whose columns are
/// not an object, are refused with their own codes.
#[test]
fn documents_over_the_cap_or_with_bad_columns() {
    let f = fixture();
    let e = engine(
        "test-1",
        vec![Accepts {
            format: "sc.place.netlist".to_owned(),
            version: 1,
        }],
    );
    // Over the cap: a sparse file that starts like a document.
    let huge = f.dir.path().join("huge.json");
    std::fs::write(
        &huge,
        br#"{"format":"sc.place.netlist","version":1,"columns":{}}"#,
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&huge)
        .unwrap()
        .set_len(offload::input::DOC_CAP + 1)
        .unwrap();
    fails(
        offload::prepare(
            &f.host,
            &e,
            &[input("huge", Source::Path(huge))],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0233",
        &[
            "input `huge` starts like a JSON object",
            "more than the document cap of 268435456",
        ],
    );
    // Columns that are not an object.
    let bad = write(
        f.dir.path(),
        "bad.json",
        br#"{"format":"sc.place.netlist","version":1,"columns":[1]}"#,
    );
    fails(
        offload::prepare(
            &f.host,
            &e,
            &[input("bad", Source::Path(bad))],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0234",
        &["whose `columns` is not an object"],
    );
}

/// An output larger than its result states is not copied; an output named like a file of the
/// fetch is refused.
#[test]
fn outputs_are_bounded_and_named() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let data = write(f.dir.path(), "data.bin", b"small output");
    let s = submit(
        &f,
        &e,
        &[input("data", Source::Path(data))],
        json!({"copy": "data", "steps": 0}),
        Limits::default(),
    )
    .unwrap();
    let r = wait(&f, &s.id).unwrap();
    let object = Path::new(&f.host.root)
        .join("cas")
        .join(&r.outputs["copy"].blake3);
    std::fs::write(&object, vec![b'z'; 64 * 1024]).unwrap();
    let out = f.dir.path().join("out");
    fails(
        offload::fetch(&f.host, &s.id, &[], &out),
        "WRK0207",
        &["was not copied (larger than the 12 bytes"],
    );
    // From a job, an object of another size than the result states.
    fails(
        offload::prepare(
            &f.host,
            &e,
            &[input(
                "x",
                Source::From {
                    job: s.id.clone(),
                    output: "copy".to_owned(),
                },
            )],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0236",
        &["has 65536 bytes, its job states 12"],
    );
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
    let res = json!({"state": "done", "engine": {"name": "test", "version": "test-1"}, "outputs": {"result.json": {"blake3": "0".repeat(64), "bytes": 1}}});
    std::fs::write(dir.join("result.json"), res.to_string()).unwrap();
    fails(
        offload::status(&f.host, &s.id),
        "WRK0214",
        &["output name `result.json` is taken"],
    );
}

#[test]
fn a_prepared_request_must_match_its_engine() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let p = offload::prepare(&f.host, &e, &[], Map::new(), Limits::default(), resources()).unwrap();
    fails(
        offload::submit(&f.host, &engine("test-2", Vec::new()), &p),
        "WRK0235",
        &["the request is for engine `test` test-1"],
    );
}

/// The pid the engine wrote in its status (its own, not the one of the shell).
fn engine_pid(f: &Fixture, id: &JobId) -> u32 {
    let dir = PathBuf::from(offload::run::job_dir(&f.host, id));
    let v: Value =
        serde_json::from_slice(&std::fs::read(dir.join("status.json")).unwrap()).unwrap();
    u32::try_from(v["pid"].as_u64().unwrap()).unwrap()
}

/// True once `/proc/<pid>` is gone, waiting at most 5 s.
fn process_gone(pid: u32) -> bool {
    let p = PathBuf::from(format!("/proc/{pid}"));
    for _ in 0..100 {
        if !p.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// A cancel stops the engine process itself, with and without a wall-clock limit (which runs
/// the engine under `timeout`), and the shell still records how the engine ended.
#[test]
fn cancel_stops_the_engine_with_and_without_a_wall_limit() {
    for wall_s in [None, Some(3600)] {
        let f = fixture();
        let e = engine("test-1", Vec::new());
        let limits = Limits {
            wall_s,
            iterations: None,
        };
        let s = submit(&f, &e, &[], json!({"steps": 400, "step_ms": 50}), limits).unwrap();
        until_running(&f, &s.id);
        let pid = engine_pid(&f, &s.id);
        assert!(PathBuf::from(format!("/proc/{pid}")).exists());
        let after = offload::cancel(&f.host, &s.id).unwrap();
        assert_eq!((after.phase, after.alive), (Phase::Cancelled, false));
        assert!(
            process_gone(pid),
            "engine {pid} still runs, wall {wall_s:?}"
        );
        let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
        assert!(dir.join("end").is_file(), "no end, wall {wall_s:?}");
    }
}

/// An engine that exits with status 137 long before its wall-clock limit died; it was not
/// stopped at the limit.
#[test]
fn an_early_kill_status_is_not_the_wall_limit() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let limits = Limits {
        wall_s: Some(3600),
        iterations: None,
    };
    let s = submit(
        &f,
        &e,
        &[],
        json!({"exit": 137, "steps": 2, "step_ms": 0}),
        limits,
    )
    .unwrap();
    fails(
        wait(&f, &s.id),
        "WRK0210",
        &["ended without writing result.json"],
    );
    assert_eq!(offload::status(&f.host, &s.id).unwrap().phase, Phase::Died);
}

/// A transport that runs a hook before each command whose script holds `mark` (`SPAWN`: before
/// the start script).
struct Hook {
    inner: Box<dyn Transport>,
    mark: &'static str,
    run: Box<dyn Fn() + Send + Sync>,
}

impl Transport for Hook {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn exec_input(&self, argv: &[&str], input: &[u8]) -> Result<offload::Output, Diagnostic> {
        if argv.iter().any(|a| a.contains(self.mark)) {
            (self.run)();
        }
        self.inner.exec_input(argv, input)
    }
    fn put(&self, local: &Path, remote: &str) -> Result<(), Diagnostic> {
        self.inner.put(local, remote)
    }
    fn get(&self, remote: &str, local: &Path, max_bytes: u64) -> Result<(), Diagnostic> {
        self.inner.get(remote, local, max_bytes)
    }
    fn spawn_detached(
        &self,
        argv: &[&str],
        log: &str,
        token: &str,
    ) -> Result<Option<u32>, Diagnostic> {
        // The inner transport runs the start script through its own `exec`, so a hook on it
        // runs here.
        if self.mark == "SPAWN" {
            (self.run)();
        }
        self.inner.spawn_detached(argv, log, token)
    }
    fn verify(&self, local: &Path, remote: &str, hash: &blake3::Hash) -> Result<bool, Diagnostic> {
        self.inner.verify(local, remote, hash)
    }
}

/// A host of the fixture whose transport runs `hook` before the commands that hold `mark`.
fn hooked(f: &Fixture, mark: &'static str, hook: Box<dyn Fn() + Send + Sync>) -> Host {
    Host {
        alias: "here".to_owned(),
        root: f.host.root.clone(),
        start_timeout_s: 120,
        transport: Box::new(Hook {
            inner: f.config.open("here", Job::default()).unwrap().transport,
            mark,
            run: hook,
        }),
    }
}

/// Puts a job folder that a submit made and whose engine has not started (no pid).
fn starting_job(host: &Host) -> (JobId, PathBuf) {
    let e = engine("test-1", Vec::new());
    let p = offload::prepare(
        host,
        &e,
        &[],
        params(json!({"steps": 0})),
        Limits::default(),
        resources(),
    )
    .unwrap();
    let id = p.request.id();
    let dir = PathBuf::from(offload::run::job_dir(host, &id));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("request.json"), p.request.canonical()).unwrap();
    std::fs::write(dir.join("nonce"), "00aa").unwrap();
    (id, dir)
}

/// A starting job is neither cleaned nor taken as cancelled: both say what it is.
#[test]
fn a_starting_job_is_not_cleaned_or_cancelled() {
    let f = fixture();
    let (id, dir) = starting_job(&f.host);
    fails(
        offload::clean(&f.host, &id),
        "WRK0216",
        &["is starting", "no pid yet"],
    );
    assert!(dir.is_dir());
    fails(
        offload::cancel(&f.host, &id),
        "WRK0237",
        &["is starting", "no pid yet"],
    );
}

/// Clean removes only the folder it looked at, under the lock of a rerun: a held lock or a
/// folder replaced after the look leaves everything in place; a stale lock is taken over.
#[test]
fn clean_removes_only_the_folder_it_looked_at() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let s = submit(&f, &e, &[], json!({"steps": 0}), Limits::default()).unwrap();
    wait(&f, &s.id).unwrap();
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
    let lock = PathBuf::from(format!("{}.lock", dir.display()));
    std::fs::create_dir(&lock).unwrap();
    fails(
        offload::clean(&f.host, &s.id),
        "WRK0238",
        &["holds the lock", "nothing was removed"],
    );
    assert!(dir.is_dir());
    // A lock older than the start timeout is taken over.
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    std::fs::File::open(&lock)
        .unwrap()
        .set_modified(old)
        .unwrap();
    // Another submit replaces the folder between the look and the removal.
    let nonce = dir.join("nonce");
    let host = hooked(
        &f,
        "rm -rf -- \"$d\" \"$d.prev\"",
        Box::new(move || std::fs::write(&nonce, "ffff").unwrap()),
    );
    fails(
        offload::clean(&host, &s.id),
        "WRK0238",
        &["replaced its folder", "nothing was removed"],
    );
    assert!(dir.is_dir());
    assert!(!lock.exists(), "the stale lock was taken over and let go");
    // Looked at again, the folder goes.
    offload::clean(&f.host, &s.id).unwrap();
    assert!(!dir.exists());
}

/// The start script starts no engine in a folder that another submit replaced after this
/// submit made it: the submit follows the job that is there.
#[test]
fn no_engine_starts_in_a_replaced_folder() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let p = offload::prepare(
        &f.host,
        &e,
        &[],
        params(json!({"steps": 0})),
        Limits::default(),
        resources(),
    )
    .unwrap();
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &p.request.id()));
    let nonce = dir.join("nonce");
    let host = hooked(
        &f,
        "SPAWN",
        Box::new(move || std::fs::write(&nonce, "ffff").unwrap()),
    );
    let s = offload::submit(&host, &e, &p).unwrap();
    assert_eq!(s.how, Submission::Attached);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!dir.join("pid").exists());
    assert!(!dir.join("log.txt").exists());
}

/// A rerun that finds the folder replaced by another submit whose job has ended reports that
/// job as ended, not as attached.
#[test]
fn a_rerun_that_lost_the_race_to_an_ended_job_says_so() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let p = json!({"die": true, "steps": 2, "step_ms": 0});
    let s = submit(&f, &e, &[], p.clone(), Limits::default()).unwrap();
    wait(&f, &s.id).unwrap_err();
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
    let nonce = dir.join("nonce");
    let host = hooked(
        &f,
        "tmp=\"$d.tmp-$n\"",
        Box::new(move || std::fs::write(&nonce, "ffff").unwrap()),
    );
    let prepared =
        offload::prepare(&host, &e, &[], params(p), Limits::default(), resources()).unwrap();
    let again = offload::submit(&host, &e, &prepared).unwrap();
    assert_eq!(again.how, Submission::Ended);
    assert_eq!(
        again.how.note(&again.id).unwrap().code().as_str(),
        "WRK0239"
    );
    assert!(!PathBuf::from(format!("{}.prev", dir.display())).exists());
}

/// A folder that is away for a moment under the lock (the two renames of a rerun) is waited
/// for, not reported missing.
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "a second thread puts the folder back while the probe waits"
)]
fn a_probe_waits_for_a_swap_under_the_lock() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let s = submit(&f, &e, &[], json!({"steps": 0}), Limits::default()).unwrap();
    wait(&f, &s.id).unwrap();
    let dir = PathBuf::from(offload::run::job_dir(&f.host, &s.id));
    let lock = PathBuf::from(format!("{}.lock", dir.display()));
    let away = PathBuf::from(format!("{}.away", dir.display()));
    std::fs::create_dir(&lock).unwrap();
    std::fs::rename(&dir, &away).unwrap();
    let st = std::thread::scope(|sc| {
        sc.spawn(|| {
            std::thread::sleep(Duration::from_millis(800));
            std::fs::rename(&away, &dir).unwrap();
            std::fs::remove_dir(&lock).unwrap();
        });
        offload::status(&f.host, &s.id)
    });
    assert_eq!(st.unwrap().phase, Phase::Done);
}

/// A document whose keys sit in any order (here sorted, `format` past the first 4 KiB) is a
/// document; a file that starts like a JSON object and does not parse is refused; without
/// `accepts` a note says how each input was taken.
#[test]
fn documents_are_found_by_parsing() {
    let f = fixture();
    let e = engine("test-1", Vec::new());
    let col = write(f.dir.path(), "node_w.bin", b"0123");
    let (h, _) = offload::hash_file(&col).unwrap();
    let doc = json!({"clusters": "c".repeat(8 * 1024), "columns": {"node_w": {"file": "node_w.bin", "blake3": h.to_hex().to_string()}}, "format": "sc.place.netlist", "version": 1});
    let text = doc.to_string();
    assert!(text.find("\"format\"").unwrap() > 4096);
    let manifest = write(f.dir.path(), "netlist.json", text.as_bytes());
    let data = write(f.dir.path(), "data.bin", b"payload");
    let other = write(
        f.dir.path(),
        "other.json",
        br#"{"name": "x", "version": 1}"#,
    );
    let p = offload::prepare(
        &f.host,
        &e,
        &[
            input("netlist", Source::Path(manifest)),
            input("data", Source::Path(data)),
            input("other", Source::Path(other)),
        ],
        Map::new(),
        Limits::default(),
        resources(),
    )
    .unwrap();
    assert!(p.files.iter().any(|(g, path)| *g == h && path == &col));
    assert_eq!(p.notes.len(), 1);
    assert_eq!(p.notes[0].code().as_str(), "WRK0240");
    assert_eq!(
        p.notes[0].message,
        "engine `test` lists no accepts, so no input is checked against a format: data is a plain file; netlist is a sc.place.netlist v1 document with 1 column files; other is a plain file"
    );
    let broken = write(
        f.dir.path(),
        "broken.json",
        br#"{"format": "sc.place.netlist", "version": 1, "columns": "#,
    );
    fails(
        offload::prepare(
            &f.host,
            &e,
            &[input("broken", Source::Path(broken))],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0241",
        &["input `broken` starts like a JSON object and is not valid JSON"],
    );
}

/// A transport whose copies from the far side arrive changed.
struct CorruptGet(Box<dyn Transport>);

impl Transport for CorruptGet {
    fn describe(&self) -> String {
        "corrupt get".to_owned()
    }
    fn exec_input(&self, argv: &[&str], input: &[u8]) -> Result<offload::Output, Diagnostic> {
        self.0.exec_input(argv, input)
    }
    fn put(&self, local: &Path, remote: &str) -> Result<(), Diagnostic> {
        self.0.put(local, remote)
    }
    fn get(&self, remote: &str, local: &Path, max_bytes: u64) -> Result<(), Diagnostic> {
        self.0.get(remote, local, max_bytes)?;
        std::fs::write(local, br#"{"format": "x", "version": 2}"#).unwrap();
        Ok(())
    }
    fn spawn_detached(
        &self,
        argv: &[&str],
        log: &str,
        token: &str,
    ) -> Result<Option<u32>, Diagnostic> {
        self.0.spawn_detached(argv, log, token)
    }
    fn verify(&self, local: &Path, remote: &str, hash: &blake3::Hash) -> Result<bool, Diagnostic> {
        self.0.verify(local, remote, hash)
    }
}

/// The copy of a stored document is checked against its hash before it is read.
#[test]
fn a_stored_document_is_checked_against_its_hash() {
    let f = fixture();
    let doc = write(
        f.dir.path(),
        "doc.json",
        br#"{"format": "sc.place.netlist", "version": 1}"#,
    );
    let (h, _) = offload::hash_file(&doc).unwrap();
    let e = engine("test-1", Vec::new());
    let s = submit(
        &f,
        &e,
        &[input("doc", Source::Path(doc))],
        json!({"steps": 0}),
        Limits::default(),
    )
    .unwrap();
    wait(&f, &s.id).unwrap();
    let host = Host {
        alias: "here".to_owned(),
        root: f.host.root.clone(),
        start_timeout_s: 120,
        transport: Box::new(CorruptGet(
            f.config.open("here", Job::default()).unwrap().transport,
        )),
    };
    let p = offload::prepare(
        &f.host,
        &e,
        &[input("doc", Source::Stored(h))],
        Map::new(),
        Limits::default(),
        resources(),
    )
    .unwrap();
    assert_eq!(p.inputs[0].format.as_deref(), Some("sc.place.netlist v1"));
    fails(
        offload::prepare(
            &host,
            &e,
            &[input("doc", Source::Stored(h))],
            Map::new(),
            Limits::default(),
            resources(),
        ),
        "WRK0207",
        &["the copy of the document", "from the store has blake3"],
    );
}

/// The standard error of a remote command reaches a message with its control characters
/// written as escapes.
#[test]
fn remote_error_text_is_escaped() {
    let out = offload::Output {
        code: Some(1),
        stderr: b"no \x1b[31mway\n".to_vec(),
        ..offload::Output::default()
    };
    let t = out.stderr_tail();
    assert!(t.contains("no \\u{1b}[31mway"), "{t}");
    assert!(!t.contains('\u{1b}'), "{t}");
}
