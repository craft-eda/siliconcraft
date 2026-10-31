//! Tests of the slang process driver, with the `sc-fake-slang` worker.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_frontend::exchange::build::ExBuilder;
use sc_frontend::exchange::bundle::{CompilationUnit, SlangOptions};
use sc_frontend::exchange::model::{DiagSeverity, Exchange, SlangDiag};
use sc_frontend::exchange::{read, write};
use sc_frontend::rtl::{Rtl, RtlInput};
use sc_frontend::slang::{Elaborated, elaborate};
use sc_kernel::Job;
use sc_worker::{Limits, WorkerEnv, Workers};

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
    let r = elaborate(
        &env,
        rtl,
        &["top".to_owned()],
        &[],
        &SlangOptions::default(),
    );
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
        ("DefaultTimeScaleApplied", "RTL0413"),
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
fn a_worker_without_the_sandbox_is_rtl0409() {
    let mut keep = None;
    let e = run(
        &rtl_with(Some(("sc-fake/mode", b"exit4".to_vec()))),
        &mut keep,
    )
    .unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "RTL0409");
    assert_eq!(e[0].payload["exit"], 4);
    assert!(e[0].message.contains("exit code 4"), "{}", e[0].message);
}

fn bundle_json(rtl: &Rtl) -> serde_json::Value {
    let bytes =
        sc_frontend::slang::request(rtl, &["top".to_owned()], &[], &SlangOptions::default());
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
            "analysis": false
        })
    );
    // The limits sit next to them, unchanged.
    assert_eq!(v["limits"]["error_limit"], 64);
}

#[test]
fn ast_json_request_carries_the_bundle_unchanged() {
    use sc_worker::{Budgets, Exchange};
    let bundle = b"{ \"odd\" : 1 }\n".to_vec();
    let input = sc_frontend::slang::SlangInput {
        bundle: bundle.clone(),
    };
    let req = sc_frontend::slang::SlangAstJson
        .request(&input, Budgets { conflicts: 0 })
        .unwrap();
    assert_eq!(
        req.args,
        ["--request", "bundle.json", "--ast-json", "ast.json"]
    );
    assert_eq!(req.files, vec![("bundle.json".to_owned(), bundle)]);
    assert_eq!(req.outputs, ["ast.json"]);
}

/// The settings that `workers/slang/src/main.cpp` held in its own code at worker-23, before they
/// moved into the bundle. The exchange fixtures of worker-23 and worker-25 differ only in the
/// stamp, and `cargo xtask frontend check` runs the worker on every case against them; this test
/// keeps the bundle at the values the code had, so a change of one is a change of the output.
#[test]
fn synthesis_output_unchanged_by_bundle_move() {
    use sc_frontend::exchange::bundle::{SLANG_SETTINGS, TRANSLATE_OFF_FORMATS};
    assert_eq!(SLANG_SETTINGS.language_version, "1800-2023");
    assert_eq!(
        (
            SLANG_SETTINGS.ignore_unknown_modules,
            SLANG_SETTINGS.analysis
        ),
        (true, false)
    );
    assert_eq!(SLANG_SETTINGS.synthesis_macro, "SYNTHESIS=1");
    // The six rows of `kTranslateOff`, in the order of the table.
    let old = [
        ("pragma", "synthesis_off", "synthesis_on"),
        ("pragma", "translate_off", "translate_on"),
        ("synopsys", "synthesis_off", "synthesis_on"),
        ("synopsys", "translate_off", "translate_on"),
        ("synthesis", "translate_off", "translate_on"),
        ("xilinx", "translate_off", "translate_on"),
    ];
    let want: Vec<String> = old.iter().map(|(a, b, c)| format!("{a},{b},{c}")).collect();
    assert_eq!(TRANSLATE_OFF_FORMATS.to_vec(), want);
    assert_eq!(SLANG_SETTINGS.translate_off_formats, &TRANSLATE_OFF_FORMATS);
}

#[test]
fn ast_json_errors_are_a_failure_with_the_diagnostics() {
    use sc_worker::{Exchange, Outcome, Response};
    let ex = sc_frontend::slang::SlangAstJson;
    let input = sc_frontend::slang::SlangInput { bundle: Vec::new() };
    let resp = Response {
        exit: 3,
        stderr: b"error: ExpectedToken: expected ';' at m.sv:2:3\n1 error\n".to_vec(),
        ..Response::default()
    };
    let d = ex.response(&input, resp).unwrap_err();
    assert_eq!(d.code(), &sc_frontend::codes::SLANG_FAILED);
    assert!(d.message.contains("exit code 3"), "{}", d.message);
    assert!(d.message.contains("ExpectedToken"), "{}", d.message);
    assert!(d.message.contains("1 error"), "{}", d.message);
    // A clean run answers with the file.
    let mut ok = Response::default();
    ok.files.insert("ast.json".to_owned(), b"{}".to_vec());
    match ex.response(&input, ok).unwrap() {
        Outcome::Done(done) => assert_eq!(done.json, b"{}"),
        Outcome::Exhausted(_) => panic!("exhausted"),
    }
}
