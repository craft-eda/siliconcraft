//! A sink gets the RTL of the design (`Sink::rtl`) before the events of a step that raised a
//! diagnostic with a span, in an ordinary run and in an interactive session. No slang worker:
//! `read` needs none and a test command raises the span.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use super::common;

use std::sync::{Arc, Mutex};

use common::{build, flow_of, opts};
use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::{Diagnostic, Location};
use craft_api::event::{Event, EventBody};
use craft_kernel::Ctx;
use sc_app::flow::Flow;
use sc_app::session::{Session, SessionHistoryPolicy};
use sc_app::sink::{RtlText, Sink};
use schemars::JsonSchema;
use serde::Deserialize;

const FILE: &str = "R/a.sv";
const TEXT: &str = "module a;\n  wire w;\nendmodule\n";

#[derive(Deserialize, JsonSchema)]
struct NoParams {}

/// Raises a warning with a span on the logical path of the RTL.
struct Span;

impl Command<Ctx> for Span {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.span",
            "Raises a diagnostic with a span.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        ctx.env.emit(
            Diagnostic::new(craft_frontend::codes::SLANG_WARNING, "a span").at(Location::Span {
                file: FILE.into(),
                start: 12,
                end: 18,
            }),
        );
        Ok(())
    }
}

/// What a sink saw: the text of the file at each `rtl` call, and the events in order with the
/// calls between them.
#[derive(Default)]
struct Seen {
    log: Vec<String>,
}

struct Spy(Arc<Mutex<Seen>>);

impl Sink for Spy {
    fn rtl(&mut self, rtl: &RtlText) {
        let text = rtl.text(FILE).unwrap_or("missing").to_owned();
        self.0.lock().unwrap().log.push(format!("rtl {text}"));
    }
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        for e in events {
            if let EventBody::Diagnostic { diagnostic, .. } = &e.body {
                self.0
                    .lock()
                    .unwrap()
                    .log
                    .push(format!("diag {}", diagnostic.code().as_str()));
            }
        }
        Ok(())
    }
}

fn reg() -> Arc<sc_app::Registry> {
    let mut r = sc_app::Registry::standard(&build()).unwrap();
    r.add(Box::new(Span));
    Arc::new(r.finish().unwrap())
}

/// The parameters of `read` for a file under the root `R`.
fn read_params(dir: &std::path::Path) -> String {
    std::fs::write(dir.join("a.sv"), TEXT).unwrap();
    let params = format!(
        "params = {{ sources = [\"{0}/a.sv\"], roots = [\"R={0}\"], compilation_unit = \"single\" }}",
        dir.display()
    );
    params
}

fn steps(dir: &std::path::Path) -> String {
    flow_of(&[("read", "read", &read_params(dir)), ("span", "t.span", "")])
}

/// The spy saw the RTL once, with the stored text, right before the diagnostic.
fn check(seen: &Mutex<Seen>) {
    let log = seen.lock().unwrap().log.clone();
    assert_eq!(
        log,
        [format!("rtl {TEXT}"), "diag RTL0402".to_owned()],
        "{log:?}"
    );
}

#[test]
fn an_ordinary_run_offers_the_rtl_before_a_span_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    let flow = Flow::parse(&steps(dir.path()), "t.toml", &reg()).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut s = Session::new(reg(), build(), &craft_worker::Workers::default()).unwrap();
    let report = s
        .run_flow(&flow, &opts(), &mut [Box::new(Spy(Arc::clone(&seen)))])
        .unwrap();
    assert!(report.ok);
    check(&seen);
}

#[test]
fn an_interactive_session_offers_the_rtl_before_a_span_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut s = Session::new(reg(), build(), &craft_worker::Workers::default()).unwrap();
    s.enable_interactive(SessionHistoryPolicy::new(3).unwrap())
        .unwrap();
    // An interactive step has no input step: each line is a flow of its own.
    let lines = [
        flow_of(&[("read", "read", &read_params(dir.path()))]),
        flow_of(&[("span", "t.span", "")]),
    ];
    for line in lines {
        let step = Flow::parse(&line, "t.toml", &reg())
            .unwrap()
            .steps
            .remove(0);
        let key = s.canonical_command_key().unwrap();
        s.run_interactive(key, step, &opts(), &mut [Box::new(Spy(Arc::clone(&seen)))])
            .unwrap();
    }
    check(&seen);
}

/// A root whose directory is written through a link holds a source that is written by its real
/// path, and the other way round: the logical path is `R/a.sv` both times.
#[cfg(unix)]
#[test]
fn a_root_through_a_link_holds_a_source_by_its_real_path() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = dir.path().canonicalize().unwrap().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    std::fs::write(real.join("a.sv"), TEXT).unwrap();
    for (source, root) in [(&real, &link), (&link, &real)] {
        let params = format!(
            "params = {{ sources = [\"{}/a.sv\"], roots = [\"R={}\"], compilation_unit = \"single\" }}",
            source.display(),
            root.display()
        );
        let flow = Flow::parse(
            &flow_of(&[("read", "read", &params), ("span", "t.span", "")]),
            "t.toml",
            &reg(),
        )
        .unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let mut s = Session::new(reg(), build(), &craft_worker::Workers::default()).unwrap();
        let report = s
            .run_flow(&flow, &opts(), &mut [Box::new(Spy(Arc::clone(&seen)))])
            .unwrap();
        assert!(report.ok);
        check(&seen);
    }
}
