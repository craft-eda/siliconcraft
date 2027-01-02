//! Tests of the slang process driver, with the `sc-fake-slang` worker.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_frontend::exchange::build::ExBuilder;
use craft_frontend::exchange::bundle::{CompilationUnit, SlangOptions};
use craft_frontend::exchange::model::{DiagSeverity, Exchange, SlangDiag};
use craft_frontend::exchange::{read, write};
use craft_frontend::rtl::{Rtl, RtlInput};
use craft_frontend::sandbox::Sandbox;
use craft_frontend::slang::{Elaborated, elaborate_bundle_in, request};
use craft_kernel::Job;
use craft_worker::{Limits, WorkerEnv, Workers};

const BIN: &str = env!("CARGO_BIN_EXE_sc-fake-slang");

fn workers(dir: &Path) -> Workers {
    let digest = blake3::hash(&std::fs::read(BIN).unwrap())
        .to_hex()
        .to_string();
    let manifest = dir.join("workers.json");
    let text = serde_json::json!({
        "format": 1,
        "workers": {"slang": {"path": BIN, "version": "fake", "blake3": digest}}
    })
    .to_string();
    std::fs::write(&manifest, text).unwrap();
    Workers::from_manifest(&manifest).unwrap()
}

fn rtl_with(header: Option<(&str, Vec<u8>)>) -> Rtl {
    let headers = header
        .map(|(p, t)| (p.to_owned(), String::from_utf8(t).unwrap()))
        .into_iter()
        .collect();
    Rtl::new(RtlInput {
        sources: vec![("a.sv".to_owned(), "module m; endmodule\n".to_owned())],
        headers,
        include_dirs: Vec::new(),
        defines: Vec::new(),
        unit: CompilationUnit::Single,
    })
    .unwrap()
}

fn run(rtl: &Rtl, keep: &mut Option<tempfile::TempDir>) -> Result<Elaborated, Vec<Diagnostic>> {
    run_in(rtl, keep, Sandbox::Auto)
}

fn run_in(
    rtl: &Rtl,
    keep: &mut Option<tempfile::TempDir>,
    sandbox: Sandbox,
) -> Result<Elaborated, Vec<Diagnostic>> {
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let job = Job::default();
    let env = WorkerEnv {
        workers: &w,
        job: &job,
        scratch: &scratch,
        limits: Limits {
            hang_guard: Duration::from_secs(20),
        },
    };
    let bundle = request(rtl, &["top".to_owned()], &[], &SlangOptions::default());
    let r = elaborate_bundle_in(&env, bundle, sandbox);
    *keep = Some(dir);
    r
}

fn good_exchange() -> Exchange {
    let mut b = ExBuilder::new();
    let t = b.bits(1, false, false);
    let mut m = b.module("m");
    m.input("a", t);
    m.output("y", t);
    m.done();
    b.finish(&[0])
}

fn with_exchange(bytes: Vec<u8>) -> Rtl {
    rtl_with(Some(("sc-fake/exchange.json", bytes)))
}

#[test]
fn fake_round_trips_exchange() {
    let ex = good_exchange();
    let mut keep = None;
    let got = run(&with_exchange(write(&ex)), &mut keep).unwrap();
    assert_eq!(got.exchange, ex);
    assert_eq!(got.diags.len(), 0);
    // Success removes the job directory.
    let scratch = keep.as_ref().unwrap().path().join("scratch");
    assert_eq!(std::fs::read_dir(scratch).unwrap().count(), 0);
}

#[test]
fn fake_crash_is_wrk0102() {
    let mut keep = None;
    let e = run(
        &rtl_with(Some(("sc-fake/mode", b"crash".to_vec()))),
        &mut keep,
    )
    .unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "WRK0102");
    let all = format!("{} {}", e[0].message, e[0].payload);
    assert!(
        !all.contains(keep.as_ref().unwrap().path().to_str().unwrap()),
        "{all}"
    );
}

#[test]
fn fake_exit3_is_rtl0110() {
    let mut keep = None;
    let e = run(
        &rtl_with(Some(("sc-fake/mode", b"exit3".to_vec()))),
        &mut keep,
    )
    .unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "RTL0110");
    assert_eq!(e[0].payload["exit"], 3);
    assert!(e[0].message.contains("exit code 3"), "{}", e[0].message);
    // The failed job directory is kept and named relative to the scratch folder.
    assert_eq!(e[0].payload["job_dir"], "slang-elaborate");
    let scratch = keep
        .as_ref()
        .unwrap()
        .path()
        .join("scratch/slang-elaborate");
    assert!(scratch.is_dir());
}

#[test]
fn missing_exchange_is_wrk0104() {
    let mut keep = None;
    let e = run(&rtl_with(None), &mut keep).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "WRK0104");
    assert!(e[0].message.contains("exchange.json"), "{}", e[0].message);
}

#[test]
fn non_canonical_exchange_is_rtl0103() {
    let mut bytes = write(&good_exchange());
    bytes.insert(1, b' ');
    assert!(read(&bytes).is_err());
    let mut keep = None;
    let e = run(&with_exchange(bytes), &mut keep).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "RTL0103");
}

#[test]
fn elaborate_errors_return_err() {
    let mut ex = good_exchange();
    ex.diags.push(SlangDiag {
        severity: DiagSeverity::Warning,
        name: "unused-def".to_owned(),
        msg: "module is unused".to_owned(),
        span: None,
    });
    ex.diags.push(SlangDiag {
        severity: DiagSeverity::Error,
        name: "UnknownModule".to_owned(),
        msg: "unknown module 'q'".to_owned(),
        span: None,
    });
    let mut keep = None;
    let e = run(&with_exchange(write(&ex)), &mut keep).unwrap_err();
    let codes: Vec<_> = e.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["RTL0402", "RTL0401"]);
    assert_eq!(e[1].message, "unknown module 'q'");
    assert_eq!(e[1].payload["slang"], "UnknownModule");
}

#[test]
fn elaborate_warning_is_ok_with_the_diagnostic() {
    let mut ex = good_exchange();
    ex.diags.push(SlangDiag {
        severity: DiagSeverity::Warning,
        name: "unused-def".to_owned(),
        msg: "module is unused".to_owned(),
        span: None,
    });
    let mut keep = None;
    let got = run(&with_exchange(write(&ex)), &mut keep).unwrap();
    let codes: Vec<_> = got.diags.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["RTL0402"]);
}

/// The notes of the worker about the options of the request have a code each; any other note
/// stays a slang note (`RTL0403`). Swapping two arms of the mapping fails here.
#[test]
fn the_notes_of_the_options_have_their_own_codes() {
    for (name, code) in [
        ("CompatModeApplied", "RTL0411"),
        ("UseBeforeDeclareAllowed", "RTL0412"),
        ("TranslateOffApplied", "RTL0414"),
        ("SynthesisDefineApplied", "RTL0415"),
        ("NoteDeclarationHere", "RTL0403"),
    ] {
        let mut ex = good_exchange();
        ex.diags.push(SlangDiag {
            severity: DiagSeverity::Note,
            name: name.to_owned(),
            msg: "m".to_owned(),
            span: None,
        });
        let mut keep = None;
        let got = run(&with_exchange(write(&ex)), &mut keep).unwrap();
        assert_eq!(got.diags.len(), 1, "{name}");
        assert_eq!(got.diags[0].code().as_str(), code, "{name}");
        assert_eq!(got.diags[0].payload["slang"], name);
    }
}

/// The warning of the worker about an unknown condition has its own code; any other warning
/// stays a slang warning (`RTL0402`).
#[test]
fn the_unknown_condition_warning_has_its_own_code() {
    for (name, code) in [
        ("UnknownCondition", "RTL0422"),
        ("UnknownToTwoState", "RTL0423"),
        ("UnknownCaseSelector", "RTL0424"),
        ("IntBoolConv", "RTL0402"),
    ] {
        let mut ex = good_exchange();
        ex.diags.push(SlangDiag {
            severity: DiagSeverity::Warning,
            name: name.to_owned(),
            msg: "m".to_owned(),
            span: None,
        });
        let mut keep = None;
        let got = run(&with_exchange(write(&ex)), &mut keep).unwrap();
        assert_eq!(got.diags.len(), 1, "{name}");
        assert_eq!(got.diags[0].code().as_str(), code, "{name}");
        assert_eq!(got.diags[0].payload["slang"], name);
    }
}

#[test]
fn fake_wrong_argument_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["--request", "bundle.json", "--out", "other.json"],
        vec!["--request", "bundle.json"],
        vec![],
        vec!["--request", "bundle.json", "--out", "exchange.json", "x"],
        // The runner always asks for the report of the sandbox.
        vec!["--request", "bundle.json", "--out", "exchange.json"],
        vec![
            "--request",
            "bundle.json",
            "--out",
            "exchange.json",
            "--sandbox-report",
            "sandbox.txt",
            "--sandbox",
            "landlock",
        ],
    ] {
        let out = std::process::Command::new(BIN)
            .args(&args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

/// Every name of a diagnostic that the worker writes has one code. Swapping two arms of the
/// mapping fails here.
#[test]
fn each_worker_diagnostic_has_its_own_code() {
    for (name, code) in [
        ("UndeclaredIdentifier", "RTL0401"),
        ("ErrorLimitReached", "RTL0404"),
        ("ElaborationStopped", "RTL0404"),
        ("IncludeOutsideBundle", "RTL0405"),
        ("WildcardToUndefinedModule", "RTL0406"),
        ("PositionalConnectionToUndefinedModule", "RTL0406"),
        ("ParameterOnLibraryCell", "RTL0407"),
        ("UnsupportedByWorker", "RTL0408"),
        ("InvalidWithoutError", "RTL0447"),
        ("HierarchicalReference", "RTL0416"),
        ("InterfacePortNoModport", "RTL0417"),
        ("GenericInterfacePort", "RTL0418"),
        ("InterfacePortAlias", "RTL0419"),
        ("InterfaceOfInterface", "RTL0420"),
        ("InterfaceInInterface", "RTL0421"),
    ] {
        let mut ex = good_exchange();
        ex.diags.push(SlangDiag {
            severity: DiagSeverity::Error,
            name: name.to_owned(),
            msg: "m".to_owned(),
            span: None,
        });
        let mut keep = None;
        let e = run(&with_exchange(write(&ex)), &mut keep).unwrap_err();
        assert_eq!(e.len(), 1, "{name}");
        assert_eq!(e[0].code().as_str(), code, "{name}");
        assert_eq!(e[0].payload["slang"], name);
    }
}

#[test]
fn a_worker_without_the_sandbox_is_rtl0437() {
    let mut keep = None;
    let e = run(
        &rtl_with(Some(("sc-fake/mode", b"exit4".to_vec()))),
        &mut keep,
    )
    .unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "RTL0437");
    assert_eq!(e[0].payload["exit"], 4);
    assert!(
        e[0].message
            .starts_with("slang worker cannot deny itself file access (exit code 4): "),
        "{}",
        e[0].message
    );
}

/// The good exchange with the report of the sandbox `report`.
fn with_report(report: &str) -> Rtl {
    Rtl::new(RtlInput {
        sources: vec![("a.sv".to_owned(), "module m; endmodule\n".to_owned())],
        headers: [
            (
                "sc-fake/exchange.json".to_owned(),
                String::from_utf8(write(&good_exchange())).unwrap(),
            ),
            ("sc-fake/sandbox".to_owned(), report.to_owned()),
        ]
        .into(),
        include_dirs: Vec::new(),
        defines: Vec::new(),
        unit: CompilationUnit::Single,
    })
    .unwrap()
}

#[test]
fn a_worker_under_seccomp_gives_the_note_rtl0436() {
    let mut keep = None;
    let got = run(&with_report("seccomp\n"), &mut keep).unwrap();
    assert_eq!(got.exchange, good_exchange());
    assert_eq!(got.diags.len(), 1);
    assert_eq!(got.diags[0].code().as_str(), "RTL0436");
    assert_eq!(
        got.diags[0].message,
        "the slang worker denied itself file access with seccomp, because Landlock is unavailable"
    );
    // Under Landlock the run is silent.
    let got = run(&with_report("landlock\n"), &mut keep).unwrap();
    assert_eq!(got.diags, Vec::<Diagnostic>::new());
}

#[test]
fn a_job_can_ask_for_seccomp() {
    let mut keep = None;
    let got = run_in(
        &with_exchange(write(&good_exchange())),
        &mut keep,
        Sandbox::Seccomp,
    )
    .unwrap();
    assert_eq!(got.diags.len(), 1);
    assert_eq!(got.diags[0].code().as_str(), "RTL0436");
    assert_eq!(
        got.diags[0].message,
        "the slang worker denied itself file access with seccomp, because the job asked for seccomp"
    );
    // A worker that answers with Landlock to a job that asked for seccomp ignored the request.
    let e = run_in(&with_report("landlock\n"), &mut keep, Sandbox::Seccomp).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "RTL0437");
}

#[test]
fn an_unknown_sandbox_report_is_rtl0437() {
    let mut keep = None;
    let e = run(&with_report("chroot\n"), &mut keep).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "RTL0437");
    assert_eq!(
        e[0].message,
        "the slang worker reported no known file sandbox: it wrote `chroot`"
    );
}

fn bundle_json(rtl: &Rtl) -> serde_json::Value {
    let bytes =
        craft_frontend::slang::request(rtl, &["top".to_owned()], &[], &SlangOptions::default());
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn bundle_carries_every_fixed_setting() {
    let v = bundle_json(&rtl_with(None));
    assert_eq!(
        v["settings"],
        serde_json::json!({
            "language_version": "1800-2023",
            "ignore_unknown_modules": true,
            "translate_off_formats": [
                "pragma,synthesis_off,synthesis_on",
                "pragma,translate_off,translate_on",
                "synopsys,synthesis_off,synthesis_on",
                "synopsys,translate_off,translate_on",
                "synthesis,translate_off,translate_on",
                "xilinx,translate_off,translate_on"
            ],
            "synthesis_macro": "SYNTHESIS=1",
            "default_timescale": "1ns/1ns",
            "analysis": false
        })
    );
    // The limits sit next to them, unchanged.
    assert_eq!(v["limits"]["error_limit"], 64);
}

#[test]
fn ast_json_request_carries_the_bundle_unchanged() {
    use craft_worker::{Budgets, Exchange};
    let bundle = b"{ \"odd\" : 1 }\n".to_vec();
    let input = craft_frontend::slang::SlangInput {
        bundle: bundle.clone(),
    };
    let req = craft_frontend::slang::SlangAstJson::default()
        .request(&input, Budgets { conflicts: 0 })
        .unwrap();
    assert_eq!(
        req.args,
        [
            "--request",
            "bundle.json",
            "--ast-json",
            "ast.json",
            "--sandbox-report",
            "sandbox.txt"
        ]
    );
    assert_eq!(req.files, vec![("bundle.json".to_owned(), bundle)]);
    assert_eq!(req.outputs, ["ast.json", "sandbox.txt"]);
}

#[test]
fn ast_json_errors_are_a_failure_with_the_diagnostics() {
    use craft_worker::{Exchange, Outcome, Response};
    let ex = craft_frontend::slang::SlangAstJson::default();
    let input = craft_frontend::slang::SlangInput { bundle: Vec::new() };
    let resp = Response {
        exit: 3,
        stderr: b"error: ExpectedToken: expected ';' at m.sv:2:3\n1 error\n".to_vec(),
        ..Response::default()
    };
    let d = ex.response(&input, resp).unwrap_err();
    assert_eq!(d.code(), &craft_frontend::codes::SLANG_FAILED);
    assert!(d.message.contains("exit code 3"), "{}", d.message);
    assert!(d.message.contains("ExpectedToken"), "{}", d.message);
    assert!(d.message.contains("1 error"), "{}", d.message);
    // A clean run answers with the file, silent under Landlock.
    let mut ok = Response::default();
    ok.files.insert("ast.json".to_owned(), b"{}".to_vec());
    ok.files
        .insert("sandbox.txt".to_owned(), b"landlock\n".to_vec());
    match ex.response(&input, ok.clone()).unwrap() {
        Outcome::Done(done) => {
            assert_eq!(done.json, b"{}");
            assert!(done.diags.is_empty(), "{:?}", done.diags);
        }
        Outcome::Exhausted(_) => panic!("exhausted"),
    }
    // Under seccomp the answer carries the note.
    ok.files
        .insert("sandbox.txt".to_owned(), b"seccomp\n".to_vec());
    match ex.response(&input, ok).unwrap() {
        Outcome::Done(done) => {
            let codes: Vec<&str> = done.diags.iter().map(|d| d.code().as_str()).collect();
            assert_eq!(codes, ["RTL0436"]);
        }
        Outcome::Exhausted(_) => panic!("exhausted"),
    }
}
