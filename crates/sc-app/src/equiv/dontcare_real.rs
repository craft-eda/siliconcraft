//! The don't-care rule of the equivalence check against our own synthesis, with the real tools:
//! small RTL in which an x reaches a two-state conversion (`tests/rtl/dontcare/dc_*.sv`) is
//! read by the pinned slang worker, synthesised to a sky130 netlist (`synth.elaborate` to
//! `synth.map`), written, and checked with `run_netlist` against the gold of the same RTL.
//!
//! The positives must be `Equivalent`, every output bit proved, with both certificate checkers
//! (the own split checker and certifaiger). Each case also runs under the mapping mutation of
//! its construct (`ConversionReadsZero`, `ViolationReadsZero`, `XIndexReadsZero`): the gold then
//! reads 0 where the rule has a don't care, so the case is `Different` with a confirmed trace
//! when our netlist resolves the don't care to 1 and still `Equivalent` when it resolves to 0.
//! The negatives are `*_bad.sv` variants of the same module with a wrong value at a bit that
//! is defined in gold: `Different` with a confirmed trace, in the exact rules.
//!
//! Needs the tool manifests of `nix develop .#synth` (`SC_WORKERS`, `SC_EQUIV_TOOLS`,
//! `SC_SKY130_HD`), so the tests are `#[ignore]`:
//! `nix develop .#synth -c cargo nextest run -p sc-app equiv::dontcare_real --run-ignored only --no-capture`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sc_api::knob::KnobValues;
use sc_db::{Db, LibSet, LoadedLib};
use sc_equiv::aig::read_trace;
use sc_equiv::budget::Budget;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{Checker, Engine, NetlistJob, Report, run_netlist_with_rules};
use sc_equiv::search::signature::SimScope;
use sc_equiv::verdict::{BitStatus, RunStatus};
use sc_equiv_model::rules::{Mutation, Rules};
use sc_frontend::elab_bundle::{ELAB_BUNDLE, ElabBundle};
use sc_kernel::{Ctx, Job};
use sc_libbuild::{LibInputs, SourceFile, build};
use serde_json::json;

use super::meter::JobMeter;
use super::runner::ProcessRunner;
use super::slang;
use crate::buildid::BuildId;
use crate::registry::Registry;

/// The codes of the refusals that the don't-care rule made unnecessary.
const RETIRED: [&str; 4] = ["EQV0024", "EQV0114", "EQV0151", "EQV0194"];

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn libs() -> LibSet {
    let dir = sc_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

/// One module synthesised: the recorded request of its RTL and the written netlist.
struct Synth {
    dir: tempfile::TempDir,
    bundle: Vec<u8>,
    top: String,
}

impl Synth {
    fn netlist(&self) -> PathBuf {
        self.dir.path().join("net.v")
    }
}

fn rtl_dir() -> String {
    format!("{}/tests/rtl/dontcare", crate::manifest_dir())
}

/// Reads `source`, synthesises `top` with our flow and writes the netlist.
fn synth(source: &str, top: &str) -> Synth {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    let reg = Registry::standard(&build).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    c.env.knobs = knobs;
    let manifest = std::env::var("SC_WORKERS").expect("SC_WORKERS (nix develop .#synth)");
    c.env.workers = Some(Arc::new(
        sc_worker::Workers::from_manifest(Path::new(&manifest)).unwrap(),
    ));
    c.env.scratch = Some(scratch);
    let mut t = c.db.begin();
    t.set_libs(libs()).unwrap();
    let _ = t.commit("libs");
    let run = |c: &mut Ctx, id: &str, p: serde_json::Value| {
        reg.command(id)
            .unwrap()
            .run_json(c, p)
            .unwrap_or_else(|e| panic!("{source}: {id}: {e:?}"))
    };
    run(
        &mut c,
        "rtl.read",
        json!({
            "sources": [format!("{}/{source}.sv", rtl_dir())],
            "roots": [format!("src={}", rtl_dir())],
            "compilation_unit": "single",
        }),
    );
    run(&mut c, "synth.elaborate", json!({"top": [top]}));
    for id in [
        "synth.lower",
        "synth.remove_unread",
        "synth.logic_opt",
        "synth.map",
    ] {
        run(&mut c, id, json!({}));
    }
    let netlist = dir.path().join("net.v");
    run(
        &mut c,
        "io.write_verilog",
        json!({"out": netlist.display().to_string(), "hierarchy": "stored"}),
    );
    let snap = c.db.snapshot();
    let bundle = snap
        .design
        .ext::<ElabBundle>(&ELAB_BUNDLE)
        .expect("the bundle of synth.elaborate")
        .bytes();
    Synth {
        dir,
        bundle: bundle.clone(),
        top: top.to_owned(),
    }
}

/// The run of `net` against the gold of `gold` under `rules`; the run directory stays in `out`.
fn check(gold: &Synth, net: &Synth, rules: Rules, checker: Checker, out: &Path) -> Report {
    let manifest = std::env::var("SC_WORKERS").unwrap();
    let workers = sc_worker::Workers::from_manifest(Path::new(&manifest)).unwrap();
    let job = Job::default();
    let scratch = out.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let env = sc_worker::WorkerEnv {
        workers: &workers,
        job: &job,
        scratch: &scratch,
        limits: sc_worker::Limits {
            hang_guard: Duration::from_secs(120),
        },
    };
    let ast = slang::run(&env, &gold.bundle).unwrap();
    let lib = PathBuf::from(std::env::var("SC_SKY130_HD").unwrap())
        .join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let j = NetlistJob {
        ast_json: ast.json,
        bundle_hash: ast.bundle_hash,
        netlist: net.netlist(),
        top: gold.top.clone(),
        clock: ClockSpec::None,
        resets: Vec::new(),
        reset_steps: 1,
        liberty: vec![lib],
        black_boxes: Vec::new(),
        run_dir: out.join("run"),
        budget: Budget {
            time: Duration::from_secs(300),
            induct_work: u64::MAX,
            bmc_work: u64::MAX,
            memory_bytes: 4 << 30,
            conflicts: None,
            jobs: NonZeroUsize::MIN,
        },
        sim_rounds: 64,
        bmc_depth: 8,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: sc_equiv::rtl::map::MapOptions::default().unroll_cap,
        sim_scope: SimScope::Cones,
        engine: Engine::Induct,
        checker,
        gold_mul: sc_equiv::model::blast::mul::MulArch::default(),
        record: None,
        constants: vec![],
        ignored_outputs: vec![],
        sweep_log: None,
    };
    std::fs::create_dir_all(out.join("run")).unwrap();
    let runner = ProcessRunner::from_env(Job::default())
        .unwrap_or_else(|e| panic!("the pinned tools are missing: {e:?}"));
    run_netlist_with_rules(&j, &runner, &JobMeter::new(Job::default()), &rules)
}

/// The distinct codes of the run, in order, without the Liberty notes of the cell library.
fn codes(r: &Report) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for d in &r.diagnostics {
        let c = d.code().as_str();
        if !c.starts_with("LIB") && !v.iter().any(|x| x == c) {
            v.push(c.to_owned());
        }
    }
    v
}

fn differing(r: &Report) -> Vec<String> {
    r.verdict
        .bits()
        .iter()
        .filter(|b| b.status == BitStatus::Different)
        .map(sc_equiv::verdict::OutputBit::name)
        .collect()
}

/// `Equivalent`, every bit proved, none of the retired refusals.
fn assert_equivalent(what: &str, r: &Report) {
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{what}: {:?}", codes(r));
    assert_eq!(r.verdict.counts().different, 0, "{what}");
    assert_eq!(r.verdict.counts().internal_errors, 0, "{what}");
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Proved),
        "{what}"
    );
    for c in codes(r) {
        assert!(!RETIRED.contains(&c.as_str()), "{what}: {c}");
    }
}

/// `Different` with a trace that the run replayed (no `EQV0007`), one trace file per bit.
fn assert_different(what: &str, r: &Report, out: &Path) -> Vec<String> {
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{what}: {:?}",
        codes(r)
    );
    assert!(!codes(r).contains(&"EQV0007".to_owned()), "{what}");
    assert_eq!(r.verdict.counts().internal_errors, 0, "{what}");
    let bits = differing(r);
    assert!(!bits.is_empty(), "{what}");
    let cex = out.join("run/equiv/cex");
    let mut n = 0;
    for e in std::fs::read_dir(&cex).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "witness") {
            read_trace(&std::fs::read_to_string(&p).unwrap()).unwrap();
            n += 1;
        }
    }
    assert!(n > 0, "{what}: no trace in {}", cex.display());
    bits
}

/// The modules of the positive cases.
const CASES: [&str; 5] = ["dc_conv", "dc_merge", "dc_unique", "dc_xread", "dc_xwrite"];

/// Our synthesis of each case against its own gold: `Equivalent`, every bit proved, with the
/// certificate accepted by the own checker and by certifaiger.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn synthesis_agrees_with_the_dont_care_rule() {
    for case in CASES {
        let s = synth(case, case);
        for checker in [Checker::Own, Checker::Certifaiger] {
            let out = tempfile::tempdir().unwrap();
            let r = check(&s, &s, Rules::exact(), checker, out.path());
            assert_equivalent(&format!("{case} {checker:?}"), &r);
        }
    }
}

/// The gold mapping with the seeded fault of its site reads 0 where the rule has a don't care.
/// Our netlist resolves some of the don't care bits to 1, and those cases are `Different` with
/// a replayed trace; the bits that synthesis resolves to 0 stay equal. The listed bits are what
/// the synthesis of this repository gives; a change of the mapper that resolves one to 0 changes
/// the list, and a case with an empty list is `Equivalent`.
/// `dc_merge` has no named mutation whose site it reaches (the select is a two-state variable
/// that holds a conversion), and `dc_xwrite` is not reached by `XIndexReadsZero` (the write has
/// no read of an x index): both keep the positive check only.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn the_old_zero_reading_of_each_site_is_different() {
    let table: [(&str, Mutation, &[&str]); 5] = [
        (
            "dc_conv",
            Mutation::ConversionReadsZero,
            &["y_inside[y_inside]"],
        ),
        (
            "dc_unique",
            Mutation::ViolationReadsZero,
            &[
                "y_over[3:0][y_over[0]]",
                "y_over[3:0][y_over[1]]",
                "y_over[3:0][y_over[2]]",
                "y_over[3:0][y_over[3]]",
            ],
        ),
        (
            "dc_xread",
            Mutation::XIndexReadsZero,
            &["y_x[7:0][y_x[0]]", "y_x[7:0][y_x[1]]", "b_x[b_x]"],
        ),
        ("dc_merge", Mutation::IfOnXTakesElse, &[]),
        ("dc_xwrite", Mutation::XIndexReadsZero, &[]),
    ];
    for (case, m, bits) in table {
        let s = synth(case, case);
        let out = tempfile::tempdir().unwrap();
        let what = format!("{case} {m:?}");
        let r = check(&s, &s, Rules::mutated(m), Checker::Own, out.path());
        if bits.is_empty() {
            assert_equivalent(&what, &r);
        } else {
            assert_eq!(assert_different(&what, &r, out.path()), bits, "{what}");
        }
    }
}

/// A netlist of another RTL with the same module name and ports: it is wrong at a bit that is
/// defined in gold, so the don't care does not excuse it. `Different`, a replayed trace, and
/// the bits that the defined part of the gold decides are among the different ones.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn a_wrong_defined_bit_is_different() {
    let table: [(&str, &[&str]); 5] = [
        ("dc_conv", &["y_net[1:0][y_net[1]]", "y_inside[y_inside]"]),
        ("dc_merge", &["y_agree[3:0][y_agree[0]]"]),
        (
            "dc_unique",
            &["y_over[3:0][y_over[3]]", "y_none[3:0][y_none[0]]"],
        ),
        ("dc_xread", &["y_def[7:0][y_def[0]]"]),
        ("dc_xwrite", &["e0[3:0][e0[0]]", "e3[3:0][e3[3]]"]),
    ];
    for (case, want) in table {
        let gold = synth(case, case);
        let net = synth(&format!("{case}_bad"), case);
        let out = tempfile::tempdir().unwrap();
        let r = check(&gold, &net, Rules::exact(), Checker::Own, out.path());
        let bits = assert_different(case, &r, out.path());
        for w in want {
            assert!(bits.iter().any(|b| b == w), "{case}: {w} not in {bits:?}");
        }
    }
}
