//! The trace channel through a session: the global subscriber sees the step and phase spans.
//!
//! The subscriber is global, so this file is its own test binary with one test, and no other
//! test of the crate shares its process.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

#[path = "it/common/mod.rs"]
mod common;

use common::{build, flow_of, opts, registry_with};
use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::MemorySink;
use schemars::JsonSchema;
use serde::Deserialize;

/// The parameters of the test command.
#[derive(Deserialize, JsonSchema)]
struct NoParams {}

/// Opens the phase `solve` and writes debug lines of two targets.
struct Traced;

impl Command<Ctx> for Traced {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.traced",
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
        .with_phases(&["solve"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        tracing::debug!(target: "tracetest", "before the phase");
        let _p = ctx.env.live.phase("solve");
        tracing::debug!(target: "tracetest", "inside the phase");
        tracing::debug!(target: "othertarget", "not in the filter");
        Ok(())
    }
}

#[test]
fn trace_log_gets_debug_lines_of_the_filtered_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace.log");
    sc_app::trace::init_subscriber(Some("tracetest=debug,sc::run=info"), Some(&path), false)
        .unwrap();
    // A second request finds the global subscriber and leaves its file alone.
    let other = dir.path().join("other.log");
    let e = sc_app::trace::init_subscriber(Some("debug"), Some(&other), false).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0416");
    assert!(!other.exists(), "the file is not created");
    // Without a trace filter an existing subscriber is kept.
    sc_app::trace::init_subscriber(None, None, false).unwrap();
    let reg = registry_with(|r| {
        r.add(Box::new(Traced));
    });
    let flow = Flow::parse(&flow_of(&[("s1", "t.traced", "")]), "f.toml", &reg).unwrap();
    let mut s = Session::new(reg, build(), &craft_worker::Workers::default()).unwrap();
    let r = s
        .run_flow(&flow, &opts(), &mut [Box::new(MemorySink::default())])
        .unwrap();
    assert!(r.ok, "{:?}", r.steps);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("before the phase"), "{text}");
    assert!(text.contains("inside the phase"), "{text}");
    assert!(!text.contains("not in the filter"), "{text}");
    // The phase is a span inside the step span.
    let phase_line = text
        .lines()
        .find(|l| l.contains("phase") && l.contains("solve"))
        .unwrap_or_else(|| panic!("no phase span in {text}"));
    assert!(
        phase_line.contains("step"),
        "the phase is inside the step: {phase_line}"
    );
}
