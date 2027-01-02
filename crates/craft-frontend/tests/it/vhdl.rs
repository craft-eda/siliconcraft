//! VHDL frontend tests: GHDL kinds coverage, recorded VHDL fixtures and `sc-fake-ghdl` driver.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::coverage::Support;
use craft_api::diag::{Diagnostic, Severity};
use craft_db::Design;
use craft_frontend::exchange::model::{DiagSeverity, Exchange, SlangDiag};
use craft_frontend::exchange::{read, write};
use craft_frontend::ghdl::{elaborate_bundle_in, request};
use craft_frontend::lower::{LowerOptions, lower};
use craft_frontend::rtl::Rtl;
use craft_frontend::sandbox::Sandbox;
use craft_frontend::slang::Elaborated;
use craft_frontend::vhdl::VhdlOptions;
use craft_frontend::vhdl_constructs::lookup_vhdl;
use craft_kernel::Job;
use craft_word::{VerifyOptions, print, verify};
use craft_worker::{Limits, WorkerEnv, Workers};

const BIN: &str = env!("CARGO_BIN_EXE_sc-fake-ghdl");

const VHDL_CASES: [&str; 10] = [
    "alu_numeric_std",
    "case_match",
    "counter",
    "error_wait_real",
    "for_generate",
    "fsm_enum",
    "hierarchy",
    "ignored_assert_after",
    "records_arrays",
    "subprograms",
];

const POSITIVE_CASES: [&str; 9] = [
    "alu_numeric_std",
    "case_match",
    "counter",
    "for_generate",
    "fsm_enum",
    "hierarchy",
    "ignored_assert_after",
    "records_arrays",
    "subprograms",
];

fn crate_dir() -> PathBuf {
    PathBuf::from(crate::manifest_dir())
}

fn worker_dir() -> PathBuf {
    crate_dir().join("../../workers/ghdl")
}

fn stems(dir: &Path, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| {
            let p = e.ok()?.path();
            if p.extension()? == ext {
                Some(p.file_stem()?.to_str()?.to_owned())
            } else {
                None
            }
        })
        .collect();
    v.sort();
    v
}

fn kinds_rows() -> Vec<[String; 5]> {
    let text = fs::read_to_string(worker_dir().join("kinds.tsv")).expect("kinds.tsv");
    let mut lines = text.lines();
    assert_eq!(
        lines.next(),
        Some("enum\tkind\tcontext\tname\tschema"),
        "header"
    );
    lines
        .map(|l| {
            let f: Vec<String> = l.split('\t').map(str::to_owned).collect();
            let n = f.len();
            f.try_into()
                .unwrap_or_else(|_| panic!("kinds.tsv row has {n} fields: {l}"))
        })
        .collect()
}

#[test]
fn vhdl_kinds_cover_the_list() {
    let list = fs::read_to_string(worker_dir().join("kinds-list.txt")).expect("kinds-list.txt");
    let listed: Vec<String> = list.lines().map(str::to_owned).collect();
    let mut sorted = listed.clone();
    sorted.sort();
    assert_eq!(listed, sorted, "kinds-list.txt is sorted bytewise");
    let rows: Vec<String> = kinds_rows()
        .iter()
        .map(|r| format!("{}\t{}", r[0], r[1]))
        .collect();
    let set: BTreeSet<&String> = rows.iter().collect();
    assert_eq!(set.len(), rows.len(), "each kind appears once");
    let mut rows_sorted = rows.clone();
    rows_sorted.sort();
    assert_eq!(rows_sorted, listed);
}

#[test]
fn vhdl_kinds_name_known_constructs() {
    let mut problems = Vec::new();
    for [en, kind, context, name, schema] in kinds_rows() {
        let Some(row) = lookup_vhdl(&context, &name) else {
            problems.push(format!("{en} {kind}: no construct `{name}` in `{context}`"));
            continue;
        };
        match schema.as_str() {
            "yes" => {
                if row.support != Support::Supported {
                    problems.push(format!(
                        "{en} {kind}: `{name}` is not Supported, so schema must be `no`"
                    ));
                }
            }
            "no" => {
                if row.support == Support::Supported {
                    problems.push(format!(
                        "{en} {kind}: `{name}` is Supported, so the schema must carry it"
                    ));
                }
            }
            other => problems.push(format!("{en} {kind}: schema is `{other}`")),
        }
    }
    assert!(
        problems.is_empty(),
        "kinds.tsv mismatches:\n{}",
        problems.join("\n")
    );
}

#[test]
fn every_vhdl_case_has_a_fixture() {
    let vhd = stems(&crate_dir().join("tests/vhdl"), "vhd");
    let fixtures = stems(&crate_dir().join("tests/vhdl_exchange"), "json");
    assert_eq!(vhd, fixtures);
    let want: Vec<String> = VHDL_CASES.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(vhd, want);
}

#[test]
fn vhdl_fixtures_lower_verify_and_match_goldens() {
    let version = fs::read_to_string(worker_dir().join("VERSION")).expect("VERSION");
    let version = version.trim();
    let bless = std::env::var_os("SC_BLESS").is_some();

    for case in POSITIVE_CASES {
        let ex_path = crate_dir().join(format!("tests/vhdl_exchange/{case}.json"));
        let bytes = fs::read(&ex_path).unwrap_or_else(|e| panic!("{}: {e}", ex_path.display()));
        let ex = read(&bytes)
            .unwrap_or_else(|d| panic!("{case}: read {}: {}", d.code().as_str(), d.message));
        assert_eq!(ex.slang, version, "{case}");
        assert!(!ex.modules.is_empty(), "{case} has no module");
        assert!(!ex.top.is_empty(), "{case} has no top");

        let lowered = lower(&ex, &LowerOptions::defaults(), None).unwrap_or_else(|ds| {
            let msg: Vec<String> = ds
                .iter()
                .map(|d| format!("{}: {}", d.code().as_str(), d.message))
                .collect();
            panic!("{case} failed lowering:\n{}", msg.join("\n"));
        });
        let rep = verify(
            &lowered.ir,
            &Design::new().dp_regions,
            &VerifyOptions::structural(0),
        );
        assert!(rep.is_ok(), "{case} failed Word IR verify: {:?}", rep.diags);

        let text = print(&lowered.ir, &Design::new());
        let golden_path = crate_dir().join(format!("tests/vhdl_word/{case}.word"));
        if bless {
            fs::create_dir_all(golden_path.parent().unwrap()).unwrap();
            fs::write(&golden_path, &text).unwrap();
        } else {
            let want = fs::read_to_string(&golden_path)
                .unwrap_or_else(|e| panic!("missing golden {}: {e}", golden_path.display()));
            assert_eq!(text, want, "golden mismatch for {case}");
        }

        if case == "ignored_assert_after" {
            let notes: Vec<&str> = lowered
                .diags
                .iter()
                .filter(|d| d.code().as_str() == "RTL0301")
                .map(|d| d.message.as_str())
                .collect();
            for expected in [
                "assertion statement",
                "report statement",
                "concurrent assertion",
                "after delay",
            ] {
                assert!(
                    notes.iter().any(|m| m.contains(expected)),
                    "expected RTL0301 note for `{expected}`, got {notes:?}"
                );
            }
        }
    }
}

#[test]
fn vhdl_error_wait_real_fails_with_rtl0302() {
    let bytes = fs::read(crate_dir().join("tests/vhdl_exchange/error_wait_real.json")).unwrap();
    let ex = read(&bytes).unwrap();
    let errs = lower(&ex, &LowerOptions::defaults(), None).unwrap_err();
    assert!(
        errs.iter()
            .any(|d| d.code().as_str() == "RTL0302" && d.message.contains("wait statement")),
        "expected RTL0302 for wait statement, got: {errs:?}"
    );
}

fn fake_workers(dir: &Path) -> Workers {
    let digest = blake3::hash(&fs::read(BIN).unwrap()).to_hex().to_string();
    let manifest = dir.join("workers.json");
    let text = serde_json::json!({
        "format": 1,
        "workers": {"ghdl": {"path": BIN, "version": "fake", "blake3": digest}}
    })
    .to_string();
    fs::write(&manifest, text).unwrap();
    Workers::from_manifest(&manifest).unwrap()
}

fn vhdl_rtl_with_control(extra: Option<(&str, Vec<u8>)>) -> Rtl {
    let mut sources = vec![(
        "work".to_owned(),
        "counter.vhd".to_owned(),
        "entity counter is end;".to_owned(),
    )];
    if let Some((path, bytes)) = extra {
        sources.push((
            "work".to_owned(),
            path.to_owned(),
            String::from_utf8(bytes).unwrap(),
        ));
    }
    Rtl::new_vhdl(sources).unwrap()
}

fn run_fake(
    rtl: &Rtl,
    keep: &mut Option<tempfile::TempDir>,
) -> Result<Elaborated, Vec<Diagnostic>> {
    run_fake_in(rtl, keep, Sandbox::Auto)
}

fn run_fake_in(
    rtl: &Rtl,
    keep: &mut Option<tempfile::TempDir>,
    sandbox: Sandbox,
) -> Result<Elaborated, Vec<Diagnostic>> {
    let dir = tempfile::tempdir().unwrap();
    let w = fake_workers(dir.path());
    let scratch = dir.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let job = Job::default();
    let env = WorkerEnv {
        workers: &w,
        job: &job,
        scratch: &scratch,
        limits: Limits {
            hang_guard: Duration::from_secs(20),
        },
    };
    let bundle = request(rtl, &["counter".to_owned()], &[], &VhdlOptions::default());
    let r = elaborate_bundle_in(&env, bundle, sandbox);
    *keep = Some(dir);
    r
}

#[test]
fn fake_ghdl_round_trips_counter_exchange() {
    let bytes = fs::read(crate_dir().join("tests/vhdl_exchange/counter.json")).unwrap();
    let want = read(&bytes).unwrap();
    let mut keep = None;
    let got = run_fake(
        &vhdl_rtl_with_control(Some(("sc-fake/exchange.vhd", bytes))),
        &mut keep,
    )
    .unwrap();
    assert_eq!(got.exchange, want);
    assert_eq!(got.diags, Vec::<Diagnostic>::new());
}

#[test]
fn fake_ghdl_under_seccomp_gives_the_note_rtl0436() {
    let bytes = fs::read(crate_dir().join("tests/vhdl_exchange/counter.json")).unwrap();
    let rtl = |report: Option<&str>| {
        let mut sources = vec![
            (
                "work".to_owned(),
                "counter.vhd".to_owned(),
                "entity counter is end;".to_owned(),
            ),
            (
                "work".to_owned(),
                "sc-fake/exchange.vhd".to_owned(),
                String::from_utf8(bytes.clone()).unwrap(),
            ),
        ];
        if let Some(r) = report {
            sources.push((
                "work".to_owned(),
                "sc-fake/sandbox.vhd".to_owned(),
                r.to_owned(),
            ));
        }
        Rtl::new_vhdl(sources).unwrap()
    };
    let mut keep = None;
    let got = run_fake(&rtl(Some("seccomp\n")), &mut keep).unwrap();
    assert_eq!(got.diags.len(), 1);
    assert_eq!(got.diags[0].code().as_str(), "RTL0436");
    assert_eq!(
        got.diags[0].message,
        "the GHDL worker denied itself file access with seccomp, because Landlock is unavailable"
    );
    let got = run_fake_in(&rtl(None), &mut keep, Sandbox::Seccomp).unwrap();
    assert_eq!(got.diags.len(), 1);
    assert_eq!(
        got.diags[0].message,
        "the GHDL worker denied itself file access with seccomp, because the job asked for seccomp"
    );
    let e = run_fake(&rtl(Some("none\n")), &mut keep).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "RTL0437");
    assert_eq!(
        e[0].message,
        "the GHDL worker reported no known file sandbox: it wrote `none`"
    );
}

#[test]
fn fake_ghdl_exit_codes_and_crash_map_to_expected_diagnostics() {
    let mut keep = None;
    let e3 = run_fake(
        &vhdl_rtl_with_control(Some(("sc-fake/mode.vhd", b"exit3".to_vec()))),
        &mut keep,
    )
    .unwrap_err();
    assert_eq!(e3.len(), 1);
    assert_eq!(e3[0].code().as_str(), "RTL0136");
    assert_eq!(e3[0].payload["exit"], 3);

    let e4 = run_fake(
        &vhdl_rtl_with_control(Some(("sc-fake/mode.vhd", b"exit4".to_vec()))),
        &mut keep,
    )
    .unwrap_err();
    assert_eq!(e4.len(), 1);
    assert_eq!(e4[0].code().as_str(), "RTL0437");
    assert!(
        e4[0]
            .message
            .starts_with("GHDL worker cannot deny itself file access (exit 4)"),
        "{}",
        e4[0].message
    );

    let ec = run_fake(
        &vhdl_rtl_with_control(Some(("sc-fake/mode.vhd", b"crash".to_vec()))),
        &mut keep,
    )
    .unwrap_err();
    assert_eq!(ec.len(), 1);
    assert_eq!(ec[0].code().as_str(), "WRK0102");
}

#[test]
fn fake_ghdl_maps_every_worker_diagnostic_code() {
    let base: Exchange =
        read(&fs::read(crate_dir().join("tests/vhdl_exchange/counter.json")).unwrap()).unwrap();

    // Non-error diagnostics succeed and preserve severity + code.
    let mut ex_ok = base.clone();
    ex_ok.diags = vec![
        SlangDiag {
            severity: DiagSeverity::Warning,
            name: "GhdlWarning".to_owned(),
            msg: "unused signal `s`".to_owned(),
            span: None,
        },
        SlangDiag {
            severity: DiagSeverity::Note,
            name: "GhdlNote".to_owned(),
            msg: "elaborated package".to_owned(),
            span: None,
        },
        SlangDiag {
            severity: DiagSeverity::Note,
            name: "EnumBinaryEncoding".to_owned(),
            msg: "enum `state_t` encoded as 2-bit binary".to_owned(),
            span: None,
        },
    ];
    let mut keep = None;
    let got = run_fake(
        &vhdl_rtl_with_control(Some(("sc-fake/exchange.vhd", write(&ex_ok)))),
        &mut keep,
    )
    .unwrap();
    let codes: Vec<(&str, Severity)> = got
        .diags
        .iter()
        .map(|d| (d.code().as_str(), d.severity()))
        .collect();
    assert_eq!(
        codes,
        vec![
            ("RTL0426", Severity::Warning),
            ("RTL0427", Severity::Note),
            ("RTL0430", Severity::Note),
        ]
    );

    // Error diagnostics fail with their specific codes.
    for (name, want_code) in [
        ("GhdlError", "RTL0425"),
        ("NoTopEntity", "RTL0428"),
        ("HierarchyTooDeep", "RTL0429"),
    ] {
        let mut ex_err = base.clone();
        ex_err.diags = vec![SlangDiag {
            severity: DiagSeverity::Error,
            name: name.to_owned(),
            msg: format!("detail for {name}"),
            span: None,
        }];
        let errs = run_fake(
            &vhdl_rtl_with_control(Some(("sc-fake/exchange.vhd", write(&ex_err)))),
            &mut keep,
        )
        .unwrap_err();
        assert_eq!(errs.len(), 1, "{name}");
        assert_eq!(errs[0].code().as_str(), want_code, "{name}");
        assert!(errs[0].message.contains(name), "{}", errs[0].message);
    }
}

fn load_exchange(rel: &str) -> Exchange {
    let p = crate_dir().join(rel);
    let bytes = fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    read(&bytes).unwrap_or_else(|d| panic!("{rel}: {}: {}", d.code().as_str(), d.message))
}

#[test]
fn mixed_sv_top_instantiating_vhdl_submodules_lowers_and_verifies() {
    use craft_frontend::mixed::{Fragment, Lang, join};

    let sv_top = load_exchange("tests/exchange/library_cell.json");
    let vhdl_nand = load_exchange("tests/mixed/nand2_x1.json");
    let vhdl_buf = load_exchange("tests/mixed/buf_x1.json");

    let joined = join(
        &[
            Fragment {
                lang: Lang::Sv,
                exchange: sv_top,
            },
            Fragment {
                lang: Lang::Vhdl,
                exchange: vhdl_nand,
            },
            Fragment {
                lang: Lang::Vhdl,
                exchange: vhdl_buf,
            },
        ],
        &["library_cell".to_owned()],
    )
    .unwrap();

    // Joined exchange round-trips canonically through `exchange::write` + `exchange::read`.
    let round = read(&write(&joined)).unwrap();
    assert_eq!(round.modules.len(), 3);
    assert_eq!(round.top, vec![2]);
    assert_eq!(round.modules[2].def, "library_cell");
    assert!(round.modules[2].insts.iter().all(|i| i.module.is_some()));
    assert!(
        round.modules[2]
            .insts
            .iter()
            .all(|i| i.library_cell.is_none())
    );

    let lowered = lower(&round, &LowerOptions::defaults(), None).unwrap();
    let rep = verify(
        &lowered.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    assert!(rep.is_ok(), "Word IR verify failed: {:?}", rep.diags);

    let printed = print(&lowered.ir, &Design::new());
    assert!(printed.contains("module \"nand2_x1\""), "{printed}");
    assert!(printed.contains("module \"buf_x1\""), "{printed}");
    assert!(printed.contains("module \"library_cell\""), "{printed}");
    assert!(
        printed.contains("inst \"nand2_x1\" \"u_nand\""),
        "{printed}"
    );
    assert!(printed.contains("inst \"buf_x1\" \"u_buf\""), "{printed}");
}

#[test]
fn mixed_vhdl_top_instantiating_sv_submodule_lowers_and_verifies() {
    use craft_frontend::mixed::{Fragment, Lang, join};

    let vhdl_top = load_exchange("tests/mixed/vhdl_top_sv_sub.json");
    let sv_sub = load_exchange("tests/exchange/ff_async_reset.json");

    let joined = join(
        &[
            Fragment {
                lang: Lang::Vhdl,
                exchange: vhdl_top,
            },
            Fragment {
                lang: Lang::Sv,
                exchange: sv_sub,
            },
        ],
        &["vhdl_top_sv_sub".to_owned()],
    )
    .unwrap();

    let round = read(&write(&joined)).unwrap();
    assert_eq!(round.modules.len(), 2);
    assert_eq!(round.modules[0].def, "ff_async_reset");
    assert_eq!(round.modules[1].def, "vhdl_top_sv_sub");
    assert_eq!(round.top, vec![1]);
    assert_eq!(round.modules[1].insts[0].module, Some(0));
    assert_eq!(round.modules[1].insts[0].library_cell, None);

    let lowered = lower(&round, &LowerOptions::defaults(), None).unwrap();
    let rep = verify(
        &lowered.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    assert!(rep.is_ok(), "Word IR verify failed: {:?}", rep.diags);

    let printed = print(&lowered.ir, &Design::new());
    assert!(printed.contains("module \"ff_async_reset\""), "{printed}");
    assert!(printed.contains("module \"vhdl_top_sv_sub\""), "{printed}");
    assert!(
        printed.contains("inst \"ff_async_reset\" \"u_ff\""),
        "{printed}"
    );
}

#[test]
fn mixed_partial_resolution_keeps_unmatched_library_cells() {
    use craft_frontend::mixed::{Fragment, Lang, join};

    let sv_top = load_exchange("tests/exchange/library_cell.json");
    let vhdl_nand = load_exchange("tests/mixed/nand2_x1.json");

    let joined = join(
        &[
            Fragment {
                lang: Lang::Sv,
                exchange: sv_top,
            },
            Fragment {
                lang: Lang::Vhdl,
                exchange: vhdl_nand,
            },
        ],
        &["library_cell".to_owned()],
    )
    .unwrap();

    let round = read(&write(&joined)).unwrap();
    assert_eq!(round.modules.len(), 2);
    assert_eq!(round.modules[0].def, "nand2_x1");
    assert_eq!(round.modules[1].def, "library_cell");
    assert_eq!(round.modules[1].insts[0].module, Some(0));
    assert_eq!(round.modules[1].insts[0].library_cell, None);
    assert_eq!(round.modules[1].insts[1].module, None);
    assert_eq!(
        round.modules[1].insts[1].library_cell.as_deref(),
        Some("BUF_X1")
    );
}

#[test]
fn mixed_join_rejects_duplicate_unknown_port_and_bad_shape() {
    use craft_frontend::mixed::{Fragment, Lang, join};

    // RTL0431: same module defined in both SV and VHDL.
    let vhdl_a = load_exchange("tests/mixed/nand2_x1.json");
    let sv_dup = load_exchange("tests/mixed/nand2_x1.json");
    let errs = join(
        &[
            Fragment {
                lang: Lang::Sv,
                exchange: sv_dup,
            },
            Fragment {
                lang: Lang::Vhdl,
                exchange: vhdl_a,
            },
        ],
        &["nand2_x1".to_owned()],
    )
    .unwrap_err();
    assert_eq!(errs[0].code().as_str(), "RTL0431");
    assert!(errs[0].message.contains("nand2_x1"), "{}", errs[0].message);

    // RTL0432: unknown port on cross-language instance.
    let mut sv_bad_pin = load_exchange("tests/exchange/library_cell.json");
    sv_bad_pin.modules[0].insts[0].conn_names[0] = "BOGUS_PIN".to_owned();
    let errs = join(
        &[
            Fragment {
                lang: Lang::Sv,
                exchange: sv_bad_pin,
            },
            Fragment {
                lang: Lang::Vhdl,
                exchange: load_exchange("tests/mixed/nand2_x1.json"),
            },
        ],
        &["library_cell".to_owned()],
    )
    .unwrap_err();
    assert_eq!(errs[0].code().as_str(), "RTL0432");
    assert!(errs[0].message.contains("BOGUS_PIN"), "{}", errs[0].message);

    // RTL0433: port width mismatch across language boundary (connect 1-bit `clk` expr to 8-bit `d`).
    let mut vhdl_bad_width = load_exchange("tests/mixed/vhdl_top_sv_sub.json");
    let clk_expr = vhdl_bad_width.modules[0].insts[0].conns[0];
    vhdl_bad_width.modules[0].insts[0].conns[3] = clk_expr;
    let errs = join(
        &[
            Fragment {
                lang: Lang::Vhdl,
                exchange: vhdl_bad_width,
            },
            Fragment {
                lang: Lang::Sv,
                exchange: load_exchange("tests/exchange/ff_async_reset.json"),
            },
        ],
        &["vhdl_top_sv_sub".to_owned()],
    )
    .unwrap_err();
    assert_eq!(errs[0].code().as_str(), "RTL0433");
    assert!(
        errs[0].message.contains("1-bit") && errs[0].message.contains("8-bit"),
        "{}",
        errs[0].message
    );
}

#[test]
fn mixed_join_rejects_cycle_and_missing_top() {
    use craft_frontend::exchange::model::Inst;
    use craft_frontend::mixed::{Fragment, Lang, join};

    // RTL0434: cross-language cycle (SV `library_cell` -> VHDL `nand2_x1` -> SV `library_cell`).
    let sv_cyc = load_exchange("tests/exchange/library_cell.json");
    let mut vhdl_cyc = load_exchange("tests/mixed/nand2_x1.json");
    let span = vhdl_cyc.modules[0].span;
    vhdl_cyc.modules[0].insts.push(Inst {
        name: "u_back".to_owned(),
        module: None,
        library_cell: Some("library_cell".to_owned()),
        conn_names: vec![],
        conns: vec![],
        span,
    });
    let errs = join(
        &[
            Fragment {
                lang: Lang::Sv,
                exchange: sv_cyc,
            },
            Fragment {
                lang: Lang::Vhdl,
                exchange: vhdl_cyc,
            },
        ],
        &["library_cell".to_owned()],
    )
    .unwrap_err();
    assert_eq!(errs[0].code().as_str(), "RTL0434");
    assert!(errs[0].message.contains("cycle"), "{}", errs[0].message);

    // RTL0435: requested top not found in any fragment.
    let errs = join(
        &[Fragment {
            lang: Lang::Vhdl,
            exchange: load_exchange("tests/mixed/nand2_x1.json"),
        }],
        &["missing_top".to_owned()],
    )
    .unwrap_err();
    assert_eq!(errs[0].code().as_str(), "RTL0435");
    assert!(
        errs[0].message.contains("missing_top"),
        "{}",
        errs[0].message
    );
}
