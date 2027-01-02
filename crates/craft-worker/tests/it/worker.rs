//! Tests of the worker runner, with the `sc-test-worker` binary.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use craft_worker::{
    BudgetKind, Budgets, Exchange, Limits, Outcome, Request, Response, WorkerEnv, WorkerPin,
    Workers, run,
};

const BIN: &str = env!("CARGO_BIN_EXE_sc-test-worker");

/// The time limit of a worker that crashes, in ms. A crash ends only when the core dump handler
/// of the host is done with it, which takes many seconds on a loaded host.
const CRASH_MS: u64 = 300_000;

fn digest_of(path: &Path) -> String {
    blake3::hash(&std::fs::read(path).unwrap())
        .to_hex()
        .to_string()
}

fn manifest_text(path: &str, version: &str, digest: &str) -> String {
    serde_json::json!({
        "format": 1,
        "workers": {"test": {"path": path, "version": version, "blake3": digest}}
    })
    .to_string()
}

fn workers_for(dir: &Path, path: &str, digest: &str) -> Workers {
    let manifest = dir.join("workers.json");
    std::fs::write(&manifest, manifest_text(path, "1", digest)).unwrap();
    Workers::from_manifest(&manifest).unwrap()
}

fn good_workers(dir: &Path) -> Workers {
    workers_for(dir, BIN, &digest_of(Path::new(BIN)))
}

/// Sends a request as it is and returns the response.
struct Raw(Request);

impl Exchange for Raw {
    type Input = ();
    type Output = Response;

    fn worker(&self) -> &'static str {
        "test"
    }

    fn request(&self, (): &(), _budgets: Budgets) -> Result<Request, Diagnostic> {
        Ok(self.0.clone())
    }

    fn response(&self, (): &(), resp: Response) -> Result<Outcome<Response>, Diagnostic> {
        Ok(Outcome::Done(resp))
    }
}

fn req(args: &[&str]) -> Request {
    Request {
        args: args.iter().map(|s| (*s).to_owned()).collect(),
        stdin: Vec::new(),
        files: Vec::new(),
        outputs: Vec::new(),
        max_output_bytes: 1 << 20,
    }
}

/// Passes the conflict budget as an argument and maps exit 10 to exhaustion.
struct Budget;

impl Exchange for Budget {
    type Input = u64;
    type Output = String;

    fn worker(&self) -> &'static str {
        "test"
    }

    fn request(&self, work: &u64, budgets: Budgets) -> Result<Request, Diagnostic> {
        Ok(req(&[
            "budget",
            "--conflicts",
            &budgets.conflicts.to_string(),
            "--work",
            &work.to_string(),
        ]))
    }

    fn response(&self, _: &u64, resp: Response) -> Result<Outcome<String>, Diagnostic> {
        if resp.exit == 10 {
            return Ok(Outcome::Exhausted(BudgetKind::Conflicts));
        }
        Ok(Outcome::Done(String::from_utf8(resp.stdout).unwrap()))
    }
}

fn limits(ms: u64) -> Limits {
    Limits {
        hang_guard: Duration::from_millis(ms),
    }
}

fn go(
    workers: &Workers,
    job: &Job,
    scratch: &Path,
    ms: u64,
    request: Request,
    task: &str,
) -> Result<Response, Diagnostic> {
    let env = WorkerEnv {
        workers,
        job,
        scratch,
        limits: limits(ms),
    };
    match run(&env, &Raw(request), &(), Budgets { conflicts: 0 }, task)? {
        Outcome::Done(r) => Ok(r),
        Outcome::Exhausted(_) => unreachable!("Raw never exhausts"),
    }
}

fn code(r: Result<Response, Diagnostic>) -> String {
    r.unwrap_err().code().as_str().to_owned()
}

fn assert_pid_gone(job_dir: &Path) {
    let pid: u32 = std::fs::read_to_string(job_dir.join("pid.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "process {pid} is still running"
    );
}

#[test]
fn echo_round_trips_stdin_and_files() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let mut r = req(&["echo"]);
    r.stdin = b"abc".to_vec();
    r.files = vec![("in.txt".into(), b"xyz".to_vec())];
    r.outputs = vec!["out.txt".into()];
    let resp = go(&w, &Job::default(), d.path(), 10_000, r, "t1").unwrap();
    assert_eq!(resp.exit, 0);
    assert_eq!(resp.stdout, b"abc");
    assert_eq!(resp.files["out.txt"], b"xyz");
    assert!(!d.path().join("test-t1").exists());
}

#[test]
fn outputs_above_the_cap_are_not_read() {
    // The cap is 10 bytes: an output of 10 bytes is read, one of 11 is only measured.
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    for (n, task) in [(10usize, "at"), (11, "above")] {
        let mut r = req(&["echo"]);
        r.files = vec![("in.txt".into(), vec![b'x'; n])];
        r.outputs = vec!["out.txt".into()];
        r.max_output_bytes = 10;
        let resp = go(&w, &Job::default(), d.path(), 10_000, r, task).unwrap();
        if n == 10 {
            assert_eq!(resp.files["out.txt"], vec![b'x'; 10]);
            assert!(resp.too_large.is_empty());
        } else {
            assert!(resp.files.is_empty());
            assert_eq!(resp.too_large["out.txt"], 11);
        }
    }
}

#[test]
fn standard_output_keeps_its_last_bytes() {
    // One byte more than the limit on standard output: the first byte is dropped.
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let n = usize::try_from(craft_worker::STREAM_LIMIT).unwrap();
    let mut r = req(&["echo"]);
    let mut stdin = vec![b'a'];
    stdin.extend(std::iter::repeat_n(b'b', n));
    r.stdin = stdin;
    let resp = go(&w, &Job::default(), d.path(), 10_000, r, "big").unwrap();
    assert_eq!(resp.stdout.len(), n);
    assert!(resp.stdout.iter().all(|b| *b == b'b'));
}

#[test]
fn budgets_are_passed_through() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let job = Job::default();
    let env = WorkerEnv {
        workers: &w,
        job: &job,
        scratch: d.path(),
        limits: limits(10_000),
    };
    let b = Budgets { conflicts: 1000 };
    match run(&env, &Budget, &10, b, "a").unwrap() {
        Outcome::Done(s) => assert_eq!(s, "conflicts=1000\n"),
        Outcome::Exhausted(_) => panic!("exhausted"),
    }
    match run(&env, &Budget, &2000, b, "b").unwrap() {
        Outcome::Exhausted(k) => assert_eq!(k, BudgetKind::Conflicts),
        Outcome::Done(_) => panic!("not exhausted"),
    }
}

#[test]
fn hang_guard_fails_the_step() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let err = go(&w, &Job::default(), d.path(), 1000, req(&["hang"]), "t1").unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0103");
    wait_for_pid(&d.path().join("test-t1"));
    assert_pid_gone(&d.path().join("test-t1"));
}

/// Waits until the hanging worker has written its pid file.
fn wait_for_pid(dir: &Path) {
    // At most 30 s.
    for _ in 0..6000 {
        if dir.join("pid.txt").exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("worker did not start");
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "test cancels from a second thread"
)]
fn cancel_kills_worker() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let job = Job::default();
    let job_dir = d.path().join("test-t1");
    let err = std::thread::scope(|s| {
        let j = job.clone();
        let dir = job_dir.clone();
        s.spawn(move || {
            wait_for_pid(&dir);
            std::thread::sleep(Duration::from_millis(100));
            j.cancel();
        });
        go(&w, &job, d.path(), 60_000, req(&["hang"]), "t1").unwrap_err()
    });
    assert_eq!(err.code().as_str(), "KRN0003");
    assert_pid_gone(&job_dir);
}

#[test]
fn cancelled_job_does_not_spawn() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let job = Job::default();
    job.cancel();
    assert_eq!(
        code(go(&w, &job, d.path(), 10_000, req(&["version"]), "t1")),
        "KRN0003"
    );
    assert!(!d.path().join("test-t1").exists());
}

#[test]
fn crash_is_wrk0102() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let err = go(
        &w,
        &Job::default(),
        d.path(),
        CRASH_MS,
        req(&["crash"]),
        "t1",
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0102");
    let tail = err.payload["stderr_tail"].as_str().unwrap();
    assert!(tail.contains("about to crash"), "{tail}");
    assert!(d.path().join("test-t1").exists());
}

/// Fails when the message or the payload holds any of the absolute `prefixes`.
fn assert_relative(err: &Diagnostic, prefixes: &[String], what: &str) {
    let all = serde_json::to_string(err).unwrap();
    for p in prefixes {
        assert!(!all.contains(p.as_str()), "{what}: {p} in {all}");
    }
}

#[test]
fn diagnostics_have_no_absolute_path() {
    let d = tempfile::tempdir().unwrap();
    let bin_dir = Path::new(BIN).parent().unwrap().display().to_string();
    let prefixes = vec![
        d.path().display().to_string(),
        bin_dir,
        "/nonexistent".to_owned(),
    ];
    let w = good_workers(d.path());
    let go1 = |w: &Workers, ms: u64, r: Request, task: &str| {
        go(w, &Job::default(), d.path(), ms, r, task).unwrap_err()
    };

    // WRK0102 keeps the job directory name and stays relative.
    let err = go1(&w, CRASH_MS, req(&["crash"]), "t1");
    assert_eq!(err.code().as_str(), "WRK0102");
    assert_eq!(err.payload["job_dir"], "test-t1");
    assert_relative(&err, &prefixes, "WRK0102");

    // The stderr tail names paths under the scratch directory relative to it.
    let err = go1(&w, CRASH_MS, req(&["paths-crash"]), "t9");
    assert_eq!(err.code().as_str(), "WRK0102");
    let tail = err.payload["stderr_tail"].as_str().unwrap();
    assert!(tail.contains("cwd test-t9\n"), "{tail}");
    assert!(tail.contains("file test-t9/data.txt\n"), "{tail}");
    assert_relative(&err, &prefixes, "WRK0102 tail");

    // WRK0103: the hang guard.
    let err = go1(&w, 300, req(&["hang"]), "t2");
    assert_eq!(err.code().as_str(), "WRK0103");
    assert_eq!(err.payload["job_dir"], "test-t2");
    assert_relative(&err, &prefixes, "WRK0103");

    // WRK0104: a missing output.
    let mut r = req(&["version"]);
    r.outputs = vec!["nope.txt".into()];
    let err = go1(&w, 10_000, r, "t3");
    assert_eq!(err.code().as_str(), "WRK0104");
    assert_relative(&err, &prefixes, "WRK0104");

    // WRK0105: the job directory exists. The message names it relative to the scratch.
    std::fs::create_dir(d.path().join("test-t4")).unwrap();
    let err = go1(&w, 10_000, req(&["version"]), "t4");
    assert_eq!(err.code().as_str(), "WRK0105");
    assert!(err.message.contains("test-t4"), "{}", err.message);
    assert_relative(&err, &prefixes, "WRK0105");

    // WRK0001: not pinned, with and without a manifest.
    let err = w.pin("other").unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0001");
    assert!(err.message.contains("workers.json"), "{}", err.message);
    assert_relative(&err, &prefixes, "WRK0001");

    // WRK0002: a bad manifest is named by its file name.
    let bad = d.path().join("bad.json");
    std::fs::write(&bad, "not json").unwrap();
    let err = Workers::from_manifest(&bad).unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0002");
    assert!(err.message.contains("bad.json"), "{}", err.message);
    assert_relative(&err, &prefixes, "WRK0002");
    let err = Workers::from_manifest(&d.path().join("absent.json")).unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0002");
    assert_relative(&err, &prefixes, "WRK0002 absent");

    // WRK0003: digest mismatch, naming the worker and the binary file name.
    let w = workers_for(d.path(), BIN, &"0".repeat(64));
    let err = go1(&w, 10_000, req(&["version"]), "t5");
    assert_eq!(err.code().as_str(), "WRK0003");
    assert!(err.message.contains("`test`"), "{}", err.message);
    assert!(err.message.contains("sc-test-worker"), "{}", err.message);
    assert_relative(&err, &prefixes, "WRK0003");

    // WRK0101: cannot be read, and cannot start (right digest, not executable).
    let w = workers_for(d.path(), "/nonexistent/sc-worker-test", &"0".repeat(64));
    let err = go1(&w, 10_000, req(&["version"]), "t6");
    assert_eq!(err.code().as_str(), "WRK0101");
    assert!(err.message.contains("sc-worker-test"), "{}", err.message);
    assert_relative(&err, &prefixes, "WRK0101 read");
    let plain = d.path().join("plain-worker");
    std::fs::write(&plain, b"not executable").unwrap();
    let w = workers_for(d.path(), plain.to_str().unwrap(), &digest_of(&plain));
    let err = go1(&w, 10_000, req(&["version"]), "t7");
    assert_eq!(err.code().as_str(), "WRK0101");
    assert!(err.message.contains("cannot start"), "{}", err.message);
    assert!(err.message.contains("plain-worker"), "{}", err.message);
    assert_relative(&err, &prefixes, "WRK0101 start");

    // WRK0106: a bad name.
    let mut r = req(&["version"]);
    r.files = vec![("a/b".into(), Vec::new())];
    let err = go1(&good_workers(d.path()), 10_000, r, "t8");
    assert_eq!(err.code().as_str(), "WRK0106");
    assert_relative(&err, &prefixes, "WRK0106");
}

#[test]
fn exit_code_reaches_exchange() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let resp = go(
        &w,
        &Job::default(),
        d.path(),
        10_000,
        req(&["exit", "3"]),
        "t1",
    )
    .unwrap();
    assert_eq!(resp.exit, 3);
}

#[test]
fn missing_output_is_wrk0104() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let mut r = req(&["version"]);
    r.outputs = vec!["nope.txt".into()];
    assert_eq!(
        code(go(&w, &Job::default(), d.path(), 10_000, r, "t1")),
        "WRK0104"
    );
}

#[test]
fn bad_file_name_is_wrk0106() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    for name in ["../x", "stdout", "stdin", "stderr", ".", "..", "a/b", ""] {
        let mut r = req(&["version"]);
        r.files = vec![(name.into(), Vec::new())];
        assert_eq!(
            code(go(&w, &Job::default(), d.path(), 10_000, r, "t1")),
            "WRK0106",
            "{name}"
        );
    }
    assert!(!d.path().join("test-t1").exists());
}

#[test]
fn bad_task_name() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    for name in ["../x", "a/b", "", ".."] {
        let r = go(
            &w,
            &Job::default(),
            d.path(),
            10_000,
            req(&["version"]),
            name,
        );
        assert_eq!(code(r), "WRK0106", "{name}");
    }
}

#[test]
fn bad_output_name() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    for name in ["../x", "a/b", "stdout"] {
        let mut r = req(&["version"]);
        r.outputs = vec![name.into()];
        assert_eq!(
            code(go(&w, &Job::default(), d.path(), 10_000, r, "t1")),
            "WRK0106",
            "{name}"
        );
    }
}

#[test]
fn missing_binary_is_wrk0101() {
    let d = tempfile::tempdir().unwrap();
    let w = workers_for(d.path(), "/nonexistent/sc-worker-test", &"0".repeat(64));
    let err = go(
        &w,
        &Job::default(),
        d.path(),
        10_000,
        req(&["version"]),
        "t1",
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0101");
    assert!(err.message.contains("sc-worker-test"), "{}", err.message);
    assert!(!d.path().join("test-t1").exists());
}

#[test]
fn existing_job_dir_is_wrk0105() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    std::fs::create_dir(d.path().join("test-t1")).unwrap();
    assert_eq!(
        code(go(
            &w,
            &Job::default(),
            d.path(),
            10_000,
            req(&["version"]),
            "t1"
        )),
        "WRK0105"
    );
}

#[test]
fn env_is_cleared() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let resp = go(&w, &Job::default(), d.path(), 10_000, req(&["env"]), "t1").unwrap();
    assert_eq!(
        String::from_utf8(resp.stdout).unwrap(),
        "LC_ALL=C\nTZ=UTC\n"
    );
}

#[test]
fn digest_mismatch_is_wrk0003() {
    let d = tempfile::tempdir().unwrap();
    let w = workers_for(d.path(), BIN, &"0".repeat(64));
    assert_eq!(
        code(go(
            &w,
            &Job::default(),
            d.path(),
            10_000,
            req(&["version"]),
            "t1"
        )),
        "WRK0003"
    );
    assert!(!d.path().join("test-t1").exists());
}

#[test]
fn unknown_worker_is_wrk0001() {
    let d = tempfile::tempdir().unwrap();
    let w = Workers::default();
    let err = w.pin("test").unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0001");
    assert!(err.message.contains("SC_WORKERS"), "{}", err.message);
    assert_eq!(
        code(go(
            &w,
            &Job::default(),
            d.path(),
            10_000,
            req(&["version"]),
            "t1"
        )),
        "WRK0001"
    );
    let loaded = good_workers(d.path());
    let err = loaded.pin("other").unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0001");
    assert!(err.message.contains("workers.json"), "{}", err.message);
}

#[test]
fn manifest_not_valid_is_wrk0002() {
    let d = tempfile::tempdir().unwrap();
    let hex = "a".repeat(64);
    let entry = |extra: &str, path: &str, digest: &str| {
        format!(
            r#"{{"format":1,"workers":{{"t":{{"path":"{path}","version":"1","blake3":"{digest}"{extra}}}}}}}"#
        )
    };
    let cases = [
        "not json".to_owned(),
        entry(r#","extra":1"#, "/bin/x", &hex),
        entry("", "", &hex),
        entry("", "/bin/x", "abc"),
        entry("", "/bin/x", &"G".repeat(64)),
        r#"{"format":2,"workers":{}}"#.to_owned(),
        r#"{"format":1,"workers":{},"more":1}"#.to_owned(),
        entry("", "/bin/x", &hex).replace("\"t\"", "\"a/b\""),
    ];
    for (i, text) in cases.iter().enumerate() {
        let p = d.path().join(format!("m{i}.json"));
        std::fs::write(&p, text).unwrap();
        let err = Workers::from_manifest(&p).unwrap_err();
        assert_eq!(err.code().as_str(), "WRK0002", "case {i}: {text}");
    }
    let err = Workers::from_manifest(&d.path().join("absent.json")).unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0002");
    // A valid one loads.
    let p = d.path().join("ok.json");
    std::fs::write(&p, entry("", "/bin/x", &hex)).unwrap();
    let w = Workers::from_manifest(&p).unwrap();
    let pin: &WorkerPin = w.pin("t").unwrap();
    assert_eq!(pin.path, Path::new("/bin/x"));
}

#[test]
fn identity_lists_version_and_digest() {
    let d = tempfile::tempdir().unwrap();
    let digest = digest_of(Path::new(BIN));
    let w = workers_for(d.path(), BIN, &digest);
    let want: BTreeMap<String, String> = [("test".to_owned(), format!("1 blake3:{digest}"))].into();
    assert_eq!(w.identity(), want);
    assert!(Workers::default().identity().is_empty());
}

#[test]
fn same_request_same_response() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let mut r = req(&["echo"]);
    r.stdin = b"abc".to_vec();
    r.files = vec![("in.txt".into(), b"xyz".to_vec())];
    r.outputs = vec!["out.txt".into()];
    let first = go(&w, &Job::default(), d.path(), 10_000, r.clone(), "a").unwrap();
    let second = go(&w, &Job::default(), d.path(), 10_000, r, "b").unwrap();
    assert_eq!(first, second);
}

/// True when the process is gone, or only a zombie that init has not reaped yet.
fn is_dead(pid: u32) -> bool {
    for _ in 0..1000 {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => return true,
            Ok(t) if t.rsplit(") ").next().is_some_and(|r| r.starts_with('Z')) => return true,
            Ok(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    false
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "test cancels from a second thread"
)]
fn cancel_kills_children_too() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let job = Job::default();
    let job_dir = d.path().join("test-t1");
    let err = std::thread::scope(|s| {
        let j = job.clone();
        let dir = job_dir.clone();
        s.spawn(move || {
            wait_for_pid(&dir);
            j.cancel();
        });
        go(&w, &job, d.path(), 60_000, req(&["hang-child"]), "t1").unwrap_err()
    });
    assert_eq!(err.code().as_str(), "KRN0003");
    assert_pid_gone(&job_dir);
    let child: u32 = std::fs::read_to_string(job_dir.join("child.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(is_dead(child), "child {child} is still running");
}

#[test]
fn duplicate_names_are_wrk0106() {
    let d = tempfile::tempdir().unwrap();
    let w = good_workers(d.path());
    let file = |n: &str| (n.to_owned(), Vec::new());
    let out = |n: &str| n.to_owned();
    let cases = [
        (vec![file("a"), file("a")], vec![]),
        (vec![], vec![out("o"), out("o")]),
        (vec![file("a")], vec![out("a")]),
    ];
    for (files, outputs) in cases {
        let mut r = req(&["version"]);
        r.files = files;
        r.outputs = outputs;
        assert_eq!(
            code(go(&w, &Job::default(), d.path(), 10_000, r, "t1")),
            "WRK0106"
        );
    }
    assert!(!d.path().join("test-t1").exists());
}

#[test]
fn digest_is_checked_once_per_set() {
    use std::os::unix::fs::PermissionsExt;

    let d = tempfile::tempdir().unwrap();
    let copy = d.path().join("worker-copy");
    let binary = std::fs::canonicalize(BIN).unwrap();
    let quoted_binary = binary.to_str().unwrap().replace('\'', "'\\''");
    let script = format!("#!/bin/sh\nexec '{quoted_binary}' \"$@\"\n");
    std::fs::write(&copy, &script).unwrap();
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o700)).unwrap();
    let digest = digest_of(&copy);
    let w = workers_for(d.path(), copy.to_str().unwrap(), &digest);
    go(
        &w,
        &Job::default(),
        d.path(),
        10_000,
        req(&["version"]),
        "a",
    )
    .unwrap();
    // A shell comment changes the digest without invalidating a signed binary.
    std::fs::write(&copy, format!("{script}# changed digest\n")).unwrap();
    assert_ne!(digest_of(&copy), digest);
    go(
        &w,
        &Job::default(),
        d.path(),
        10_000,
        req(&["version"]),
        "b",
    )
    .unwrap();
    let fresh = Workers::from_manifest(&d.path().join("workers.json")).unwrap();
    assert_eq!(
        code(go(
            &fresh,
            &Job::default(),
            d.path(),
            10_000,
            req(&["version"]),
            "c"
        )),
        "WRK0003"
    );
}

#[test]
fn limits_from_default_knobs() {
    use craft_api::knob::{KnobValues, Knobs};
    let mut v = KnobValues::new();
    for def in craft_worker::WorkerKnobs::defs() {
        v.insert(def.name, def.default);
    }
    assert_eq!(
        Limits::from_knobs(&v).unwrap().hang_guard,
        Duration::from_secs(3600)
    );
}

#[test]
fn worker_env_of_env() {
    use craft_api::knob::{KnobValue, KnobValues, Knobs};
    use craft_kernel::Env;
    use std::sync::Arc;

    let d = tempfile::tempdir().unwrap();
    let workers = good_workers(d.path());
    let mut env = Env::default();
    for def in craft_worker::WorkerKnobs::defs() {
        env.knobs.insert(def.name, def.default);
    }
    env.knobs
        .insert("worker.hang_guard".into(), KnobValue::Int(7));
    env.provided.put(Arc::new(workers.clone()));
    env.scratch = Some(d.path().to_path_buf());
    let w = WorkerEnv::of(&env).unwrap();
    assert_eq!(w.limits.hang_guard, Duration::from_secs(7));
    assert_eq!(w.scratch, d.path());
    assert_eq!(w.workers.identity(), workers.identity());

    // No workers: WRK0001 with the hint of `Workers::pin`.
    env.provided = craft_kernel::provided::Provided::default();
    let e = WorkerEnv::of(&env).unwrap_err();
    assert_eq!(e.code().as_str(), "WRK0001");
    assert!(e.message.contains("SC_WORKERS"), "{}", e.message);

    // A value of another type is no workers.
    env.provided.put(Arc::new(String::from("not workers")));
    let e = WorkerEnv::of(&env).unwrap_err();
    assert_eq!(e.code().as_str(), "WRK0001");

    // No scratch folder.
    env.provided.put(Arc::new(workers));
    env.scratch = None;
    let e = WorkerEnv::of(&env).unwrap_err();
    assert_eq!(e.code().as_str(), "WRK0107");
    assert!(e.message.contains("scratch"), "{}", e.message);

    // A missing knob is API0003, not a default.
    env.scratch = Some(d.path().to_path_buf());
    env.knobs = KnobValues::new();
    assert_eq!(WorkerEnv::of(&env).unwrap_err().code().as_str(), "API0003");
}

/// A release layout below `root`: `<root>/bin/siliconcraft` (a stand-in file), the worker at
/// `<root>/libexec/siliconcraft/sc-test-worker` and the manifest next to it with a relative path
/// and the given digest. Returns the path of the executable.
fn bundle(root: &Path, digest: &str) -> PathBuf {
    let libexec = root.join("libexec/siliconcraft");
    std::fs::create_dir_all(&libexec).unwrap();
    std::fs::copy(BIN, libexec.join("sc-test-worker")).unwrap();
    std::fs::write(
        libexec.join("workers.json"),
        manifest_text("sc-test-worker", "1", digest),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    root.join("bin/siliconcraft")
}

#[test]
fn relative_path_is_relative_to_the_manifest() {
    let d = tempfile::tempdir().unwrap();
    bundle(d.path(), &digest_of(Path::new(BIN)));
    let manifest = d.path().join("libexec/siliconcraft/workers.json");
    let w = Workers::from_manifest(&manifest).unwrap();
    let pin = w.pin("test").unwrap();
    assert_eq!(
        pin.path,
        d.path().join("libexec/siliconcraft/sc-test-worker")
    );
    // Not relative to the working directory or to the executable.
    assert!(pin.path.is_file());
    // The worker really runs from that path.
    let resp = go(
        &w,
        &Job::default(),
        d.path(),
        10_000,
        req(&["version"]),
        "t1",
    )
    .unwrap();
    assert_eq!(resp.exit, 0);
}

#[test]
fn locate_finds_the_manifest_next_to_the_executable() {
    let d = tempfile::tempdir().unwrap();
    let exe = bundle(d.path(), &digest_of(Path::new(BIN)));
    // `<exe dir>/../libexec/siliconcraft/workers.json`
    let w = Workers::locate(None, Some(&exe)).unwrap();
    let want = d.path().join("bin/../libexec/siliconcraft/sc-test-worker");
    assert_eq!(w.pin("test").unwrap().path, want);
    // `<exe dir>/libexec/siliconcraft/workers.json` comes first, as in a flat archive.
    let flat = tempfile::tempdir().unwrap();
    let flat_exe = flat.path().join("siliconcraft");
    let libexec = flat.path().join("libexec/siliconcraft");
    std::fs::create_dir_all(&libexec).unwrap();
    std::fs::write(
        libexec.join("workers.json"),
        manifest_text("flat-worker", "1", &"b".repeat(64)),
    )
    .unwrap();
    let w = Workers::locate(None, Some(&flat_exe)).unwrap();
    assert_eq!(w.pin("test").unwrap().path, libexec.join("flat-worker"));
    // Nothing next to the executable: an empty set. So is an unknown executable.
    let none = tempfile::tempdir().unwrap();
    let w = Workers::locate(None, Some(&none.path().join("siliconcraft"))).unwrap();
    assert_eq!(w.pin("test").unwrap_err().code().as_str(), "WRK0001");
    assert!(Workers::locate(None, None).unwrap().identity().is_empty());
}

#[test]
fn sc_workers_wins_over_the_bundled_manifest() {
    let d = tempfile::tempdir().unwrap();
    let exe = bundle(d.path(), &digest_of(Path::new(BIN)));
    let other = tempfile::tempdir().unwrap();
    let manifest = other.path().join("m.json");
    std::fs::write(&manifest, manifest_text("/bin/other", "9", &"c".repeat(64))).unwrap();
    let w = Workers::locate(Some(manifest.as_os_str()), Some(&exe)).unwrap();
    assert_eq!(w.pin("test").unwrap().path, Path::new("/bin/other"));
    // A set variable that names no file is an error, not a fall back to the bundle.
    let err = Workers::locate(
        Some(other.path().join("absent.json").as_os_str()),
        Some(&exe),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0002");
}

#[test]
fn bundled_manifest_keeps_the_digest_strict() {
    let d = tempfile::tempdir().unwrap();
    let exe = bundle(d.path(), &"0".repeat(64));
    let w = Workers::locate(None, Some(&exe)).unwrap();
    assert_eq!(
        code(go(
            &w,
            &Job::default(),
            d.path(),
            10_000,
            req(&["version"]),
            "t1"
        )),
        "WRK0003"
    );
    assert!(!d.path().join("test-t1").exists());
}

#[test]
fn locate_prefers_the_manifest_beside_the_executable() {
    let d = tempfile::tempdir().unwrap();
    let write = |dir: &Path, worker: &str| {
        let libexec = dir.join("libexec/siliconcraft");
        std::fs::create_dir_all(&libexec).unwrap();
        std::fs::write(
            libexec.join("workers.json"),
            manifest_text(worker, "1", &"d".repeat(64)),
        )
        .unwrap();
        libexec
    };
    let beside = write(&d.path().join("bin"), "beside");
    write(d.path(), "above");
    let exe = d.path().join("bin/siliconcraft");
    let w = Workers::locate(None, Some(&exe)).unwrap();
    assert_eq!(w.pin("test").unwrap().path, beside.join("beside"));
}

#[cfg(unix)]
#[test]
fn locate_resolves_a_symlinked_executable() {
    // The installer links `bin/siliconcraft` to `share/current/siliconcraft`.
    let d = tempfile::tempdir().unwrap();
    let real = d.path().join("share/v1");
    let libexec = real.join("libexec/siliconcraft");
    std::fs::create_dir_all(&libexec).unwrap();
    std::fs::write(
        libexec.join("workers.json"),
        manifest_text("linked-worker", "1", &"e".repeat(64)),
    )
    .unwrap();
    std::fs::write(real.join("siliconcraft"), b"").unwrap();
    std::os::unix::fs::symlink(&real, d.path().join("share/current")).unwrap();
    std::fs::create_dir(d.path().join("bin")).unwrap();
    let link = d.path().join("bin/siliconcraft");
    std::os::unix::fs::symlink(d.path().join("share/current/siliconcraft"), &link).unwrap();
    let w = Workers::locate(None, Some(&link)).unwrap();
    let want = real
        .canonicalize()
        .unwrap()
        .join("libexec/siliconcraft/linked-worker");
    assert_eq!(w.pin("test").unwrap().path, want);
}
