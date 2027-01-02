//! The end of a step that runs a pipeline: an option that its pass did not read is `APP0123`.

use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues};
use craft_api::pipeline::{PassPlan, PipelinePlan};
use craft_kernel::Ctx;
use serde::Deserialize;

use super::run_parts;
use crate::flow::{Step, StepPath};
use crate::registry::Registry;

#[derive(Deserialize, schemars::JsonSchema)]
struct NoParams {}

/// A command that takes the knob values of its pass and reads `read` of them (or nothing).
struct OnePass {
    read: Option<&'static str>,
}

impl Command<Ctx> for OnePass {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.pass",
            "A test command with one pass.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let plan = ctx.env.pipeline_plan(&["p"]);
        let values = ctx.env.pass_knobs_of(&plan, "p");
        if let Some(name) = self.read {
            let _ = values.get(name);
        }
        Ok(())
    }
}

/// A command that notes whether the step's pipeline is set while it runs.
struct Probe;

static SAW_PLAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Command<Ctx> for Probe {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.probe",
            "A test hook.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        SAW_PLAN.fetch_or(
            ctx.env.pipeline.is_some(),
            std::sync::atomic::Ordering::SeqCst,
        );
        Ok(())
    }
}

fn step() -> Step {
    Step {
        path: StepPath::parse("s").unwrap(),
        command: "t.pass".to_owned(),
        params: serde_json::json!({}),
        knobs: toml::Table::new(),
        pipeline: Some("bit(p)".to_owned()),
        enabled: true,
        input: None,
        pre: Vec::new(),
        post: Vec::new(),
    }
}

fn ctx() -> Ctx {
    let mut ctx = Ctx::new(craft_db::Db::new());
    let mut knobs = KnobValues::new();
    knobs.insert("a.b".to_owned(), KnobValue::Int(1));
    knobs.insert("a.c".to_owned(), KnobValue::Int(1));
    ctx.env.knobs = knobs;
    ctx.env.pipeline = Some(Arc::new(PipelinePlan {
        passes: vec![PassPlan {
            name: "p".to_owned(),
            options: vec![("a.b".to_owned(), KnobValue::Int(2))],
            defaults: Vec::new(),
        }],
    }));
    ctx
}

fn run(read: Option<&'static str>) -> Result<(), Diagnostic> {
    let mut reg = Registry::new();
    reg.add(Box::new(OnePass { read }));
    let reg = reg.finish().unwrap();
    run_parts(&reg, &mut ctx(), &step()).map(|_| ())
}

#[test]
fn an_option_that_its_pass_did_not_read_fails_the_step_with_app0123() {
    let d = run(None).unwrap_err();
    assert_eq!(d.code().as_str(), "APP0123");
    assert!(
        d.message.contains("step `s`")
            && d.message.contains("pass `p`")
            && d.message.contains("knob `a.b`"),
        "{}",
        d.message
    );
    // Reading another knob does not count.
    assert_eq!(run(Some("a.c")).unwrap_err().code().as_str(), "APP0123");
}

#[test]
fn an_option_that_its_pass_read_passes() {
    run(Some("a.b")).unwrap();
}

#[test]
fn the_pass_sees_the_option_value_and_the_option_counts_as_given() {
    let mut ctx = ctx();
    let plan = (**ctx.env.pipeline.as_ref().unwrap()).clone();
    let v = ctx.env.pass_knobs_of(&plan, "p");
    assert_eq!(v.get("a.b"), Some(&KnobValue::Int(2)));
    assert!(v.is_given("a.b") && !v.is_given("a.c"));
    // Another pass, and the step's own values, are not touched by the option.
    assert_eq!(
        ctx.env.pass_knobs_of(&plan, "q").get("a.b"),
        Some(&KnobValue::Int(1))
    );
    assert_eq!(ctx.env.knobs.get("a.b"), Some(&KnobValue::Int(1)));
}

#[test]
fn the_hooks_of_a_step_do_not_see_its_pipeline_and_its_command_does() {
    let mut reg = Registry::new();
    reg.add(Box::new(OnePass { read: Some("a.b") }));
    reg.add(Box::new(Probe));
    let reg = reg.finish().unwrap();
    let mut s = step();
    let hook = || crate::flow::Hook::Command {
        command: "t.probe".to_owned(),
        params: serde_json::Map::new(),
    };
    s.pre = vec![hook()];
    s.post = vec![hook()];
    let mut c = ctx();
    SAW_PLAN.store(false, std::sync::atomic::Ordering::SeqCst);
    run_parts(&reg, &mut c, &s).unwrap();
    assert!(
        !SAW_PLAN.load(std::sync::atomic::Ordering::SeqCst),
        "a hook ran with the plan of the step (the flag is set when any hook saw it)"
    );
    // The command of the step read its option (no APP0123 above), so it saw the plan.
    assert!(
        c.env.pipeline.is_none(),
        "the plan is cleared after the command"
    );
}
