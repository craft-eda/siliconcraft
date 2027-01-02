//! One checked step: a flow step and the same command run interactively open the same step
//! span, record the same phases and give the same output.
//!
//! The subscriber is global (the pool threads of the run must see it), so this file is its
//! own test binary with one test, and no other test of the crate shares its process.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

#[path = "it/common/mod.rs"]
mod common;

use std::sync::{Arc, Mutex};

use common::{build, flow_of, opts, registry_with};
use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use sc_app::flow::Flow;
use sc_app::phases::{PhaseLayer, Recorder};
use sc_app::session::{InteractiveDisposition, Session, SessionHistoryPolicy};
use schemars::JsonSchema;
use serde::Deserialize;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;

#[derive(Deserialize, JsonSchema)]
struct NoParams {}

/// Opens two phases and returns a value.
struct Staged;

impl Command<Ctx> for Staged {
    type Params = NoParams;
    type Output = u32;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.staged",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
        .with_phases(&["load", "solve"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<u32, Diagnostic> {
        drop(ctx.env.live.phase("load"));
        let _p = ctx.env.live.phase("solve");
        Ok(7)
    }
}

/// The `path` field of every `step` span, in open order.
#[derive(Clone, Default)]
struct StepSpans(Arc<Mutex<Vec<String>>>);

struct PathOf(Option<String>);

impl Visit for PathOf {
    fn record_str(&mut self, f: &Field, v: &str) {
        if f.name() == "path" {
            self.0 = Some(v.to_owned());
        }
    }

    // The step span of `Live::for_step` records `path` with `%`, so it comes as a debug value.
    fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
        if f.name() == "path" {
            self.0 = Some(format!("{v:?}"));
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for StepSpans {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: Context<'_, S>,
    ) {
        if attrs.metadata().name() == "step" {
            let mut v = PathOf(None);
            attrs.record(&mut v);
            self.0.lock().unwrap().push(v.0.unwrap_or_default());
        }
    }
}

#[test]
fn a_flow_step_and_an_interactive_command_run_the_same_checked_step() {
    let rec = Recorder::new(None);
    let spans = StepSpans::default();
    tracing_subscriber::registry()
        .with(PhaseLayer::new(Arc::clone(&rec)))
        .with(spans.clone())
        .try_init()
        .unwrap();
    let reg = registry_with(|r| {
        r.add(Box::new(Staged));
    });
    let flow = Flow::parse(&flow_of(&[("s1", "t.staged", "")]), "f.toml", &reg).unwrap();

    rec.start();
    let mut s = Session::new(Arc::clone(&reg), build(), &craft_worker::Workers::default()).unwrap();
    let report = s.run_flow(&flow, &opts(), &mut []).unwrap();
    assert!(report.ok, "{:?}", report.steps);
    let flow_phases = rec.finish().phases;
    let flow_spans = std::mem::take(&mut *spans.0.lock().unwrap());

    rec.start();
    let mut s = Session::new(reg, build(), &craft_worker::Workers::default()).unwrap();
    s.enable_interactive(SessionHistoryPolicy::new(4).unwrap())
        .unwrap();
    let key = s.canonical_command_key().unwrap();
    let r = s
        .run_interactive(key, flow.steps[0].clone(), &opts(), &mut [])
        .unwrap();
    assert_eq!(r.disposition, InteractiveDisposition::Accepted);
    let live_phases = rec.finish().phases;
    let live_spans = std::mem::take(&mut *spans.0.lock().unwrap());

    assert_eq!(flow_spans, ["s1"]);
    assert_eq!(live_spans, flow_spans);
    let names = |rows: &[sc_app::phases::PhaseRow]| -> Vec<(String, String, u64)> {
        rows.iter()
            .map(|p| (p.step.clone(), p.path.clone(), p.calls))
            .collect()
    };
    assert_eq!(
        names(&flow_phases),
        [
            ("s1".into(), "load".into(), 1),
            ("s1".into(), "solve".into(), 1)
        ]
    );
    assert_eq!(names(&live_phases), names(&flow_phases));
    assert_eq!(report.outputs, [("s1".to_owned(), serde_json::json!(7))]);
    assert_eq!(r.output, Some(serde_json::json!(7)));
}
