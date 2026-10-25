//! `execute`: determinism of the run directory, resume and the checks before the claim.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    reason = "test code; `assert_eq!` on checkpoint bytes would print megabytes"
)]

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::{flow_of, main_flow, opts, registry};
use sc_api::diag::Diagnostic;
use sc_api::event::StepStatus;
use sc_api::fact::FactSet;
use sc_app::flow::Flow;
use sc_app::run::{Invocation, execute};
use sc_app::session::RunReport;
use sc_db::Db;
use sc_db::checkpoint::{self, Reader};

const STEPS: [&str; 5] = ["grow", "shuffle", "side", "off", "tail"];

struct Case {
    root: tempfile::TempDir,
}

impl Case {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// Runs `flow` into the run directory `name`, resuming at `from` from the run `input`.
    fn go(
        &self,
        name: &str,
        flow: &str,
        from: Option<&str>,
        input: Option<&str>,
    ) -> Result<RunReport, Diagnostic> {
        let reg = registry();
        let mut o = opts();
        o.from = from.map(str::to_owned);
        execute(
            reg.clone(),
            Invocation {
                flow: Flow::parse(flow, "flow.toml", &reg)?,
                opts: o,
                run_dir: Some(self.dir(name)),
                input_run: input.map(|i| self.dir(i)),
                sarif: None,
                terminal: None,
            },
        )
    }
}

fn checkpoints(run: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut m = BTreeMap::new();
    for e in std::fs::read_dir(run.join("checkpoints")).unwrap() {
        let e = e.unwrap();
        m.insert(
            e.file_name().to_str().unwrap().to_owned(),
            std::fs::read(e.path()).unwrap(),
        );
    }
    m
}

fn read(run: &Path, name: &str) -> Vec<u8> {
    std::fs::read(run.join(name)).unwrap()
}

/// The event lines of a run, by step.
fn events(run: &Path) -> BTreeMap<String, Vec<String>> {
    let text = String::from_utf8(read(run, "events.jsonl")).unwrap();
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        m.entry(v["step"].as_str().unwrap().to_owned())
            .or_default()
            .push(line.to_owned());
    }
    m
}

/// The metric rows of a run, by step.
#[cfg(feature = "parquet")]
fn metrics(run: &Path) -> BTreeMap<String, Vec<String>> {
    use parquet::file::reader::{FileReader, SerializedFileReader};
    use parquet::record::Field;
    let r = SerializedFileReader::new(std::fs::File::open(run.join("metrics.parquet")).unwrap())
        .unwrap();
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in r.get_row_iter(None).unwrap() {
        let row = row.unwrap();
        let Some((_, Field::Str(step))) = row.get_column_iter().next() else {
            panic!("the first column is the step");
        };
        m.entry(step.clone()).or_default().push(row.to_string());
    }
    m
}

#[test]
fn flow_is_thread_invariant() {
    let c = Case::new();
    for (name, threads) in [("t1", 1), ("t8", 8), ("t16", 16), ("t16b", 16)] {
        let r = c
            .go(
                name,
                &main_flow(&format!("run.threads = {threads}")),
                None,
                None,
            )
            .unwrap();
        assert!(r.ok, "{name}: {r:?}");
    }
    let base = c.dir("t1");
    assert_eq!(checkpoints(&base).len(), STEPS.len());
    for name in ["t8", "t16", "t16b"] {
        let run = c.dir(name);
        assert!(
            checkpoints(&base) == checkpoints(&run),
            "{name}: checkpoints"
        );
        for f in ["events.jsonl", "config.lock"] {
            assert!(read(&base, f) == read(&run, f), "{name}: {f}");
        }
        #[cfg(feature = "parquet")]
        assert!(
            read(&base, "metrics.parquet") == read(&run, "metrics.parquet"),
            "{name}: metrics.parquet"
        );
    }
    // The thread count is the one thing that differs, and it lives in `config.local`.
    assert_ne!(
        read(&base, "config.local"),
        read(&c.dir("t8"), "config.local")
    );
}

#[test]
fn resume_from_every_step() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    let a = c.dir("a");
    let (a_ckpt, a_ev) = (checkpoints(&a), events(&a));
    #[cfg(feature = "parquet")]
    let a_met = metrics(&a);
    for s in STEPS {
        let name = format!("b_{s}");
        let input = (s != "grow").then_some("a");
        let r = c.go(&name, &flow, Some(s), input).unwrap();
        assert!(r.ok, "{s}: {r:?}");
        assert_eq!(r.steps[0].0, s);
        let b = c.dir(&name);
        let (b_ckpt, b_ev) = (checkpoints(&b), events(&b));
        #[cfg(feature = "parquet")]
        let b_met = metrics(&b);
        for (step, _) in &r.steps {
            let file = format!("{step}.sckpt");
            assert!(a_ckpt[&file] == b_ckpt[&file], "{s}: checkpoint of {step}");
            assert_eq!(a_ev[step], b_ev[step], "{s}: events of {step}");
            #[cfg(feature = "parquet")]
            assert_eq!(a_met.get(step), b_met.get(step), "{s}: metrics of {step}");
        }
        // Only the selected steps are written, and the input run is not touched.
        assert_eq!(b_ckpt.len(), r.steps.len(), "{s}");
        assert!(checkpoints(&a) == a_ckpt, "{s}: input run changed");
    }
}

#[test]
fn resume_refuses_changed_knob() {
    let c = Case::new();
    c.go("a", &main_flow(""), None, None).unwrap();
    let e = c
        .go("b", &main_flow("run.seed = 7"), Some("shuffle"), Some("a"))
        .unwrap_err();
    assert_eq!(e.code.as_str(), "APP0602");
    assert!(!c.dir("b").exists());
    // A knob that does not change results, and a later step, resume fine.
    let r = c
        .go(
            "c",
            &main_flow("run.threads = 4\nrun.work_budget = 1000000000"),
            Some("shuffle"),
            Some("a"),
        )
        .unwrap();
    assert!(r.ok);
    let later = main_flow("").replace("iters = 1", "iters = 2");
    assert!(c.go("d", &later, Some("tail"), Some("a")).unwrap().ok);
}

fn read_flow(file: &Path) -> String {
    flow_of(&[
        ("grow", "t.grow", "params = { n = 100 }"),
        (
            "read",
            "t.read",
            &format!("params = {{ path = {:?} }}", file.to_str().unwrap()),
        ),
        ("shuffle", "t.shuffle", "params = { iters = 1 }"),
    ])
}

#[test]
fn resume_refuses_changed_input_file() {
    let c = Case::new();
    let file = c.dir("data.txt");
    std::fs::write(&file, b"abcdef").unwrap();
    let flow = read_flow(&file);
    c.go("a", &flow, None, None).unwrap();
    assert!(c.go("ok", &flow, Some("shuffle"), Some("a")).unwrap().ok);
    std::fs::write(&file, b"abcdeg").unwrap();
    let e = c.go("b", &flow, Some("shuffle"), Some("a")).unwrap_err();
    assert_eq!(e.code.as_str(), "APP0602");
    assert!(!c.dir("b").exists());
}

/// Rewrites a checkpoint with the same hash and the given facts.
fn rewrite_facts(run: &Path, step: &str, facts: FactSet) {
    let path = run.join(format!("checkpoints/{step}.sckpt"));
    let scratch = tempfile::tempdir().unwrap();
    let (db, hash, tool) = {
        let r = Reader::open_copy(&path, scratch.path()).unwrap();
        (
            Db::from_checkpoint(&r).unwrap(),
            r.hash(),
            r.tool_version().to_owned(),
        )
    };
    let new = path.with_extension("new");
    checkpoint::write(&db, hash, &tool, facts, &new).unwrap();
    std::fs::rename(new, path).unwrap();
}

#[test]
fn from_uses_checkpoint_facts() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    assert!(c.go("ok", &flow, Some("shuffle"), Some("a")).unwrap().ok);
    rewrite_facts(&c.dir("a"), "grow", FactSet::new());
    let e = c.go("b", &flow, Some("shuffle"), Some("a")).unwrap_err();
    assert_eq!(e.code.as_str(), "APP0704");
    assert!(
        !c.dir("b").exists(),
        "the facts are checked before the claim"
    );
}

#[test]
fn from_disabled_step() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    let r = c.go("b", &flow, Some("off"), Some("a")).unwrap();
    assert!(r.ok);
    assert_eq!(r.steps[0], ("off".to_owned(), StepStatus::Disabled));
    let (a, b) = (c.dir("a"), c.dir("b"));
    let (a_ckpt, b_ckpt) = (checkpoints(&a), checkpoints(&b));
    // The disabled step passes `side` through.
    assert!(b_ckpt["off.sckpt"] == a_ckpt["off.sckpt"]);
    assert!(b_ckpt["tail.sckpt"] == a_ckpt["tail.sckpt"]);
    assert_eq!(events(&b)["tail"], events(&a)["tail"]);
    assert!(!b_ckpt.contains_key("grow.sckpt"));
}

#[test]
fn root_from_needs_no_input_run() {
    let c = Case::new();
    let r = c.go("a", &main_flow(""), Some("grow"), None).unwrap();
    assert!(r.ok);
    assert_eq!(r.steps.len(), STEPS.len());
}

#[test]
fn missing_input_is_an_error() {
    let c = Case::new();
    let flow = main_flow("");
    let e = c.go("b", &flow, Some("shuffle"), None).unwrap_err();
    assert_eq!(e.code.as_str(), "APP0601");
    assert!(!c.dir("b").exists());
    // An input run without the checkpoint is the same error.
    std::fs::create_dir_all(c.dir("empty/checkpoints")).unwrap();
    let e = c
        .go("b", &flow, Some("shuffle"), Some("empty"))
        .unwrap_err();
    assert_eq!(e.code.as_str(), "APP0601");
    assert!(!c.dir("b").exists());
}

#[test]
fn run_dir_contents() {
    let c = Case::new();
    let reg = registry();
    let flow = main_flow("");
    let sarif = c.dir("out.sarif");
    let out: Box<dyn std::io::Write + Send> = Box::new(std::io::sink());
    let r = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(&flow, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(c.dir("a")),
            input_run: None,
            sarif: Some(sarif.clone()),
            terminal: Some((out, false)),
        },
    )
    .unwrap();
    assert!(r.ok);
    let a = c.dir("a");
    for f in ["config.lock", "config.local", "events.jsonl"] {
        assert!(a.join(f).is_file(), "{f}");
    }
    assert_eq!(
        a.join("metrics.parquet").is_file(),
        cfg!(feature = "parquet")
    );
    assert!(a.join("report").is_dir());
    let names: Vec<_> = checkpoints(&a).into_keys().collect();
    let mut want: Vec<_> = STEPS.iter().map(|s| format!("{s}.sckpt")).collect();
    want.sort();
    assert_eq!(names, want);
    let log: serde_json::Value = serde_json::from_slice(&std::fs::read(sarif).unwrap()).unwrap();
    assert_eq!(log["version"], "2.1.0");
}
