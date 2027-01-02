//! `execute`: determinism of the run directory, resume and the checks before the claim.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    reason = "test code; `assert_eq!` on checkpoint bytes would print megabytes"
)]

use crate::common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use common::{flow_of, main_flow, opts, registry};
use craft_api::diag::Diagnostic;
use craft_api::event::StepStatus;
use craft_api::fact::FactSet;
use craft_cmd_base::BuildId;
use craft_db::Db;
use craft_db::checkpoint::{self, Reader};
use sc_app::flow::Flow;
use sc_app::prepare::RunOptions;
use sc_app::run::{Invocation, execute, execute_with};
use sc_app::session::RunReport;
use sc_app::sink::Sink;

const STEPS: [&str; 5] = ["grow", "shuffle", "side", "off", "tail"];

/// The steps `--from S` selects: `S` and every step whose input chain reaches it.
fn selected(from: &str) -> &'static [&'static str] {
    match from {
        "grow" => &["grow", "shuffle", "side", "off", "tail"],
        "shuffle" => &["shuffle"],
        "side" => &["side", "off", "tail"],
        "off" => &["off", "tail"],
        "tail" => &["tail"],
        other => panic!("unknown step {other}"),
    }
}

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
        self.go_with(name, flow, input, |o| o.from = from.map(str::to_owned))
    }

    /// Like [`Case::go`], with the options changed by `change`.
    fn go_with(
        &self,
        name: &str,
        flow: &str,
        input: Option<&str>,
        change: impl FnOnce(&mut RunOptions),
    ) -> Result<RunReport, Diagnostic> {
        let reg = registry();
        let mut o = opts();
        change(&mut o);
        execute(
            reg.clone(),
            Invocation {
                flow: Flow::parse(flow, "flow.toml", &reg)?,
                opts: o,
                run_dir: Some(self.dir(name)),
                input_run: input.map(|i| self.dir(i)),
                sarif: None,
                notes: Vec::new(),
            },
        )
    }

    /// Runs `flow` without a run directory and returns the report and the terminal text.
    fn go_temp(
        &self,
        flow: &str,
        from: Option<&str>,
        input: Option<&str>,
    ) -> (Result<RunReport, Diagnostic>, String) {
        let reg = registry();
        let mut o = opts();
        o.from = from.map(str::to_owned);
        let buf = Text::default();
        let r = execute_with(
            reg.clone(),
            Invocation {
                flow: Flow::parse(flow, "flow.toml", &reg).unwrap(),
                opts: o,
                run_dir: None,
                input_run: input.map(|i| self.dir(i)),
                sarif: None,
                notes: Vec::new(),
            },
            vec![Box::new(buf.clone())],
        );
        let text = buf.0.lock().unwrap().clone();
        (r, text)
    }
}

/// A sink that keeps `CODE: message` of every diagnostic, so the test can read them.
#[derive(Clone, Default)]
struct Text(Arc<Mutex<String>>);

impl Sink for Text {
    fn events(&mut self, events: &[craft_api::event::Event]) -> Result<(), Diagnostic> {
        for e in events {
            if let craft_api::event::EventBody::Diagnostic { diagnostic, .. } = &e.body {
                let mut t = self.0.lock().unwrap();
                t.push_str(diagnostic.code().as_str());
                t.push_str(": ");
                t.push_str(&diagnostic.message);
                t.push('\n');
            }
        }
        Ok(())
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
        let got: Vec<_> = r.steps.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(got, selected(s), "{s}");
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

/// The main flow plus a step `lvl` on its own branch that declares the knob `tst.level`.
fn level_flow(knobs: &str) -> String {
    format!(
        "{}\n[[step]]\npath = \"lvl\"\ncommand = \"t.level\"\nafter = \"grow\"\n",
        main_flow(knobs)
    )
}

#[test]
fn resume_refuses_changed_knob() {
    let c = Case::new();
    c.go("a", &level_flow(""), None, None).unwrap();
    let e = c
        .go("b", &level_flow("run.seed = 7"), Some("shuffle"), Some("a"))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0602");
    assert!(!c.dir("b").exists());
    // A semantic knob on the chain, and the policy knobs, are part of the hash.
    for (i, knobs) in ["chn.depth = 3", "diag.deny_warnings = true"]
        .into_iter()
        .enumerate()
    {
        let name = format!("r{i}");
        let e = c
            .go(&name, &level_flow(knobs), Some("shuffle"), Some("a"))
            .unwrap_err();
        assert_eq!(e.code().as_str(), "APP0602", "{knobs}");
        assert!(!c.dir(&name).exists(), "{knobs}");
    }
    // A changed param upstream of the input refuses too.
    let grown = level_flow("").replace("n = 70000", "n = 70001");
    let e = c.go("p", &grown, Some("shuffle"), Some("a")).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0602");
    assert!(!c.dir("p").exists());
}

#[test]
fn resume_accepts_unrelated_changes() {
    let c = Case::new();
    c.go("a", &level_flow(""), None, None).unwrap();
    // A semantic knob that only a command off the chain declares.
    let r = c
        .go(
            "lvl",
            &level_flow("tst.level = 5"),
            Some("shuffle"),
            Some("a"),
        )
        .unwrap();
    assert!(r.ok);
    // Knobs that do not change results, and a later step's param.
    let r = c
        .go(
            "c",
            &level_flow("run.threads = 4\nrun.work_budget = 1000000000"),
            Some("shuffle"),
            Some("a"),
        )
        .unwrap();
    assert!(r.ok);
    let later = level_flow("").replace("iters = 1", "iters = 2");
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
    assert_eq!(e.code().as_str(), "APP0602");
    assert!(!c.dir("b").exists());
}

/// Rewrites a checkpoint with the same hash and the given facts.
fn rewrite_facts(run: &Path, step: &str, facts: FactSet) {
    let path = run.join(format!("checkpoints/{step}.sckpt"));
    let scratch = tempfile::tempdir().unwrap();
    let (db, hash, tool) = {
        let r = Reader::open_copy(&path, scratch.path()).unwrap();
        (
            Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap(),
            r.hash(),
            r.tool_version().to_owned(),
        )
    };
    let new = path.with_extension("new");
    checkpoint::write(&db, hash, &tool, facts, &new).unwrap();
    std::fs::rename(new, path).unwrap();
}

#[test]
fn session_step_round_trips_word_and_bit() {
    let c = Case::new();
    let flow = flow_of(&[("ir", "t.ir", "")]);
    assert!(c.go("a", &flow, None, None).unwrap().ok);
    let path = c.dir("a").join("checkpoints/ir.sckpt");
    let scratch = tempfile::tempdir().unwrap();
    let r = Reader::open_copy(&path, scratch.path()).unwrap();
    let db = Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap();
    let design = db.snapshot().design;
    let (word, bit) = common::sample_irs();
    assert!(
        design
            .ext::<craft_word::WordIr>(&craft_word::WORD)
            .unwrap()
            .content_eq(&word)
    );
    assert!(
        design
            .ext::<craft_bit::BitIr>(&craft_bit::BIT)
            .unwrap()
            .content_eq(&bit)
    );
    assert!(!design.extensions.contains_key("word.golden"));
}

#[test]
fn from_uses_checkpoint_facts() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    assert!(c.go("ok", &flow, Some("shuffle"), Some("a")).unwrap().ok);
    rewrite_facts(&c.dir("a"), "grow", FactSet::new());
    let e = c.go("b", &flow, Some("shuffle"), Some("a")).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0704");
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
    assert_eq!(e.code().as_str(), "APP0601");
    assert!(!c.dir("b").exists());
    // An input run without the checkpoint is the same error.
    std::fs::create_dir_all(c.dir("empty/checkpoints")).unwrap();
    let e = c
        .go("b", &flow, Some("shuffle"), Some("empty"))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0601");
    assert!(!c.dir("b").exists());
}

#[test]
fn run_dir_contents() {
    let c = Case::new();
    let reg = registry();
    let flow = main_flow("");
    let sarif = c.dir("out.sarif");
    let r = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(&flow, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(c.dir("a")),
            input_run: None,
            sarif: Some(sarif.clone()),
            notes: Vec::new(),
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

/// A worker set with one pinned worker `sat` of the given version.
fn pins(dir: &Path, version: &str) -> craft_worker::Workers {
    let manifest = dir.join(format!("workers-{version}.json"));
    let text = serde_json::json!({
        "format": 1,
        "workers": {"sat": {"path": "/opt/sat", "version": version, "blake3": "12".repeat(32)}}
    });
    std::fs::write(&manifest, text.to_string()).unwrap();
    craft_worker::Workers::from_manifest(&manifest).unwrap()
}

#[test]
fn resume_with_other_worker_pins_is_app0603() {
    let c = Case::new();
    let flow = main_flow("");
    let one = pins(c.root.path(), "1.0");
    let two = pins(c.root.path(), "2.0");
    c.go_with("a", &flow, None, |o| o.workers = one.clone())
        .unwrap();
    // The same pins resume, also under `--hermetic`.
    let same = c
        .go_with("same", &flow, Some("a"), |o| {
            o.from = Some("shuffle".to_owned());
            o.hermetic = true;
            o.workers = one.clone();
        })
        .unwrap();
    assert!(same.ok);
    // Other pins: a note, then an error under `--hermetic`, as for another build.
    let note = c
        .go_with("note", &flow, Some("a"), |o| {
            o.from = Some("shuffle".to_owned());
            o.workers = two.clone();
        })
        .unwrap();
    assert!(note.ok);
    let e = c
        .go_with("h", &flow, Some("a"), |o| {
            o.from = Some("shuffle".to_owned());
            o.hermetic = true;
            o.workers = two.clone();
        })
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0605");
    assert!(e.message.contains("workers:"), "{}", e.message);
    assert!(!c.dir("h").exists());
    // No pins at all is also another set.
    let e = c
        .go_with("h2", &flow, Some("a"), |o| {
            o.from = Some("shuffle".to_owned());
            o.hermetic = true;
        })
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0605");
}

#[test]
fn pre_claim_errors_create_no_run_dir() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    let e = c.go("b", &flow, Some("nope"), Some("a")).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0107");
    assert!(!c.dir("b").exists());
    // `a` was written by another build, which `--hermetic` refuses.
    let other = BuildId::from_parts("0.0.0", Some("fedcba9876543210"), false);
    c.go_with("o", &flow, None, |o| o.build = other).unwrap();
    let e = c
        .go_with("h", &flow, Some("o"), |o| {
            o.from = Some("shuffle".to_owned());
            o.hermetic = true;
        })
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0605");
    assert!(!c.dir("h").exists());
    // Without `--hermetic` the same resume works and says so.
    let r = c.go("n", &flow, Some("shuffle"), Some("o")).unwrap();
    assert!(r.ok);
    // A bad thread count is refused before the claim.
    let e = c
        .go("t", &main_flow("run.threads = 5000"), None, None)
        .unwrap_err();
    assert!(!c.dir("t").exists(), "{}", e.code().as_str());
}

#[test]
fn run_without_run_dir() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    // A full run needs no input run.
    let (r, _) = c.go_temp(&flow, None, None);
    assert!(r.unwrap().ok);
    // A resume reads the input run.
    let (r, _) = c.go_temp(&flow, Some("shuffle"), Some("a"));
    assert!(r.unwrap().ok);
    let (r, _) = c.go_temp(&flow, Some("shuffle"), None);
    assert_eq!(r.unwrap_err().code().as_str(), "APP0601");
}

#[test]
fn failed_resumed_step_restores_its_input() {
    let c = Case::new();
    let flow = format!(
        "{}\n[[step]]\npath = \"boom\"\ncommand = \"t.panic\"\nafter = \"shuffle\"\n",
        main_flow("")
    );
    let a = c.go("a", &flow, None, None).unwrap();
    assert!(!a.ok);
    let (r, text) = c.go_temp(&flow, Some("boom"), Some("a"));
    let r = r.unwrap();
    assert!(!r.ok);
    assert!(text.contains("KRN0004"), "{text}");
    // The input of `boom` was loaded again from the input run, so no load error follows.
    assert!(!text.contains("APP06"), "{text}");
}

/// A sink whose batches always fail.
struct Failing;

impl Sink for Failing {
    fn events(&mut self, _: &[craft_api::event::Event]) -> Result<(), Diagnostic> {
        Err(Diagnostic::new(craft_format::IO0002, "disk full"))
    }
}

/// A sink that counts the events it gets.
#[derive(Clone, Default)]
struct Count(Arc<Mutex<usize>>);

impl Sink for Count {
    fn events(&mut self, events: &[craft_api::event::Event]) -> Result<(), Diagnostic> {
        *self.0.lock().unwrap() += events.len();
        Ok(())
    }
}

#[test]
fn a_failing_sink_does_not_hide_the_step_from_the_others() {
    let c = Case::new();
    let reg = registry();
    let flow = main_flow("");
    let count = Count::default();
    // The failing sink comes first; the counting sink after it still gets the batch.
    let e = execute_with(
        reg.clone(),
        Invocation {
            flow: Flow::parse(&flow, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(c.dir("f")),
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
        vec![Box::new(Failing), Box::new(count.clone())],
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002", "{}", e.message);
    assert!(e.message.contains("disk full"), "{}", e.message);
    let seen = *count.0.lock().unwrap();
    assert!(seen > 0, "the second sink got no batch");
}

#[test]
fn unused_input_run_is_a_note() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    c.go("b", &flow, None, Some("a")).unwrap();
    assert!(
        String::from_utf8(read(&c.dir("b"), "events.jsonl"))
            .unwrap()
            .contains("APP0502")
    );
    c.go("c", &flow, Some("shuffle"), Some("a")).unwrap();
    assert!(
        !String::from_utf8(read(&c.dir("c"), "events.jsonl"))
            .unwrap()
            .contains("APP0502")
    );
    assert!(
        !String::from_utf8(read(&c.dir("a"), "events.jsonl"))
            .unwrap()
            .contains("APP0502")
    );
}

#[cfg(not(feature = "parquet"))]
#[test]
fn missing_parquet_feature_is_a_note() {
    let c = Case::new();
    c.go("a", &main_flow(""), None, None).unwrap();
    assert!(
        String::from_utf8(read(&c.dir("a"), "events.jsonl"))
            .unwrap()
            .contains("APP0503")
    );
}

#[test]
fn start_notes_follow_the_policy() {
    let c = Case::new();
    let flow = main_flow("");
    c.go("a", &flow, None, None).unwrap();
    // The note is written by default.
    c.go("n", &flow, None, Some("a")).unwrap();
    assert!(
        String::from_utf8(read(&c.dir("n"), "events.jsonl"))
            .unwrap()
            .contains("APP0502")
    );
    // `allow` drops it.
    let allow = main_flow("diag.policy = { APP0502 = \"allow\" }");
    c.go("q", &allow, None, Some("a")).unwrap();
    assert!(
        !String::from_utf8(read(&c.dir("q"), "events.jsonl"))
            .unwrap()
            .contains("APP0502")
    );
    // `deny` refuses the run before the run directory exists.
    let deny = main_flow("diag.policy = { APP0502 = \"deny\" }");
    let e = c.go("d", &deny, None, Some("a")).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0502");
    assert!(!c.dir("d").exists());
}

#[test]
fn in_place_migrate_only_alone() {
    let c = Case::new();
    c.go("a", &main_flow(""), None, None).unwrap();
    let file = c.dir("copy.sckpt");
    std::fs::copy(c.dir("a").join("checkpoints/grow.sckpt"), &file).unwrap();
    let path = file.to_str().unwrap();
    let reg = Arc::new(sc_app::Registry::standard(&common::build()).unwrap());
    let run = |name: &str, text: &str| {
        execute(
            reg.clone(),
            Invocation {
                flow: Flow::parse(text, "flow.toml", &reg).unwrap(),
                opts: opts(),
                run_dir: Some(c.dir(name)),
                input_run: None,
                sarif: None,
                notes: Vec::new(),
            },
        )
    };
    let step = |extra: &str| {
        format!(
            "[[step]]\npath = \"m\"\ncommand = \"db.migrate\"\nparams = {{ path = {path:?}{extra} }}\n"
        )
    };
    // The only command of a run may replace its file.
    assert!(run("one", &step("")).unwrap().ok);
    // In a flow of more steps it is refused before the run directory exists.
    let two = format!(
        "{}[[step]]\npath = \"s\"\ncommand = \"db.stats\"\nparams = {{}}\n",
        step("")
    );
    let e = run("two", &two).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0306");
    assert!(!c.dir("two").exists());
    // With `out` it is fine anywhere.
    let out = c.dir("out.sckpt");
    let with_out = format!(
        "{}[[step]]\npath = \"s\"\ncommand = \"db.stats\"\nparams = {{}}\n",
        step(&format!(", out = {:?}", out.to_str().unwrap()))
    );
    assert!(run("three", &with_out).unwrap().ok);
}

#[test]
fn scratch_not_in_outputs() {
    let c = Case::new();
    // `b` fails and keeps its folder; `a` succeeded and removed its own.
    let flow = flow_of(&[("a", "t.env", ""), ("b", "t.panic", "")]);
    let r = c.go("run", &flow, None, None).unwrap();
    assert!(!r.ok);
    let run = c.dir("run");
    assert!(run.join("work/b").is_dir());
    assert!(!run.join("work/a").exists());
    // No run output names the scratch root or the run directory as an absolute path.
    let root = run.join("work").display().to_string();
    let run_root = run.display().to_string();
    let mut texts = Vec::new();
    for f in ["events.jsonl", "config.lock", "config.local"] {
        texts.push((f.to_owned(), std::fs::read(run.join(f)).unwrap()));
    }
    texts.extend(checkpoints(&run));
    for entry in std::fs::read_dir(run.join("report")).unwrap() {
        let p = entry.unwrap().path();
        texts.push((p.display().to_string(), std::fs::read(p).unwrap()));
    }
    // The diagnostics are in the events: the failing step must have given one.
    let log = String::from_utf8(texts[0].1.clone()).unwrap();
    assert!(log.contains("KRN0004"), "the failure is in the events");
    for (name, bytes) in texts {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(&root), "{name} names the scratch root");
        assert!(!text.contains(&run_root), "{name} names the run directory");
    }
}
