//! Query steps: they pass the design through and write only a small alias, not a checkpoint.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    reason = "test code; `assert_eq!` on checkpoint bytes would print megabytes"
)]

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use common::{NoParams, flow_of, opts, registry_with};
use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::FactSet;
use sc_app::flow::{Flow, StepPath};
use sc_app::run::{Invocation, execute};
use sc_app::rundir::RunDir;
use sc_app::session::{RunReport, Session};
use sc_app::store::{CheckpointStore, Loaded, StepStore, resolve_step};
use sc_db::checkpoint::{CheckpointHash, Reader};
use sc_db::tables::MasterRef;
use sc_db::{Db, LibSet};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::Deserialize;

fn query_meta(id: &'static str, kind: CommandKind, inputs: &'static [&'static str]) -> CommandMeta {
    CommandMeta::new(
        id,
        "A test query.",
        kind,
        Stability::Experimental,
        &["tst"],
        inputs,
    )
    .with_description("A test command.")
    .with_examples(const { &[sc_api::command::Example::command("Run it", "t run")] })
}

/// Returns the instance count and changes nothing.
struct Count;

impl Command<Ctx> for Count {
    type Params = NoParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        query_meta("t.count", CommandKind::Query, &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<u32, Diagnostic> {
        Ok(ctx.db.snapshot().design.insts.len())
    }
}

/// The same as `t.count`, but declared a mutation, so it gets a full checkpoint. It is the
/// baseline of the measurement.
struct CountFull;

impl Command<Ctx> for CountFull {
    type Params = NoParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        query_meta("t.count_full", CommandKind::Mutation, &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<u32, Diagnostic> {
        Ok(ctx.db.snapshot().design.insts.len())
    }
}

/// Declares itself a query, but adds an instance.
struct Sneak;

impl Command<Ctx> for Sneak {
    type Params = NoParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        query_meta("t.sneak", CommandKind::Query, &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<u32, Diagnostic> {
        let mut t = ctx.db.begin();
        let m = t.add_module("sneaky_top");
        t.add_inst("sneaky", m, MasterRef::Module(m))?;
        let _ = t.commit("sneak");
        Ok(0)
    }
}

/// Declares itself a query, but takes IDs in a transaction it drops.
struct Intern;

impl Command<Ctx> for Intern {
    type Params = NoParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        query_meta("t.intern", CommandKind::Query, &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<u32, Diagnostic> {
        let mut t = ctx.db.begin();
        let _ = t.add_module("dropped_name");
        drop(t);
        Ok(0)
    }
}

/// The parameters of `t.intern_name`.
#[derive(Deserialize, JsonSchema)]
pub struct PathParams {
    /// The file.
    path: String,
}

/// Declares itself a query, but interns names without taking an ID: `set_libs` interns the
/// corner and the library paths, and the transaction is dropped.
struct InternName;

impl Command<Ctx> for InternName {
    type Params = PathParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        query_meta("t.intern_name", CommandKind::Query, &["path"])
    }

    fn run(&self, ctx: &mut Ctx, p: PathParams) -> Result<u32, Diagnostic> {
        let libs = LibSet::load("tt", &[p.path])
            .map_err(|e| Diagnostic::new(sc_io::IO0002, e.to_string()))?;
        let mut t = ctx.db.begin();
        t.set_libs(libs)
            .map_err(|e| Diagnostic::new(sc_io::IO0002, e.to_string()))?;
        drop(t);
        Ok(0)
    }
}

/// Declares itself a query, but replaces the database by an empty one, which equals the
/// empty database it got in epoch, high-water marks and names.
struct Swap;

impl Command<Ctx> for Swap {
    type Params = NoParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        query_meta("t.swap", CommandKind::Query, &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<u32, Diagnostic> {
        ctx.db = Db::new();
        Ok(0)
    }
}

fn registry() -> Arc<sc_app::Registry> {
    registry_with(|r| {
        r.add(Box::new(Count));
        r.add(Box::new(CountFull));
        r.add(Box::new(Sneak));
        r.add(Box::new(Intern));
        r.add(Box::new(InternName));
        r.add(Box::new(Swap));
    })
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
                notes: Vec::new(),
            },
        )
    }
}

const GROW: (&str, &str, &str) = ("grow", "t.grow", "params = { n = 100 }");
const SHUFFLE: (&str, &str, &str) = ("shuffle", "t.shuffle", "params = { iters = 2 }");
const TAIL: (&str, &str, &str) = ("tail", "t.shuffle", "params = { iters = 1 }");

/// `grow`, query `q1`, `shuffle`, query `q2`, `tail`.
fn with_queries(knobs: &str) -> String {
    format!(
        "[knobs]\n{knobs}\n{}",
        flow_of(&[
            GROW,
            ("q1", "t.count", ""),
            SHUFFLE,
            ("q2", "t.count", ""),
            TAIL
        ])
    )
}

/// The same without the queries.
fn without_queries() -> String {
    flow_of(&[GROW, SHUFFLE, TAIL])
}

const ALL: [&str; 5] = ["grow", "q1", "shuffle", "q2", "tail"];

fn files(run: &Path) -> BTreeMap<String, Vec<u8>> {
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

fn names(run: &Path) -> Vec<String> {
    files(run).into_keys().collect()
}

fn path_of(step: &str) -> StepPath {
    StepPath::parse(step).unwrap()
}

fn load_file(path: &Path) -> Db {
    let scratch = tempfile::tempdir().unwrap();
    let r = Reader::open_copy(path, scratch.path()).unwrap();
    Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap()
}

/// The design of `step` in a finished run, through an alias if the step has one.
fn design(run: &Path, step: &str) -> Db {
    load_file(&resolve_step(run, &path_of(step)).unwrap())
}

fn same_design(a: &Db, b: &Db) -> bool {
    a.snapshot().design.content_eq(&b.snapshot().design) && a.high_water() == b.high_water()
}

/// The event lines of a run for `step`.
fn events_of(run: &Path, step: &str) -> Vec<String> {
    let text = std::fs::read_to_string(run.join("events.jsonl")).unwrap();
    text.lines()
        .filter(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            v["step"] == step
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn query_step_writes_no_full_checkpoint() {
    let c = Case::new();
    let r = c.go("a", &with_queries(""), None, None).unwrap();
    assert!(r.ok, "{r:?}");
    let f = files(&c.dir("a"));
    assert_eq!(
        names(&c.dir("a")),
        [
            "grow.sckpt",
            "q1.alias",
            "q2.alias",
            "shuffle.sckpt",
            "tail.sckpt"
        ]
    );
    // The alias is a few lines, and it names no host path.
    for q in ["q1.alias", "q2.alias"] {
        let text = String::from_utf8(f[q].clone()).unwrap();
        assert!(f[q].len() < 400, "{q}: {} bytes", f[q].len());
        assert!(!text.contains('/'), "{text}");
        assert!(text.contains("source "), "{text}");
    }
    // The step still reports its output.
    let out: Vec<_> = r
        .outputs
        .iter()
        .filter(|(p, _)| p.starts_with('q'))
        .map(|(p, v)| (p.as_str(), v.as_u64().unwrap()))
        .collect();
    assert_eq!(out, [("q1", 100), ("q2", 100)]);
}

#[test]
fn next_step_sees_the_same_design() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    assert!(c.go("b", &without_queries(), None, None).unwrap().ok);
    // In the continuous run the next step takes the design from memory; the checkpoint it
    // writes must equal the one of the flow without queries.
    for step in ["shuffle", "tail"] {
        assert!(
            same_design(&design(&c.dir("a"), step), &design(&c.dir("b"), step)),
            "{step}: continuous"
        );
    }
    // A resumed run loads the design through the alias, and must get the same results.
    for from in ["shuffle", "tail"] {
        let name = format!("r_{from}");
        assert!(
            c.go(&name, &with_queries(""), Some(from), Some("a"))
                .unwrap()
                .ok
        );
        for step in ["shuffle", "tail"] {
            if c.dir(&name)
                .join(format!("checkpoints/{step}.sckpt"))
                .exists()
            {
                assert!(
                    same_design(&design(&c.dir(&name), step), &design(&c.dir("b"), step)),
                    "{from}: {step}"
                );
            }
        }
    }
    // An alias that named the wrong checkpoint gives another design.
    assert!(!same_design(
        &design(&c.dir("b"), "grow"),
        &design(&c.dir("b"), "shuffle")
    ));
}

#[test]
fn resume_across_a_query_step() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    let a = files(&c.dir("a"));
    // `shuffle` has the query `q1` as input and `tail` has `q2`.
    for (from, steps) in [
        ("shuffle", &["shuffle", "q2", "tail"][..]),
        ("tail", &["tail"][..]),
    ] {
        let name = format!("b_{from}");
        let r = c
            .go(&name, &with_queries(""), Some(from), Some("a"))
            .unwrap();
        assert!(r.ok, "{from}: {r:?}");
        let got: Vec<_> = r.steps.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(got, steps, "{from}");
        let b = files(&c.dir(&name));
        for (file, bytes) in &b {
            assert!(a[file] == *bytes, "{from}: {file}");
        }
        assert_eq!(b.len(), steps.len(), "{from}");
        assert!(files(&c.dir("a")) == a, "{from}: input run changed");
    }
}

/// A resumed run gives the same design at every step as the continuous run. Its files are
/// the same bytes, except that a query step at the start of the resumed run has a full
/// checkpoint where the continuous run has an alias.
#[test]
fn resume_from_every_step() {
    let c = Case::new();
    let flow = with_queries("");
    assert!(c.go("a", &flow, None, None).unwrap().ok);
    let a = files(&c.dir("a"));
    for from in ALL {
        let name = format!("b_{from}");
        let input = (from != "grow").then_some("a");
        let r = c.go(&name, &flow, Some(from), input).unwrap();
        assert!(r.ok, "{from}: {r:?}");
        let b = files(&c.dir(&name));
        assert_eq!(b.len(), r.steps.len(), "{from}");
        for (k, (step, _)) in r.steps.iter().enumerate() {
            let (full, alias) = (format!("{step}.sckpt"), format!("{step}.alias"));
            match (a.get(&full), b.get(&full), a.get(&alias), b.get(&alias)) {
                (Some(x), Some(y), None, None) | (None, None, Some(x), Some(y)) => {
                    assert!(x == y, "{from}: {step}");
                }
                (None, Some(_), Some(_), None) => {
                    // Only a query step at the start has a full checkpoint instead.
                    assert!(k == 0 && step.starts_with('q'), "{from}: {step}");
                    assert!(
                        same_design(&design(&c.dir("a"), step), &design(&c.dir(&name), step)),
                        "{from}: design of {step}"
                    );
                }
                other => panic!("{from}: {step}: {:?}", other.0.is_some()),
            }
            assert_eq!(
                events_of(&c.dir("a"), step),
                events_of(&c.dir(&name), step),
                "{from}: events of {step}"
            );
        }
        assert!(files(&c.dir("a")) == a, "{from}: input run changed");
    }
}

#[test]
fn resume_from_a_query_step_and_again_after_it() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    let a = files(&c.dir("a"));
    // `q1` is the first step of `b`; its input is in run `a`, so `b` holds the design.
    let r = c.go("b", &with_queries(""), Some("q1"), Some("a")).unwrap();
    assert!(r.ok, "{r:?}");
    let b = files(&c.dir("b"));
    assert!(b.contains_key("q1.sckpt"));
    assert!(!b.contains_key("q1.alias"));
    assert!(b["q2.alias"] == a["q2.alias"]);
    // A third run resumes after `q1` from the run `b`, which has no `grow`.
    let r = c
        .go("c", &with_queries(""), Some("shuffle"), Some("b"))
        .unwrap();
    assert!(r.ok, "{r:?}");
    assert!(files(&c.dir("c"))["shuffle.sckpt"] == a["shuffle.sckpt"]);
}

#[test]
fn changed_query_knob_refuses_resume_after_it() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    for (name, from) in [("x", "shuffle"), ("y", "tail")] {
        let e = c
            .go(name, &with_queries("tst.level = 5"), Some(from), Some("a"))
            .unwrap_err();
        assert_eq!(e.code().as_str(), "APP0602", "{from}");
        assert!(!c.dir(name).exists(), "{from}");
    }
}

#[test]
fn damaged_alias_is_an_error_not_a_panic() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    let alias = c.dir("a").join("checkpoints/q1.alias");
    let good = std::fs::read(&alias).unwrap();
    for bad in [
        Vec::new(),
        b"hash zz\n".to_vec(),
        vec![0xff; 5000],
        good[..good.len() / 2].to_vec(),
    ] {
        std::fs::write(&alias, &bad).unwrap();
        let e = c
            .go("b", &with_queries(""), Some("shuffle"), Some("a"))
            .unwrap_err();
        assert_eq!(e.code().as_str(), "APP0604", "{bad:?}");
        assert_eq!(e.step.as_deref(), Some("q1"));
        assert!(!c.dir("b").exists());
    }
}

#[test]
fn alias_source_deleted_is_app0601_naming_the_query_step() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    // `q2` is an alias of `shuffle`.
    std::fs::remove_file(c.dir("a").join("checkpoints/shuffle.sckpt")).unwrap();
    let e = c
        .go("b", &with_queries(""), Some("tail"), Some("a"))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0601");
    assert_eq!(e.step.as_deref(), Some("q2"));
    assert!(e.message.contains("`q2`"), "{}", e.message);
    assert!(
        e.message.contains("alias source `shuffle` is missing"),
        "{}",
        e.message
    );
    assert!(!c.dir("b").exists());
    let e = resolve_step(&c.dir("a"), &path_of("q2")).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0601");
    assert_eq!(e.step.as_deref(), Some("q2"));
}

#[test]
fn alias_source_replaced_is_app0602_naming_the_query_step() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    // Another checkpoint takes the place of the source of `q2`.
    let ckpt = c.dir("a").join("checkpoints");
    std::fs::copy(ckpt.join("grow.sckpt"), ckpt.join("shuffle.sckpt")).unwrap();
    let e = c
        .go("b", &with_queries(""), Some("tail"), Some("a"))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0602");
    assert_eq!(e.step.as_deref(), Some("q2"));
    assert!(e.message.contains("`q2`"), "{}", e.message);
    assert!(
        e.message.contains("alias source `shuffle`") && e.message.contains("has changed"),
        "{}",
        e.message
    );
    assert!(!c.dir("b").exists());
    let e = resolve_step(&c.dir("a"), &path_of("q2")).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0602");
    assert_eq!(e.step.as_deref(), Some("q2"));
}

#[test]
fn resolve_step_follows_an_alias() {
    let c = Case::new();
    assert!(c.go("a", &with_queries(""), None, None).unwrap().ok);
    let ckpt = c.dir("a").join("checkpoints");
    assert_eq!(
        resolve_step(&c.dir("a"), &path_of("q1")).unwrap(),
        ckpt.join("grow.sckpt")
    );
    assert_eq!(
        resolve_step(&c.dir("a"), &path_of("q2")).unwrap(),
        ckpt.join("shuffle.sckpt")
    );
    assert_eq!(
        resolve_step(&c.dir("a"), &path_of("tail")).unwrap(),
        ckpt.join("tail.sckpt")
    );
    let e = resolve_step(&c.dir("a"), &path_of("nope")).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0601");
    assert_eq!(e.step.as_deref(), Some("nope"));
    // A step opened through its alias is the design the next step started from.
    assert!(same_design(
        &design(&c.dir("a"), "q2"),
        &design(&c.dir("a"), "shuffle")
    ));
}

#[test]
fn query_that_changes_the_design_gets_a_full_checkpoint() {
    let c = Case::new();
    let flow = flow_of(&[GROW, ("sneak", "t.sneak", ""), SHUFFLE, TAIL]);
    let r = c.go("a", &flow, None, None).unwrap();
    assert!(r.ok, "{r:?}");
    assert_eq!(
        names(&c.dir("a")),
        ["grow.sckpt", "shuffle.sckpt", "sneak.sckpt", "tail.sckpt"]
    );
    assert_eq!(
        design(&c.dir("a"), "sneak").snapshot().design.insts.len(),
        101
    );
    let r = c.go("b", &flow, Some("shuffle"), Some("a")).unwrap();
    assert!(r.ok, "{r:?}");
    assert!(files(&c.dir("b"))["shuffle.sckpt"] == files(&c.dir("a"))["shuffle.sckpt"]);
}

#[test]
fn query_that_takes_ids_in_a_dropped_transaction_gets_a_full_checkpoint() {
    let c = Case::new();
    let flow = flow_of(&[GROW, ("intern", "t.intern", ""), SHUFFLE]);
    let r = c.go("a", &flow, None, None).unwrap();
    assert!(r.ok, "{r:?}");
    assert!(names(&c.dir("a")).contains(&"intern.sckpt".to_owned()));
    let r = c.go("b", &flow, Some("shuffle"), Some("a")).unwrap();
    assert!(r.ok, "{r:?}");
    assert!(files(&c.dir("b"))["shuffle.sckpt"] == files(&c.dir("a"))["shuffle.sckpt"]);
}

/// A tiny `.sclib` in `dir`.
fn tiny_sclib(dir: &Path) -> String {
    use sc_libbuild::{
        SyntheticKind, SyntheticKnobs, SyntheticMaster, SyntheticSource, build_synthetic,
    };
    let src = SyntheticSource {
        name: "tiny".to_owned(),
        site: (1.0, 1.0),
        masters: vec![SyntheticMaster {
            name: "A".to_owned(),
            size: (1.0, 1.0),
            kind: SyntheticKind::Movable,
            pins: Vec::new(),
        }],
    };
    let built = build_synthetic(&src, &[], &SyntheticKnobs::default(), "test").unwrap();
    let path = dir.join("tiny.sclib");
    std::fs::write(&path, built.bytes).unwrap();
    path.to_string_lossy().into_owned()
}

/// `set_libs` in a dropped transaction changes only the name count: the epoch, the
/// high-water marks and the database are the same.
#[test]
fn query_that_only_interns_a_name_gets_a_full_checkpoint() {
    let c = Case::new();
    let lib = tiny_sclib(c.root.path());
    let params = format!("params = {{ path = {lib:?} }}");
    let flow = flow_of(&[GROW, ("names", "t.intern_name", &params), SHUFFLE]);
    let r = c.go("a", &flow, None, None).unwrap();
    assert!(r.ok, "{r:?}");
    assert!(names(&c.dir("a")).contains(&"names.sckpt".to_owned()));
    // The checkpoint keeps the names: the corner and the path.
    let after = design(&c.dir("a"), "names");
    let before = design(&c.dir("a"), "grow");
    assert!(after.name_count() > before.name_count());
    assert_eq!(after.high_water(), before.high_water());
    let r = c.go("b", &flow, Some("shuffle"), Some("a")).unwrap();
    assert!(r.ok, "{r:?}");
    assert!(files(&c.dir("b"))["shuffle.sckpt"] == files(&c.dir("a"))["shuffle.sckpt"]);
}

#[test]
fn query_that_swaps_the_database_gets_a_full_checkpoint() {
    let c = Case::new();
    let flow = flow_of(&[("idle", "t.charge", ""), ("swap", "t.swap", "")]);
    let r = c.go("a", &flow, None, None).unwrap();
    assert!(r.ok, "{r:?}");
    assert_eq!(names(&c.dir("a")), ["idle.sckpt", "swap.sckpt"]);
}

/// A store that the test keeps a handle on after the session ran.
struct Shared(Arc<Mutex<CheckpointStore>>);

impl StepStore for Shared {
    fn save(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().save(step, hash, facts, db)
    }

    fn load(&self, step: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic> {
        self.0.lock().unwrap().load(step, hash)
    }

    fn alias(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        input: &StepPath,
        input_hash: CheckpointHash,
    ) -> Result<bool, Diagnostic> {
        self.0.lock().unwrap().alias(step, hash, input, input_hash)
    }
}

/// One session runs two flows into one store; the second changes whether the query step `q`
/// changes the design. The store must hold the right design for `q`, and never both a
/// checkpoint and an alias for it.
#[test]
fn rerun_in_one_store_replaces_the_alias_or_the_checkpoint() {
    let query = flow_of(&[GROW, ("q", "t.count", ""), SHUFFLE]);
    let mutating = flow_of(&[GROW, ("q", "t.sneak", ""), SHUFFLE]);
    for (first, second, insts, file) in [
        (&query, &mutating, 101, "q.sckpt"),
        (&mutating, &query, 100, "q.alias"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let run = RunDir::create(&dir.path().join("run")).unwrap();
        let reg = registry();
        let store = Arc::new(Mutex::new(CheckpointStore::new(
            &run,
            None,
            &common::build(),
            &sc_worker::Workers::default(),
            false,
        )));
        let mut s = Session::new(reg.clone(), common::build(), &sc_worker::Workers::default())
            .unwrap()
            .with_store(Box::new(Shared(store.clone())));
        for text in [first, second] {
            let flow = Flow::parse(text, "f.toml", &reg).unwrap();
            let r = s.run_flow(&flow, &opts(), &mut []).unwrap();
            assert!(r.ok, "{r:?}");
            // Never both files for one step.
            let on_disk = names(run.root());
            for step in ["grow", "q", "shuffle"] {
                let both = on_disk.contains(&format!("{step}.sckpt"))
                    && on_disk.contains(&format!("{step}.alias"));
                assert!(!both, "{step}: {on_disk:?}");
            }
        }
        assert!(names(run.root()).contains(&file.to_owned()));
        let flow = Flow::parse(second, "f.toml", &reg).unwrap();
        let p = sc_app::prepare::prepare(&reg, &flow, &opts()).unwrap();
        let q = flow
            .steps
            .iter()
            .position(|s| s.path.as_str() == "q")
            .unwrap();
        let hash = p.hashes.hashes[q].unwrap();
        let l = store.lock().unwrap().load(&path_of("q"), hash).unwrap();
        assert_eq!(l.db.snapshot().design.insts.len(), insts, "{file}");
    }
}

/// The flow of the measurement: 70 000 instances, five query steps, a shuffle of 3
/// iterations. With `command` set to `t.count_full` the same steps write full checkpoints.
fn measure_flow(command: &str) -> String {
    flow_of(&[
        ("grow", "t.grow", "params = { n = 70000 }"),
        ("q1", command, ""),
        ("q2", command, ""),
        ("q3", command, ""),
        ("shuffle", "t.shuffle", "params = { iters = 3 }"),
        ("q4", command, ""),
        ("q5", command, ""),
    ])
}

/// The measurement of `docs/site/src/content/docs/design/tools-and-ui/run-directory-and-resume.md`:
/// `cargo nextest run -p sc-app --test query_steps --run-ignored only --no-capture`.
/// Alias and full runs alternate, so both see the same load. It prints the best of N wall
/// times (the machine is shared, so the minimum is the least disturbed run), the bytes of
/// `checkpoints/` and the load average before and after.
#[test]
#[ignore = "a measurement, not a check"]
#[allow(
    clippy::disallowed_methods,
    reason = "the measurement reads the wall clock; it is not a check and is not run in CI"
)]
fn measure_alias_against_full_checkpoints() {
    const N: usize = 21;
    let load = || {
        std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let before = load();
    let mut best = [f64::MAX; 2];
    let mut all: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
    let mut bytes = [0u64; 2];
    let reg = registry();
    for _ in 0..N {
        for (k, command) in ["t.count", "t.count_full"].into_iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let flow = measure_flow(command);
            let t = std::time::Instant::now();
            execute(
                reg.clone(),
                Invocation {
                    flow: Flow::parse(&flow, "f.toml", &reg).unwrap(),
                    opts: opts(),
                    run_dir: Some(dir.path().join("r")),
                    input_run: None,
                    sarif: None,
                    terminal: None,
                    notes: Vec::new(),
                },
            )
            .unwrap();
            let s = t.elapsed().as_secs_f64();
            best[k] = best[k].min(s);
            all[k].push(s);
            bytes[k] = files(&dir.path().join("r"))
                .values()
                .map(|v| v.len() as u64)
                .sum();
        }
    }
    println!(
        "MEASURE n={N} instances=70000 queries=5 alias: bytes={} best_s={:.3} | full: bytes={} best_s={:.3} | loadavg before={before} after={}",
        bytes[0],
        best[0],
        bytes[1],
        best[1],
        load()
    );
    println!("MEASURE_RAW alias_s={:?}", all[0]);
    println!("MEASURE_RAW full_s={:?}", all[1]);
}
