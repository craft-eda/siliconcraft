//! The language-neutral core of flow scripts, driven by a front end made of Rust calls.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::assert_is_empty,
    reason = "test code"
)]

use crate::common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{StreamLog, build, opts, registry, registry_with};
use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::{Diagnostic, Location};
use craft_api::event::StepStatus;
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::run::{Invocation, execute};
use sc_app::script::{
    Call, CallTable, FrontEnd, FrontEndInfo, LABEL, ParamType, Position, ScriptError,
    ScriptInvocation, ScriptLimits, ScriptReport, ScriptRun, Value, execute_script,
};
use sc_app::session::CancelHandle;
use sc_app::stream::StreamListener;
use schemars::JsonSchema;
use serde::Deserialize;

/// The test front end: a Rust closure that calls the core, with a stack of procedures and a
/// made-up position for each call (the call number as the byte range).
struct Rust<F>(F);

impl<F: FnMut(&mut Script<'_>) -> Result<(), ScriptError>> FrontEnd for Rust<F> {
    fn info(&self) -> FrontEndInfo {
        FrontEndInfo {
            name: "rust".to_owned(),
            version: "1".to_owned(),
        }
    }

    fn run(&mut self, mut run: ScriptRun) -> (ScriptRun, Result<(), ScriptError>) {
        let mut s = Script {
            run: &mut run,
            procs: Vec::new(),
            next: 0,
        };
        let result = (self.0)(&mut s);
        (run, result)
    }
}

/// What the front end has while a script runs.
struct Script<'r> {
    run: &'r mut ScriptRun,
    procs: Vec<String>,
    next: u32,
}

impl Script<'_> {
    fn at(&mut self) -> Position {
        self.next += 1;
        Position {
            file: "flow.test".to_owned(),
            start: self.next * 10,
            end: self.next * 10 + 5,
        }
    }

    fn call(&mut self, command: &str, args: &[(&str, Value)]) -> Result<Value, ScriptError> {
        self.call_with(command, args, &[])
    }

    /// A call with knobs of its own.
    fn call_with(
        &mut self,
        command: &str,
        args: &[(&str, Value)],
        knobs: &[(&str, Value)],
    ) -> Result<Value, ScriptError> {
        let at = self.at();
        let pairs = |l: &[(&str, Value)]| {
            l.iter()
                .map(|(n, v)| ((*n).to_owned(), v.clone()))
                .collect()
        };
        self.run.call(&Call {
            command,
            args: pairs(args),
            knobs: pairs(knobs),
            procs: &self.procs,
            at: Some(at),
        })
    }

    fn proc<T>(&mut self, name: &str, body: impl FnOnce(&mut Self) -> T) -> T {
        self.procs.push(name.to_owned());
        let out = body(self);
        self.procs.pop();
        out
    }
}

fn label(s: &str) -> (&'static str, Value) {
    (LABEL, Value::Str(s.to_owned()))
}

fn int(name: &'static str, n: i64) -> (&'static str, Value) {
    (name, Value::Int(n))
}

/// A script file in `dir` (the front end does not read it).
fn script_file(dir: &Path) -> PathBuf {
    let p = dir.join("flow.test");
    std::fs::write(&p, "a script of the test front end\n").unwrap();
    p
}

fn invocation(dir: &Path, run_dir: Option<PathBuf>) -> ScriptInvocation {
    ScriptInvocation {
        script: script_file(dir),
        libraries: Vec::new(),
        opts: opts(),
        run_dir,
        sarif: None,
        notes: Vec::new(),
        limits: ScriptLimits::default(),
    }
}

/// Runs `body` as a script with `reg`, with a run directory `run` under `dir` if given.
fn run_script(
    reg: Arc<Registry>,
    dir: &Path,
    run: Option<&str>,
    body: impl FnMut(&mut Script<'_>) -> Result<(), ScriptError>,
) -> ScriptReport {
    execute_script(
        reg,
        invocation(dir, run.map(|r| dir.join(r))),
        &mut Rust(body),
        Vec::new(),
        Vec::new(),
        CancelHandle::default(),
    )
    .unwrap()
}

fn statuses(r: &ScriptReport) -> Vec<(&str, StepStatus)> {
    r.report
        .steps
        .iter()
        .map(|(p, s)| (p.as_str(), *s))
        .collect()
}

fn lock_steps(run: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(run.join("config.lock")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["steps"].clone()
}

fn x_of(db: &craft_db::Db) -> Vec<i32> {
    let d = db.snapshot().design;
    (0..d.insts.len()).map(|i| *d.insts.x.get(i)).collect()
}

#[test]
fn every_registry_command_has_a_call_table_entry() {
    let reg = Registry::standard(&build()).unwrap();
    let table = CallTable::new(&reg);
    let mut n = 0;
    for cmd in reg.commands() {
        let id = cmd.meta().id;
        let entry = table.get(id).unwrap_or_else(|| panic!("no entry for {id}"));
        let schema = cmd.params_schema();
        let mut want: Vec<String> = schema["properties"]
            .as_object()
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default();
        want.sort();
        want.push(LABEL.to_owned());
        let got: Vec<String> = entry.params.iter().map(|p| p.name.clone()).collect();
        assert_eq!(got, want, "{id}");
        n += 1;
    }
    assert_eq!(table.entries().count(), n);
    assert!(n > 50, "{n}");
    let test = CallTable::new(&registry());
    let grow = test.get("t.grow").unwrap();
    let p = grow.param("n").unwrap();
    assert_eq!(p.ty, ParamType::Integer);
    assert!(p.required);
    assert_eq!(p.help, "The number of instances.");
    assert_eq!(grow.param(LABEL).unwrap().ty, ParamType::String);
    assert!(!grow.param(LABEL).unwrap().required);
}

#[derive(Deserialize, JsonSchema)]
struct LabelParams {
    /// A label of its own (a bool, so no string needs a class).
    label: bool,
}

/// A command that declares a parameter `label`.
struct Labelled;

impl Command<Ctx> for Labelled {
    type Params = LabelParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.labelled",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, _: &mut Ctx, p: LabelParams) -> Result<(), Diagnostic> {
        let _ = p.label;
        Ok(())
    }
}

#[test]
fn a_command_with_a_label_parameter_is_app0036() {
    let mut r = Registry::new();
    r.add(Box::new(Labelled));
    let e = r.finish().err().unwrap();
    assert_eq!(e.code().as_str(), "APP0036");
    assert!(
        e.message.contains("`t.labelled`") && e.message.contains("`label`"),
        "{}",
        e.message
    );
}

#[derive(Deserialize, JsonSchema)]
struct KnobsParams {
    /// Knobs of its own (a bool, so no string needs a class).
    knobs: bool,
}

/// A command that declares a parameter `knobs`.
struct Knobbed;

impl Command<Ctx> for Knobbed {
    type Params = KnobsParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.knobbed",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, _: &mut Ctx, p: KnobsParams) -> Result<(), Diagnostic> {
        let _ = p.knobs;
        Ok(())
    }
}

#[test]
fn a_command_with_a_knobs_parameter_is_app0060() {
    let mut r = Registry::new();
    r.add(Box::new(Knobbed));
    let e = r.finish().err().unwrap();
    assert_eq!(e.code().as_str(), "APP0060");
    assert!(
        e.message.contains("`t.knobbed`") && e.message.contains("`knobs`"),
        "{}",
        e.message
    );
}

/// A flow with a knob in its `[knobs]` table and knobs of its own steps.
const KNOB_FLOW: &str = r#"
[knobs]
chn.depth = 5

[[step]]
path = "grow"
command = "t.grow"
params = { n = 300 }

[[step]]
path = "level"
command = "t.level"
knobs = { tst.level = 7 }

[[step]]
path = "more"
command = "t.grow"
params = { n = 10 }
knobs = { chn.depth = 9 }
"#;

/// The script of `KNOB_FLOW`: `knob set` for the calls after it, knobs of one call.
fn same_knobs_as_flow(s: &mut Script<'_>) -> Result<(), ScriptError> {
    s.run.set_knob("chn.depth", &Value::Int(5), None)?;
    assert_eq!(s.run.knob("chn.depth", None)?, Value::Int(5));
    s.call("t.grow", &[int("n", 300), label("grow")])?;
    s.call_with(
        "t.level",
        &[label("level")],
        &[("tst.level", Value::Int(7))],
    )?;
    // The knob of one call is not set for the next.
    assert_eq!(s.run.knob("tst.level", None)?, Value::Int(1));
    s.call_with(
        "t.grow",
        &[int("n", 10), label("more")],
        &[("chn.depth", Value::Int(9))],
    )?;
    Ok(())
}

#[test]
fn script_knobs_give_the_hashes_of_the_same_toml_flow() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry();
    let flow = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(KNOB_FLOW, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(dir.path().join("toml")),
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    assert!(flow.ok);
    let r = run_script(reg.clone(), dir.path(), Some("script"), same_knobs_as_flow);
    assert_eq!(r.error, None);
    assert_eq!(r.report, flow);
    let lock = lock_steps(&dir.path().join("toml"));
    assert_eq!(lock, lock_steps(&dir.path().join("script")));
    assert_eq!(lock["grow"]["knobs"]["chn.depth"], 5, "{lock}");
    assert_eq!(lock["level"]["knobs"]["tst.level"], 7, "{lock}");
    assert_eq!(lock["more"]["knobs"]["chn.depth"], 9, "{lock}");
    // Without the knobs the hashes differ.
    let plain = run_script(reg, dir.path(), Some("plain"), |s| {
        s.call("t.grow", &[int("n", 300), label("grow")])?;
        Ok(())
    });
    assert_eq!(plain.error, None);
    assert_ne!(
        lock_steps(&dir.path().join("plain"))["grow"]["hash"],
        lock["grow"]["hash"]
    );
}

#[test]
fn a_bad_knob_of_a_script_gives_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_script(registry(), dir.path(), Some("r"), |s| {
        let code = |r: Result<_, ScriptError>| r.unwrap_err().code().to_owned();
        let e = s.run.set_knob("no.such", &Value::Int(1), None).unwrap_err();
        assert_eq!(e.code(), "APP1326");
        assert!(e.diagnostic().message.contains("`no.such`"));
        let e = s
            .run
            .set_knob("run.threads", &Value::Int(2), None)
            .unwrap_err();
        assert_eq!(e.code(), "APP1327");
        assert!(e.diagnostic().message.contains("`run.threads`"));
        assert_eq!(
            code(s.run.set_knob("chn.depth", &Value::Int(500), None)),
            "API0004"
        );
        assert_eq!(
            code(
                s.run
                    .set_knob("chn.depth", &Value::List(vec![Value::Int(1)]), None)
            ),
            "APP0203"
        );
        // The knobs of a call are a step table of a flow, with its codes.
        let grow = [int("n", 1)];
        for (knob, value, want) in [
            ("no.such", Value::Int(1), "APP0201"),
            ("run.threads", Value::Int(2), "APP0205"),
            ("tst.level", Value::Int(2), "APP0206"),
            ("chn.depth", Value::Str("deep".into()), "API0004"),
        ] {
            let e = s.call_with("t.grow", &grow, &[(knob, value)]).unwrap_err();
            assert_eq!(e.code(), want, "{knob}");
            assert!(e.diagnostic().message.contains(knob), "{knob}");
        }
        let e = s
            .call_with(
                "t.grow",
                &grow,
                &[("chn.depth", Value::Int(2)), ("chn.depth", Value::Int(3))],
            )
            .unwrap_err();
        assert_eq!(e.code(), "APP0204");
        Ok(())
    });
    assert_eq!(r.error, None);
    assert!(r.report.steps.is_empty());
}

const FLOW: &str = r#"
[[step]]
path = "grow"
command = "t.grow"
params = { n = 300 }

[[step]]
path = "shuffle"
command = "t.shuffle"
params = { iters = 2 }
"#;

fn same_as_flow(s: &mut Script<'_>) -> Result<(), ScriptError> {
    let n = s.call("t.grow", &[int("n", 300), label("grow")])?;
    assert_eq!(n, Value::Int(300));
    s.call("t.shuffle", &[int("iters", 2), label("shuffle")])?;
    Ok(())
}

#[test]
fn a_script_gives_the_hashes_and_outputs_of_the_same_toml_flow() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry();
    let flow = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(FLOW, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(dir.path().join("toml")),
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    assert!(flow.ok);
    let script = run_script(reg.clone(), dir.path(), Some("script"), same_as_flow);
    assert_eq!(script.error, None);
    assert_eq!(script.report, flow);
    let (a, b) = (
        lock_steps(&dir.path().join("toml")),
        lock_steps(&dir.path().join("script")),
    );
    assert_eq!(a, b);
    assert_eq!(a.as_object().unwrap().len(), 2);
    // The script run records its file, its digest and its front end.
    let rec: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join("script/script.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(rec["front_end"]["name"], "rust");
    assert_eq!(
        rec["script"]["digest"],
        blake3::hash(b"a script of the test front end\n")
            .to_hex()
            .to_string()
    );
    // The same script gives the same record again.
    let again = run_script(reg, dir.path(), Some("again"), same_as_flow);
    assert_eq!(again.report, script.report);
    assert_eq!(
        std::fs::read(dir.path().join("script/events.jsonl")).unwrap(),
        std::fs::read(dir.path().join("again/events.jsonl")).unwrap()
    );
}

#[test]
fn the_design_hash_and_the_design_equal_the_flow() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry();
    let mut hash = None;
    let mut xs = Vec::new();
    run_script(reg.clone(), dir.path(), Some("s"), |s| {
        same_as_flow(s)?;
        hash = s.run.design_hash();
        xs = x_of(s.run.db());
        Ok(())
    });
    execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(FLOW, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(dir.path().join("toml")),
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    let lock = lock_steps(&dir.path().join("toml"));
    assert_eq!(hash.as_deref(), lock["shuffle"]["hash"].as_str());
    assert_eq!(xs.len(), 300);
}

#[test]
fn default_and_label_paths_with_a_loop_and_nested_procedures() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_script(registry(), dir.path(), None, |s| {
        s.call("t.grow", &[int("n", 1)])?;
        s.call("t.grow", &[int("n", 1)])?;
        s.proc("repair", |s| {
            for _ in 0..3 {
                s.call("t.shuffle", &[int("iters", 1)])?;
            }
            s.proc("inner", |s| s.call("t.warn", &[label("check")]))?;
            s.call("t.warn", &[label("check")])
        })?;
        s.call("t.warn", &[label("t.grow_3")])
            .map(drop)
            .unwrap_err();
        s.call("t.warn", &[label("check")])?;
        s.call("t.grow", &[int("n", 1)])?;
        Ok(())
    });
    assert_eq!(r.error, None);
    let names: Vec<&str> = statuses(&r).iter().map(|(p, _)| *p).collect();
    assert_eq!(
        names,
        [
            "t.grow",
            "t.grow_2",
            "repair.t.shuffle",
            "repair.t.shuffle_2",
            "repair.t.shuffle_3",
            "repair.inner.check",
            "repair.check",
            "check",
            "t.grow_3",
        ]
    );
}

#[test]
fn a_bad_label_or_procedure_name_is_app1308() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_script(registry(), dir.path(), None, |s| {
        let e = s.proc("Repair", |s| s.call("t.warn", &[])).unwrap_err();
        assert_eq!(e.code(), "APP1308");
        s.call("t.warn", &[label("a.b")])?;
        Ok(())
    });
    assert_eq!(r.error.unwrap().code(), "APP1308");
    assert!(r.report.steps.is_empty());
}

fn span(e: &ScriptError) -> Option<(String, u64, u64)> {
    e.diagnostic().locations.iter().find_map(|l| match l {
        Location::Span { file, start, end } => Some((file.clone(), *start, *end)),
        Location::Object { .. } => None,
    })
}

#[test]
fn a_wrong_call_gives_its_code_at_the_position() {
    let dir = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    let r = run_script(registry(), dir.path(), None, |s| {
        let cases: Vec<(&str, Vec<(&str, Value)>)> = vec![
            ("t.nope", vec![]),
            ("t.grow", vec![int("n", 1), int("m", 2)]),
            ("t.grow", vec![("n", Value::Str("3".into()))]),
            ("t.grow", vec![("n", Value::float(1.5))]),
            ("t.grow", vec![]),
            ("t.grow", vec![int("n", 1), int("n", 2)]),
            ("t.grow", vec![int("n", -1)]),
            ("t.grow", vec![int("n", 1), (LABEL, Value::Int(1))]),
        ];
        for (command, args) in cases {
            let e = s.call(command, &args).unwrap_err();
            seen.push((
                e.code().to_owned(),
                span(&e),
                e.diagnostic().message.clone(),
            ));
        }
        Ok(())
    });
    assert_eq!(r.error, None);
    assert!(r.report.steps.is_empty(), "{:?}", r.report.steps);
    let codes: Vec<&str> = seen.iter().map(|(c, _, _)| c.as_str()).collect();
    assert_eq!(
        codes,
        [
            "APP1303", "APP1304", "APP1305", "APP1305", "APP1306", "APP1307", "API0001", "APP1305"
        ]
    );
    for (k, (_, at, _)) in seen.iter().enumerate() {
        let k = k as u64 + 1;
        assert_eq!(*at, Some(("flow.test".to_owned(), k * 10, k * 10 + 5)));
    }
    assert!(seen[1].2.contains("`m`"), "{}", seen[1].2);
    assert!(
        seen[2].2.contains("`n`") && seen[2].2.contains("an integer"),
        "{}",
        seen[2].2
    );
    assert!(seen[4].2.contains("`n`"), "{}", seen[4].2);
}

#[test]
fn a_failing_command_stops_the_script_with_its_code_and_step_path() {
    let dir = tempfile::tempdir().unwrap();
    let mut after = 0;
    let r = run_script(registry(), dir.path(), Some("r"), |s| {
        s.call("t.grow", &[int("n", 4), label("grow")])?;
        s.proc("fix", |s| s.call("t.panic", &[label("boom")]))?;
        after += 1;
        Ok(())
    });
    assert_eq!(after, 0);
    let e = r.error.clone().unwrap();
    assert_eq!(e.code(), "KRN0004");
    assert_eq!(e.step(), Some("fix.boom"));
    assert_eq!(span(&e), Some(("flow.test".to_owned(), 20, 25)));
    assert_eq!(
        statuses(&r),
        [("grow", StepStatus::Ok), ("fix.boom", StepStatus::Failed)]
    );
    assert!(!r.report.ok);
    // The record has the error once, in its step, with the position.
    let events = std::fs::read_to_string(dir.path().join("r/events.jsonl")).unwrap();
    assert_eq!(events.matches("KRN0004").count(), 1, "{events}");
    assert!(events.contains("flow.test"), "{events}");
}

#[test]
fn a_caught_failure_leaves_the_design_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_script(registry(), dir.path(), None, |s| {
        s.call("t.grow", &[int("n", 4)])?;
        let (hash, insts) = (
            s.run.design_hash(),
            s.run.db().snapshot().design.insts.len(),
        );
        let e = s.call("t.panic", &[]).unwrap_err();
        assert_eq!(e.step(), Some("t.panic"));
        assert_eq!(s.run.design_hash(), hash);
        assert_eq!(s.run.db().snapshot().design.insts.len(), insts);
        s.call("t.shuffle", &[int("iters", 1)])?;
        Ok(())
    });
    assert_eq!(r.error, None);
    assert_eq!(
        statuses(&r),
        [
            ("t.grow", StepStatus::Ok),
            ("t.panic", StepStatus::Failed),
            ("t.shuffle", StepStatus::Ok)
        ]
    );
}

#[test]
fn save_then_load_in_a_new_run_continues_with_the_same_design_hash() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry();
    let mut file = String::new();
    let mut want = (None, Vec::new());
    run_script(reg.clone(), dir.path(), Some("a"), |s| {
        s.call("t.grow", &[int("n", 50), label("grow")])?;
        s.call("t.shuffle", &[int("iters", 1), label("s1")])?;
        let Value::Str(f) = s.run.checkpoint_save("mid", None)? else {
            panic!("no path")
        };
        file = f;
        s.call("t.shuffle", &[int("iters", 2), label("s2")])?;
        want = (s.run.design_hash(), x_of(s.run.db()));
        Ok(())
    });
    assert!(Path::new(&file).starts_with(dir.path().join("a/checkpoints")));
    let mut got = (None, Vec::new());
    let r = run_script(reg, dir.path(), Some("b"), |s| {
        s.run.checkpoint_load(Path::new(&file), None)?;
        s.call("t.shuffle", &[int("iters", 2), label("s2")])?;
        got = (s.run.design_hash(), x_of(s.run.db()));
        Ok(())
    });
    assert_eq!(r.error, None);
    assert!(want.0.is_some());
    assert_eq!(got, want);
    let e = run_script(registry(), dir.path(), None, |s| {
        s.run.checkpoint_save("Mid", None).map(drop)
    })
    .error
    .unwrap();
    assert_eq!(e.code(), "APP1315");
}

#[test]
fn the_call_limit_is_app1309() {
    let dir = tempfile::tempdir().unwrap();
    let mut inv = invocation(dir.path(), None);
    inv.limits = ScriptLimits { max_calls: 2 };
    let r = execute_script(
        registry(),
        inv,
        &mut Rust(|s: &mut Script<'_>| {
            loop {
                s.call("t.warn", &[])?;
            }
        }),
        Vec::new(),
        Vec::new(),
        CancelHandle::default(),
    )
    .unwrap();
    let e = r.error.unwrap();
    assert_eq!(e.code(), "APP1309");
    assert!(
        e.diagnostic().message.contains('2'),
        "{}",
        e.diagnostic().message
    );
    assert_eq!(r.report.steps.len(), 2);
}

#[test]
fn knobs_sourcing_and_flow_options() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("lib");
    std::fs::create_dir(&lib).unwrap();
    std::fs::write(lib.join("util.test"), "util").unwrap();
    std::fs::write(lib.join("inner.test"), "inner").unwrap();
    std::fs::write(dir.path().join("near.test"), "near").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("far.test"), "far").unwrap();
    let mut inv = invocation(dir.path(), Some(dir.path().join("r")));
    inv.opts.set = vec![("run.seed".to_owned(), craft_api::knob::KnobValue::Int(7))];
    inv.libraries = vec![lib.clone()];
    let r = execute_script(
        registry(),
        inv,
        &mut Rust(|s: &mut Script<'_>| {
            assert_eq!(s.run.knob("run.seed", None)?, Value::Int(7));
            assert_eq!(s.run.knob("no.such", None).unwrap_err().code(), "APP1310");
            assert_eq!(s.run.source(Path::new("near.test"), None, None)?.0, "near");
            let (util, from) = s.run.source(&lib.join("util.test"), None, None)?;
            assert_eq!(util, "util");
            // A relative path is relative to the file that sources it.
            let (inner, _) = s.run.source(Path::new("inner.test"), Some(&from), None)?;
            assert_eq!(inner, "inner");
            let e = s
                .run
                .source(Path::new("inner.test"), None, None)
                .unwrap_err();
            assert_eq!(e.code(), "IO0002");
            let (near, _) = s.run.source(Path::new("../near.test"), Some(&from), None)?;
            assert_eq!(near, "near");
            let e = s
                .run
                .source(&outside.path().join("far.test"), None, None)
                .unwrap_err();
            assert_eq!(e.code(), "APP1311");
            s.run.print("hello")?;
            Ok(())
        }),
        Vec::new(),
        Vec::new(),
        CancelHandle::default(),
    )
    .unwrap();
    assert_eq!(r.error, None);
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("r/script.json")).unwrap())
            .unwrap();
    let sourced: Vec<&str> = rec["sourced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(sourced.len(), 4);
    assert_eq!(sourced[0], "near.test");
    let events = std::fs::read_to_string(dir.path().join("r/events.jsonl")).unwrap();
    assert!(
        events.contains("APP1316") && events.contains("hello"),
        "{events}"
    );
    let mut inv = invocation(dir.path(), None);
    inv.opts.from = Some("grow".to_owned());
    let e = ScriptRun::open(
        registry(),
        inv,
        FrontEndInfo {
            name: "rust".to_owned(),
            version: "1".to_owned(),
        },
        Vec::new(),
        Vec::new(),
        CancelHandle::default(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "APP1302");
}

/// The parameters of `t.phased`.
#[derive(Deserialize, JsonSchema)]
struct NoParams {}

/// Opens the phase `a` and in it the phase `b`.
struct Phased;

impl Command<Ctx> for Phased {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.phased",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
        .with_phases(&["a", "b"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let _a = ctx.env.live.phase("a");
        let _b = ctx.env.live.phase("b");
        Ok(())
    }
}

#[test]
fn a_script_call_has_the_phases_of_the_same_flow_step() {
    let reg = registry_with(|r| r.add(Box::new(Phased)));
    let dir = tempfile::tempdir().unwrap();
    let flow_log = Arc::new(StreamLog::default());
    let (mut session, mut run) = sc_app::run::open_execution(
        reg.clone(),
        Invocation {
            flow: Flow::parse(
                "[[step]]\npath = \"fix.ph\"\ncommand = \"t.phased\"\n",
                "f.toml",
                &reg,
            )
            .unwrap(),
            opts: opts(),
            run_dir: None,
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
        Vec::new(),
        Some(flow_log.clone() as Arc<dyn StreamListener>),
        CancelHandle::default(),
    )
    .unwrap();
    let p = run.take_checked().unwrap();
    let flow = Flow::parse(
        "[[step]]\npath = \"fix.ph\"\ncommand = \"t.phased\"\n",
        "f.toml",
        &reg,
    )
    .unwrap();
    assert!(
        session
            .run_in_prepared(&mut run, &flow, &p, &opts())
            .unwrap()
            .ok
    );
    run.finish().unwrap();
    let script_log = Arc::new(StreamLog::default());
    let r = execute_script(
        reg,
        invocation(dir.path(), None),
        &mut Rust(|s: &mut Script<'_>| {
            s.proc("fix", |s| s.call("t.phased", &[label("ph")]))?;
            Ok(())
        }),
        Vec::new(),
        vec![script_log.clone() as Arc<dyn StreamListener>],
        CancelHandle::default(),
    )
    .unwrap();
    assert_eq!(r.error, None);
    let marks = flow_log.marks("fix.ph");
    assert_eq!(marks, ["+a", "+a/b", "-a/b", "-a"]);
    assert_eq!(script_log.marks("fix.ph"), marks);
}

#[test]
fn a_cancel_stops_a_script_that_catches_every_error() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelHandle::default();
    let mut caught = 0;
    let r = execute_script(
        registry(),
        invocation(dir.path(), None),
        &mut Rust(|s: &mut Script<'_>| {
            let mut ok = 0;
            loop {
                match s.call("t.warn", &[]) {
                    Ok(_) => {
                        ok += 1;
                        if ok == 3 {
                            cancel.request();
                        }
                    }
                    Err(e) if e.fatal() => return Err(e),
                    Err(_) => caught += 1,
                }
            }
        }),
        Vec::new(),
        Vec::new(),
        cancel.clone(),
    )
    .unwrap();
    let e = r.error.unwrap();
    assert_eq!(e.code(), "APP1317");
    assert!(e.fatal());
    assert_eq!(span(&e), Some(("flow.test".to_owned(), 40, 45)));
    assert_eq!(caught, 0);
    assert_eq!(r.report.steps.len(), 3);
}

#[test]
fn check_cancel_sees_a_cancel_without_a_call() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelHandle::default();
    let mut spins = 0u32;
    let r = execute_script(
        registry(),
        invocation(dir.path(), None),
        &mut Rust(|s: &mut Script<'_>| {
            // A loop of the language that calls no command.
            loop {
                let at = s.at();
                s.run.check_cancel(Some(&at))?;
                spins += 1;
                if spins == 5 {
                    cancel.request();
                }
            }
        }),
        Vec::new(),
        Vec::new(),
        cancel.clone(),
    )
    .unwrap();
    let e = r.error.unwrap();
    assert_eq!(e.code(), "APP1317");
    assert!(e.fatal());
    assert_eq!(span(&e), Some(("flow.test".to_owned(), 60, 65)));
    assert_eq!(spins, 5);
    assert!(r.report.steps.is_empty());
}

#[test]
fn a_caught_and_raised_error_is_recorded_once() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_script(registry(), dir.path(), Some("r"), |s| {
        let kept = s.call("t.panic", &[label("boom")]).unwrap_err();
        assert!(!kept.fatal());
        s.call("t.grow", &[int("n", 2)])?;
        // The front end carries the diagnostic through its own error type and raises it.
        Err(ScriptError::front_end(kept.diagnostic().clone()))
    });
    assert_eq!(r.error.unwrap().code(), "KRN0004");
    let events = std::fs::read_to_string(dir.path().join("r/events.jsonl")).unwrap();
    assert_eq!(events.matches("KRN0004").count(), 1, "{events}");
    // An error the core refused is recorded once, at the end.
    let r = run_script(registry(), dir.path(), Some("q"), |s| {
        s.call("t.nope", &[]).map(drop)
    });
    assert_eq!(r.error.unwrap().code(), "APP1303");
    let events = std::fs::read_to_string(dir.path().join("q/events.jsonl")).unwrap();
    assert_eq!(events.matches("APP1303").count(), 1, "{events}");
}

/// A sink that refuses the events of the step `w`.
struct Refuse;

impl sc_app::sink::Sink for Refuse {
    fn events(&mut self, e: &[craft_api::event::Event]) -> Result<(), Diagnostic> {
        if e.iter().any(|x| x.step == "w") {
            return Err(Diagnostic::new(craft_format::IO0002, "the disk is full"));
        }
        Ok(())
    }

    fn metrics(&mut self, _: &[craft_api::event::Metric]) -> Result<(), Diagnostic> {
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        Ok(())
    }
}

#[test]
fn a_sink_error_after_a_call_keeps_the_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut hashes = Vec::new();
    let r = execute_script(
        registry(),
        invocation(dir.path(), Some(dir.path().join("r"))),
        &mut Rust(|s: &mut Script<'_>| {
            s.call("t.grow", &[int("n", 2), label("g")])?;
            hashes.push(s.run.design_hash());
            let e = s.call("t.grow", &[int("n", 3), label("w")]).unwrap_err();
            hashes.push(s.run.design_hash());
            Err(e)
        }),
        vec![Box::new(Refuse)],
        Vec::new(),
        CancelHandle::default(),
    )
    .unwrap();
    let e = r.error.clone().unwrap();
    assert_eq!(e.code(), "IO0002");
    assert_eq!(statuses(&r), [("g", StepStatus::Ok), ("w", StepStatus::Ok)]);
    assert_eq!(r.report.outputs.len(), 2);
    assert_ne!(hashes[0], hashes[1]);
    let lock = lock_steps(&dir.path().join("r"));
    assert_eq!(lock["w"]["hash"].as_str(), hashes[1].as_deref());
}

/// The parameters of `t.num`.
#[derive(Deserialize, JsonSchema)]
struct NumParams {
    /// A number.
    x: f64,
    /// A map of counts.
    m: Option<std::collections::BTreeMap<String, u32>>,
}

/// Takes a number and a map.
struct Num;

impl Command<Ctx> for Num {
    type Params = NumParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.num",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, _: &mut Ctx, p: NumParams) -> Result<(), Diagnostic> {
        let _ = (p.x, p.m);
        Ok(())
    }
}

#[test]
fn a_bad_parameter_has_the_code_of_the_flow_and_a_clear_message() {
    let reg = registry_with(|r| r.add(Box::new(Num)));
    let dir = tempfile::tempdir().unwrap();
    let flow = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(
                "[[step]]\npath = \"g\"\ncommand = \"t.grow\"\nparams = { n = -1 }\n",
                "f.toml",
                &reg,
            )
            .unwrap(),
            opts: opts(),
            run_dir: Some(dir.path().join("toml")),
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    assert!(!flow.ok);
    let events = std::fs::read_to_string(dir.path().join("toml/events.jsonl")).unwrap();
    assert!(events.contains("API0001"), "{events}");
    let mut seen = Vec::new();
    let r = run_script(reg, dir.path(), None, |s| {
        for (command, args) in [
            ("t.grow", vec![int("n", -1)]),
            ("t.num", vec![("x", Value::float(f64::NAN))]),
            (
                "t.num",
                vec![
                    ("x", Value::float(1.0)),
                    (
                        "m",
                        Value::Map(vec![
                            ("a".to_owned(), Value::Int(1)),
                            ("a".to_owned(), Value::Int(2)),
                        ]),
                    ),
                ],
            ),
        ] {
            let e = s.call(command, &args).unwrap_err();
            seen.push((e.code().to_owned(), e.diagnostic().message.clone()));
        }
        s.call("t.num", &[("x", Value::Int(2))])?;
        Ok(())
    });
    assert_eq!(r.error, None);
    assert_eq!(seen[0].0, "API0001");
    assert_eq!(seen[1].0, "APP1305");
    assert!(
        seen[1].1.contains("`x`") && seen[1].1.contains("not finite"),
        "{}",
        seen[1].1
    );
    assert_eq!(seen[2].0, "APP1305");
    assert!(
        seen[2].1.contains("`m`") && seen[2].1.contains("`a` twice"),
        "{}",
        seen[2].1
    );
}

/// A command named like a function of the script core.
struct Save;

impl Command<Ctx> for Save {
    type Params = NumParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "checkpoint.save",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, _: &mut Ctx, _: NumParams) -> Result<(), Diagnostic> {
        Ok(())
    }
}

#[test]
fn a_command_named_like_a_core_function_is_app0037() {
    let mut r = Registry::new();
    r.add(Box::new(Save));
    let e = r.finish().err().unwrap();
    assert_eq!(e.code().as_str(), "APP0037");
    assert!(e.message.contains("`checkpoint.save`"), "{}", e.message);
}

/// A command that is cancelled while it runs and ends well all the same, as `route.detailed`
/// does with its best state.
struct CancelsInside(CancelHandle);

impl Command<Ctx> for CancelsInside {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.cancels",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        self.0.request();
        Ok(())
    }
}

#[test]
fn a_script_cancelled_in_a_step_that_ends_well_leaves_the_design_in_the_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelHandle::default();
    let c = cancel.clone();
    let reg = registry_with(move |r| r.add(Box::new(CancelsInside(c))));
    let mut want = Vec::new();
    let r = execute_script(
        reg,
        invocation(dir.path(), Some(dir.path().join("a"))),
        &mut Rust(|s: &mut Script<'_>| {
            s.call("t.grow", &[int("n", 50), label("grow")])?;
            s.call("t.cancels", &[])?;
            want = x_of(s.run.db());
            // The script goes on and meets the cancel.
            s.call("t.grow", &[int("n", 1)])?;
            Ok(())
        }),
        Vec::new(),
        Vec::new(),
        cancel,
    )
    .unwrap();
    assert_eq!(r.error.unwrap().code(), "APP1317");
    let file = dir.path().join("a/checkpoints/t.cancels.sckpt");
    assert!(file.exists(), "no checkpoint of the cancelled step");
    let events = std::fs::read_to_string(dir.path().join("a/events.jsonl")).unwrap();
    assert!(events.contains("APP1334"), "{events}");
    assert!(
        events.contains("`t.cancels.sckpt` in the folder `checkpoints`"),
        "{events}"
    );
    // It loads and holds the design the step ended with.
    let mut got = Vec::new();
    let r = run_script(registry(), dir.path(), Some("b"), |s| {
        s.run.checkpoint_load(&file, None)?;
        got = x_of(s.run.db());
        Ok(())
    });
    assert_eq!(r.error, None);
    assert_eq!(got.len(), 50);
    assert_eq!(got, want);
    // A run that is not cancelled writes no checkpoint of its steps.
    run_script(registry(), dir.path(), Some("c"), |s| {
        s.call("t.grow", &[int("n", 5), label("grow")]).map(drop)
    });
    let saved = std::fs::read_dir(dir.path().join("c/checkpoints")).map_or(0, Iterator::count);
    assert_eq!(saved, 0);
}
