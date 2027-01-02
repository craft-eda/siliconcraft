//! The worker manifest format and the slang job path, exercised end to end with a recorded
//! exchange: a stand-in worker (a shell script) writes the fixture, `craft_worker::run` starts it
//! from a manifest in the format that `nix build .#sc-workers` writes.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use craft_frontend::slang::{SlangExchange, SlangInput};
use craft_kernel::Job;
use craft_worker::{Budgets, Limits, Outcome, WorkerEnv, Workers, run};

fn crate_dir() -> PathBuf {
    PathBuf::from(crate::manifest_dir())
}

#[test]
fn manifest_and_recorded_job() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = crate_dir().join("tests/exchange/ops_arith.json");
    let script = dir.path().join("sc-slang-worker");
    // The arguments are those of the real worker; the stand-in checks them and answers with
    // the recorded exchange. The worker runs with a cleared environment, so the script
    // carries the PATH of the test.
    let path = std::env::var("PATH").unwrap_or_default();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexport PATH='{path}'\n[ \"$1 $2 $3 $4 $5 $6\" = \"--request bundle.json --out exchange.json --sandbox-report sandbox.txt\" ] || exit 2\n\
             echo landlock > sandbox.txt\n\
             [ -s bundle.json ] || exit 2\ncp '{}' exchange.json\n",
            fixture.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let version = std::fs::read_to_string(crate_dir().join("../../workers/slang/VERSION")).unwrap();
    let digest = blake3::hash(&std::fs::read(&script).unwrap())
        .to_hex()
        .to_string();
    let manifest = dir.path().join("workers.json");
    std::fs::write(
        &manifest,
        serde_json::json!({
            "format": 1,
            "workers": {"slang": {
                "path": script.to_str().unwrap(),
                "version": version.trim(),
                "blake3": digest,
            }}
        })
        .to_string(),
    )
    .unwrap();

    let workers = Workers::from_manifest(&manifest).expect("manifest loads");
    let pin = workers.pin("slang").expect("slang is pinned");
    assert_eq!(pin.version, version.trim());
    assert_eq!(pin.blake3, digest);

    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let job = Job::default();
    let env = WorkerEnv {
        workers: &workers,
        job: &job,
        scratch: &scratch,
        limits: Limits {
            hang_guard: Duration::from_secs(30),
        },
    };
    let input = SlangInput {
        bundle: b"{}".to_vec(),
    };
    let out = run(
        &env,
        &SlangExchange::default(),
        &input,
        Budgets { conflicts: 0 },
        "elaborate",
    )
    .unwrap();
    let Outcome::Done(done) = out else {
        panic!("exhausted")
    };
    assert_eq!(done.exchange.slang, version.trim());
    assert_eq!(done.exchange.modules.len(), 1);
}

#[test]
fn a_digest_that_does_not_match_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("w");
    std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = dir.path().join("workers.json");
    std::fs::write(
        &manifest,
        serde_json::json!({"format": 1, "workers": {"slang": {
            "path": script.to_str().unwrap(), "version": "v", "blake3": "0".repeat(64)}}})
        .to_string(),
    )
    .unwrap();
    let workers = Workers::from_manifest(&manifest).unwrap();
    let scratch = dir.path().join("s");
    std::fs::create_dir(&scratch).unwrap();
    let job = Job::default();
    let env = WorkerEnv {
        workers: &workers,
        job: &job,
        scratch: &scratch,
        limits: Limits {
            hang_guard: Duration::from_secs(5),
        },
    };
    let input = SlangInput { bundle: Vec::new() };
    let err = run(
        &env,
        &SlangExchange::default(),
        &input,
        Budgets { conflicts: 0 },
        "t",
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "WRK0003");
}
