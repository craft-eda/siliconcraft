//! The stream of a run (`RunLayer`, `stream.jsonl`), the rows in the record, open runs and
//! `job_progress`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    clippy::assert_is_empty,
    reason = "test code"
)]

use crate::common;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Barrier, Mutex};

use common::{build, flow_of, opts, registry_with};
use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::Diagnostic;
use craft_api::event::{EventBuf, TaskKey};
use craft_api::progress::{Cadence, Change, Detail, Field, Good, Kind, Stop, StopClass};
use craft_kernel::Ctx;
use craft_kernel::job::Progress;
use sc_app::flow::Flow;
use sc_app::run::{Invocation, open_execution};
use sc_app::session::{CancelHandle, Session};
use sc_app::sink::{MemorySink, Sink};
use sc_app::stream::file::{StreamLine, StreamWriter};
use sc_app::stream::{SpanKind, StreamEvent, StreamListener};
use schemars::JsonSchema;
use serde::Deserialize;

/// The parameters of the test commands.
#[derive(Deserialize, JsonSchema)]
struct NoParams {}

fn meta(id: &'static str, phases: &'static [&'static str]) -> CommandMeta {
    CommandMeta::new(
        id,
        "A test command.",
        CommandKind::Mutation,
        Stability::Experimental,
        &[],
        &[],
    )
    .with_stub_help()
    .with_phases(phases)
}

/// Opens the phase `p` and records `m` at iterations 0 and 1.
struct Loop;

impl Command<Ctx> for Loop {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.loop", &["p"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let _p = ctx.env.live.phase("p");
        ctx.env.events.metric(Some(0), "m", 1.5);
        ctx.env.events.metric(Some(1), "m", 0.5);
        Ok(())
    }
}

const F: Field = Field {
    name: "x",
    label: "X",
    unit: "",
    shown_unit: "",
    scale: 1.0,
    good: Good::Neutral,
    bad_if_below: None,
    bad_if_above: None,
    decimals: 0,
    change: Change::Absolute,
    group: None,
    final_table: true,
    sci: false,
};

/// The kind of the rows of `t.rows`.
static ROWS: Kind = Kind {
    name: "test.rows",
    fields: &[F, F],
    headline: &["x"],
    cadence: Cadence {
        every: 1,
        headline_change: None,
    },
    stops: &[Stop {
        code: "done",
        text: "done",
        class: StopClass::Reached,
    }],
    detail: Detail::None,
    target: None,
};

/// The number of rows of `t.rows`.
const ROW_COUNT: u32 = 32;

/// Opens the phase `p`, then sends `ROW_COUNT` rows from parallel work, in a shuffled order
/// (iteration `7 i mod 32` as the `i`-th item), with a unit per row, and then its stop. Each
/// row holds its iteration and `-0.0`.
struct Rows;

impl Command<Ctx> for Rows {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.rows", &["p"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let _p = ctx.env.live.phase("p");
        let items: Vec<u32> = (0..ROW_COUNT).map(|i| (7 * i) % ROW_COUNT).collect();
        let live = &ctx.env.live;
        craft_kernel::try_map(&items, |_, &iter| {
            let _u = live.unit(&format!("u{iter}"));
            live.row(&ROWS, iter, Some(ROW_COUNT), &[f64::from(iter), -0.0]);
            Ok(())
        })?;
        live.stop(&ROWS, "done");
        Ok(())
    }
}

/// Runs two loops of the kind of `t.rows` one after the other in one step: iterations 0 to 2
/// and a stop, then iterations 0 and 1 and a stop.
struct TwoLoops;

impl Command<Ctx> for TwoLoops {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.two_loops", &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        for n in [3, 2] {
            for iter in 0..n {
                ctx.env.live.row(&ROWS, iter, None, &[f64::from(iter), 1.0]);
            }
            ctx.env.live.stop(&ROWS, "done");
        }
        Ok(())
    }
}

/// The kind of the inner loop of `t.nested`.
static INNER: Kind = Kind {
    name: "test.inner",
    fields: &[F, F],
    headline: &["x"],
    cadence: Cadence {
        every: 1,
        headline_change: None,
    },
    stops: &[Stop {
        code: "done",
        text: "done",
        class: StopClass::Reached,
    }],
    detail: Detail::None,
    target: None,
};

/// An outer loop of the kind of `t.rows` with an inner loop of another kind in each of its
/// two iterations. The inner loop runs, then the outer iteration sends its row: inner rows 0
/// and 1 and stop, outer row 0, inner rows 0 and 1 and stop, outer row 1, outer stop.
struct Nested;

impl Command<Ctx> for Nested {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.nested", &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let live = &ctx.env.live;
        for outer in 0..2 {
            for iter in 0..2 {
                live.row(&INNER, iter, None, &[f64::from(iter), 1.0]);
            }
            live.stop(&INNER, "done");
            live.row(&ROWS, outer, None, &[f64::from(outer), 2.0]);
        }
        live.stop(&ROWS, "done");
        Ok(())
    }
}

/// Does nothing.
struct Noop;

impl Command<Ctx> for Noop {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.noop", &[])
    }

    fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// Waits for the cancel of its job and ends well, as a step that keeps what it reached does.
struct Hold;

impl Command<Ctx> for Hold {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.hold", &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        while !ctx.env.job.is_cancelled() {
            std::thread::yield_now();
        }
        Ok(())
    }
}

/// Sends a row that did not fit its kind (`bad = true`), the way `Live` does in release builds.
struct Bad;

impl Command<Ctx> for Bad {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.bad", &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        tracing::event!(
            target: "sc::row",
            parent: &ctx.env.live.step_span(),
            tracing::Level::INFO,
            kind = "test.rows",
            bad = true
        );
        ctx.env.live.row(&ROWS, 0, None, &[1.0, 2.0]);
        Ok(())
    }
}

/// Sends a detail that did not fit its kind (`bad = true`), the way `Live` does in release builds.
struct BadDetail;

impl Command<Ctx> for BadDetail {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.bad_detail", &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        tracing::event!(
            target: "sc::detail",
            parent: &ctx.env.live.step_span(),
            tracing::Level::INFO,
            kind = "test.rows",
            bad = true
        );
        Ok(())
    }
}

/// Opens the phase `p`, which names the unit `items`, and reports 0 to 4 of 4 in it. It also
/// charges work units, which are never reported.
struct Count;

impl Command<Ctx> for Count {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.count", &["p"]).with_progress(&[("p", "items")])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        ctx.env.job.set_total(1000);
        let _p = ctx.env.live.phase("p");
        for done in 0..=4 {
            ctx.env.live.progress(done, 4);
            ctx.env.job.charge(100)?;
        }
        Ok(())
    }
}

/// Charges 7 of 20 work units, then waits twice on a barrier.
struct Block(Arc<Barrier>);

impl Command<Ctx> for Block {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.block", &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        ctx.env.job.set_total(20);
        ctx.env.job.charge(7)?;
        self.0.wait();
        self.0.wait();
        Ok(())
    }
}

/// Records `task` per task key from parallel work, in completion order, and joins the
/// buffers into the step with `append`.
struct Tasks;

impl Command<Ctx> for Tasks {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.tasks", &[])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let keys: Vec<u64> = (0..64).collect();
        let done = Mutex::new(Vec::new());
        craft_kernel::try_map(&keys, |_, &k| {
            let mut b = EventBuf::default();
            b.metric_in(
                Some(TaskKey(k)),
                Some(0),
                "task",
                f64::from(u32::try_from(k).unwrap()),
            );
            b.metric_in(Some(TaskKey(k)), Some(1), "task", 0.5);
            done.lock().unwrap().push(b);
            Ok(())
        })?;
        for b in done.into_inner().unwrap() {
            ctx.env.events.append(b);
        }
        Ok(())
    }
}

/// Opens a phase that its meta does not list.
struct Rogue;

impl Command<Ctx> for Rogue {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.rogue", &["listed"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let _p = ctx.env.live.phase("unlisted");
        Ok(())
    }
}

#[derive(Default)]
struct Collect(Mutex<Vec<StreamEvent>>);

impl StreamListener for Collect {
    fn event(&self, e: &StreamEvent) {
        self.0.lock().unwrap().push(e.clone());
    }
}

/// The phase path of every open phase span, by id, as the events go.
#[derive(Default)]
struct Paths(BTreeMap<u64, String>);

impl Paths {
    /// Follows `e`; for an open or a close of a phase, its path.
    fn follow(&mut self, e: &StreamEvent) -> Option<String> {
        match e {
            StreamEvent::Open {
                id,
                parent,
                span: SpanKind::Phase { name, .. },
                ..
            } => {
                let path = match parent.and_then(|p| self.0.get(&p)) {
                    Some(up) => format!("{up}/{name}"),
                    None => name.clone(),
                };
                self.0.insert(*id, path.clone());
                Some(path)
            }
            StreamEvent::Close { id, .. } => self.0.remove(id),
            _ => None,
        }
    }
}

/// The events as short text: `begin s1 t.loop`, `+s1:p`, `m@0=1.5:s1`, `4/4:s1`, `-s1:p`,
/// `end s1`. Units, rows and stops are left out.
fn text(events: &[StreamEvent]) -> Vec<String> {
    let mut paths = Paths::default();
    let mut out = Vec::new();
    for e in events {
        let path = paths.follow(e);
        let line = match e {
            StreamEvent::StepBegin { step, command } => format!("begin {step} {command}"),
            StreamEvent::Open {
                step,
                span: SpanKind::Phase { .. },
                ..
            } => format!("+{step}:{}", path.unwrap()),
            StreamEvent::Close { step, .. } => match path {
                Some(p) => format!("-{step}:{p}"),
                None => continue,
            },
            StreamEvent::Metric(m) => {
                let iter = m.iter.map_or_else(|| "-".to_owned(), |i| i.to_string());
                format!("{}@{iter}={}:{}", m.name, m.value, m.step)
            }
            StreamEvent::Count {
                step, done, total, ..
            } => format!("{done}/{total}:{step}"),
            StreamEvent::StepEnd { step } => format!("end {step}"),
            _ => continue,
        };
        out.push(line);
    }
    out
}

impl Collect {
    fn events(&self) -> Vec<StreamEvent> {
        self.0.lock().unwrap().clone()
    }

    fn text(&self) -> Vec<String> {
        text(&self.events())
    }
}

fn registry() -> Arc<sc_app::Registry> {
    registry_with(|r| {
        r.add(Box::new(Loop));
        r.add(Box::new(Rows));
        r.add(Box::new(Bad));
        r.add(Box::new(BadDetail));
        r.add(Box::new(TwoLoops));
        r.add(Box::new(Nested));
        r.add(Box::new(Noop));
        r.add(Box::new(Hold));
        r.add(Box::new(Count));
        r.add(Box::new(Tasks));
        r.add(Box::new(Rogue));
    })
}

fn flow(text: &str) -> Flow {
    Flow::parse(text, "f.toml", &registry()).unwrap()
}

fn two_loops() -> String {
    flow_of(&[("s1", "t.loop", ""), ("s2", "t.loop", "")])
}

/// A loop step and a step with task buffers.
fn loop_and_tasks() -> String {
    flow_of(&[("s1", "t.loop", ""), ("s2", "t.tasks", "")])
}

/// A loop step, a step with rows and a step with task buffers.
fn loop_rows_and_tasks() -> String {
    flow_of(&[
        ("s1", "t.loop", ""),
        ("s2", "t.rows", ""),
        ("s3", "t.tasks", ""),
    ])
}

#[test]
fn stream_events_follow_the_step_order() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_live(live.clone());
    let r = s
        .run_flow(
            &flow(&two_loops()),
            &opts(),
            &mut [Box::new(MemorySink::default())],
        )
        .unwrap();
    assert!(r.ok, "{:?}", r.steps);
    assert_eq!(
        live.text(),
        [
            "begin s1 t.loop",
            "+s1:p",
            "m@0=1.5:s1",
            "m@1=0.5:s1",
            "-s1:p",
            "end s1",
            "begin s2 t.loop",
            "+s2:p",
            "m@0=1.5:s2",
            "m@1=0.5:s2",
            "-s2:p",
            "end s2",
        ]
    );
}

#[test]
fn a_step_that_ends_well_on_a_cancel_is_stored_and_ends_the_run() {
    let cancel = CancelHandle::default();
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_cancel(cancel.clone());
    // The cancel is asked for before the run: the job of the first step is cancelled as soon
    // as it exists, and the step ends well on it.
    cancel.request();
    let r = s
        .run_flow(
            &flow(&flow_of(&[("s1", "t.hold", ""), ("s2", "t.noop", "")])),
            &opts(),
            &mut [Box::new(MemorySink::default())],
        )
        .unwrap();
    assert_eq!(
        r.steps,
        [("s1".to_owned(), craft_api::event::StepStatus::Ok)],
        "the step after it does not run"
    );
    assert!(r.cancelled);
    assert!(!r.ok);
    // Without a cancel the same flow runs both steps (the hold step needs one to end, so a
    // flow of the other step alone stands for it).
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_cancel(CancelHandle::default());
    let r = s
        .run_flow(
            &flow(&flow_of(&[("s1", "t.noop", ""), ("s2", "t.noop", "")])),
            &opts(),
            &mut [Box::new(MemorySink::default())],
        )
        .unwrap();
    assert_eq!(r.steps.len(), 2);
    assert!(r.ok && !r.cancelled);
}

#[test]
fn every_listener_gets_every_event() {
    let (a, b) = (Arc::new(Collect::default()), Arc::new(Collect::default()));
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_live(a.clone())
        .with_live(b.clone());
    s.run_flow(
        &flow(&two_loops()),
        &opts(),
        &mut [Box::new(MemorySink::default())],
    )
    .unwrap();
    assert_eq!(a.text().len(), 12);
    assert_eq!(a.events(), b.events());
}

fn invocation(flow_text: &str, run_dir: &Path, threads: u32) -> Invocation {
    let text = format!("[knobs]\n\"run.threads\" = {threads}\n{flow_text}");
    Invocation {
        flow: flow(&text),
        opts: opts(),
        run_dir: Some(run_dir.to_path_buf()),
        input_run: None,
        sarif: None,
        notes: Vec::new(),
    }
}

/// Runs the flow in a new run directory, with or without a listener, and returns the bytes of
/// `events.jsonl` and `metrics.parquet`.
fn record(live: bool, threads: u32) -> (Vec<u8>, Option<Vec<u8>>) {
    record_flow(&loop_and_tasks(), live, threads)
}

fn record_flow(text: &str, live: bool, threads: u32) -> (Vec<u8>, Option<Vec<u8>>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let listener: Option<Arc<dyn StreamListener>> = live.then(|| Arc::new(Collect::default()) as _);
    let inv = invocation(text, &root, threads);
    let flow = inv.flow.clone();
    let opts = inv.opts.clone();
    let (mut s, mut run) = open_execution(
        registry(),
        inv,
        Vec::new(),
        listener,
        CancelHandle::default(),
    )
    .unwrap();
    s.run_in(&mut run, &flow, &opts).unwrap();
    run.finish().unwrap();
    (
        std::fs::read(root.join("events.jsonl")).unwrap(),
        std::fs::read(root.join("metrics.parquet")).ok(),
    )
}

#[test]
fn record_is_byte_identical_with_a_listener() {
    for threads in [1, 4] {
        let without = record(false, threads);
        let with = record(true, threads);
        assert!(!without.0.is_empty());
        assert!(without == with, "the record differs at {threads} threads");
    }
    // The task buffers are sorted by task key, so the thread count changes nothing either.
    assert!(record(true, 1) == record(true, 4), "1 and 4 threads differ");
}

/// The `kind` and `iter` (or `code`) of the lines of `events.jsonl` of step `step`.
fn record_lines(events: &[u8], step: &str) -> Vec<String> {
    String::from_utf8(events.to_vec())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["step"] == step)
        .map(|v| match v["kind"].as_str().unwrap() {
            "row" => format!("row {}", v["iter"]),
            "stop" => format!("stop {}", v["code"].as_str().unwrap()),
            k => k.to_owned(),
        })
        .collect()
}

#[test]
fn rows_reach_the_record_sorted_at_step_end() {
    let one = record_flow(&loop_rows_and_tasks(), false, 1).0;
    let eight = record_flow(&loop_rows_and_tasks(), true, 8).0;
    assert!(one == eight, "events.jsonl differs at 1 and 8 threads");
    let mut want = vec!["step_begin".to_owned()];
    want.extend((0..ROW_COUNT).map(|i| format!("row {i}")));
    want.push("stop done".to_owned());
    want.push("step_end".to_owned());
    assert_eq!(record_lines(&one, "s2"), want);
    let text = String::from_utf8(one).unwrap();
    let row = text
        .lines()
        .find(|l| l.contains("\"kind\":\"row\""))
        .unwrap();
    assert_eq!(
        row,
        "{\"step\":\"s2\",\"kind\":\"row\",\"row_kind\":\"test.rows\",\"iter\":0,\"limit\":32,\
         \"values\":[0.0,0.0],\"depth\":0}",
        "-0.0 is written as 0.0"
    );
    assert_eq!(
        record_lines(text.as_bytes(), "s1"),
        ["step_begin", "step_end"]
    );
}

#[test]
fn a_record_without_a_stream_file_still_has_rows() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let inv = invocation(&flow_of(&[("s1", "t.rows", "")]), &root, 4);
    let (flow1, opts1) = (inv.flow.clone(), inv.opts.clone());
    let (mut s, mut run) =
        open_execution(registry(), inv, Vec::new(), None, CancelHandle::default()).unwrap();
    s.run_in(&mut run, &flow1, &opts1).unwrap();
    run.finish().unwrap();
    assert!(!root.join("stream.jsonl").exists());
    let events = std::fs::read(root.join("events.jsonl")).unwrap();
    let lines = record_lines(&events, "s1");
    assert_eq!(lines.len(), 1 + 32 + 1 + 1, "{lines:?}");
    assert_eq!(lines[32], "row 31");
    assert_eq!(lines[33], "stop done");
}

/// A sink whose events the test can read after the run.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<craft_api::event::Event>>>);

impl Sink for Shared {
    fn events(&mut self, e: &[craft_api::event::Event]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().extend_from_slice(e);
        Ok(())
    }
}

#[test]
fn two_runs_in_one_process_do_not_mix() {
    let run = |step: &str| {
        let live = Arc::new(Collect::default());
        let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
            .unwrap()
            .with_live(live.clone());
        let text = format!(
            "[knobs]\n\"run.threads\" = 4\n{}",
            flow_of(&[(step, "t.rows", ""), ("tail", "t.loop", "")])
        );
        let sink = Shared::default();
        let r = s
            .run_flow(&flow(&text), &opts(), &mut [Box::new(sink.clone())])
            .unwrap();
        assert!(r.ok);
        let events = sink.0.lock().unwrap().clone();
        (live, events)
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "test code: two runs on two threads at once"
    )]
    let (a, b) = std::thread::scope(|sc| {
        let ha = sc.spawn(|| run("a"));
        let hb = sc.spawn(|| run("b"));
        (ha.join().unwrap(), hb.join().unwrap())
    });
    for ((live, record), own) in [(a, "a"), (b, "b")] {
        let events = live.events();
        let steps: Vec<String> = events.iter().map(step_of).collect();
        assert!(steps.iter().all(|s| s == own || s == "tail"), "{steps:?}");
        let rows = events
            .iter()
            .filter(|e| matches!(e, StreamEvent::Row { .. }))
            .count();
        assert_eq!(rows, 32, "every row of {own} reached its listener once");
        let recorded: Vec<&str> = record
            .iter()
            .filter(|e| matches!(e.body, craft_api::event::EventBody::Row { .. }))
            .map(|e| e.step.as_str())
            .collect();
        assert_eq!(
            recorded,
            vec![own; 32],
            "the rows of {own} in its record only"
        );
    }
}

/// The step of a stream event.
fn step_of(e: &StreamEvent) -> String {
    match e {
        StreamEvent::StepBegin { step, .. }
        | StreamEvent::Open { step, .. }
        | StreamEvent::Close { step, .. }
        | StreamEvent::Count { step, .. }
        | StreamEvent::Work { step, .. }
        | StreamEvent::Row { step, .. }
        | StreamEvent::Stop { step, .. }
        | StreamEvent::Detail { step, .. }
        | StreamEvent::StepEnd { step } => step.clone(),
        StreamEvent::Metric(m) => m.step.clone(),
    }
}

#[test]
fn stream_file_has_every_event_in_arrival_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let inv = invocation(&loop_rows_and_tasks(), &root, 4);
    let (flow1, opts1) = (inv.flow.clone(), inv.opts.clone());
    let seen = Arc::new(Collect::default());
    let (mut s, mut run, writer) = sc_app::run::open_execution_live(
        registry(),
        inv,
        Vec::new(),
        vec![seen.clone()],
        CancelHandle::default(),
    )
    .unwrap();
    assert!(writer.is_some());
    let r = s.run_in(&mut run, &flow1, &opts1).unwrap();
    run.finish().unwrap();
    assert!(r.ok);
    let text = std::fs::read_to_string(root.join("stream.jsonl")).unwrap();
    let lines: Vec<StreamLine> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // Each line is also a plain stream event.
    for l in text.lines() {
        serde_json::from_str::<StreamEvent>(l).unwrap();
    }
    let events: Vec<StreamEvent> = lines.iter().map(|l| l.event.clone()).collect();
    // Each listener has its own order; both hold the same events.
    let sorted = |e: &[StreamEvent]| {
        let mut v: Vec<String> = e.iter().map(|x| format!("{x:?}")).collect();
        v.sort();
        v
    };
    assert_eq!(
        sorted(&events),
        sorted(&seen.events()),
        "the file holds what the listener got"
    );
    assert!(lines.windows(2).all(|w| w[0].t_ms <= w[1].t_ms));
    // A step begins before its spans and events and ends after them; a span opens after its
    // parent and before its children, and closes once.
    let mut open: BTreeMap<u64, String> = BTreeMap::new();
    let mut running: Option<String> = None;
    let mut rows = 0;
    for e in &events {
        let step = step_of(e);
        match e {
            StreamEvent::StepBegin { .. } => {
                assert!(running.is_none(), "{e:?}");
                running = Some(step);
                continue;
            }
            StreamEvent::StepEnd { .. } => {
                assert!(open.is_empty(), "{open:?} still open at {e:?}");
                assert_eq!(running.take(), Some(step));
                continue;
            }
            StreamEvent::Open { id, parent, .. } => {
                if let Some(p) = parent {
                    assert!(open.contains_key(p), "{e:?} before its parent");
                }
                assert!(open.insert(*id, step.clone()).is_none(), "{e:?}");
            }
            StreamEvent::Close { id, .. } => {
                assert_eq!(open.remove(id), Some(step.clone()), "{e:?}");
            }
            StreamEvent::Row { .. } => rows += 1,
            _ => {}
        }
        assert_eq!(running.as_deref(), Some(step.as_str()), "{e:?}");
    }
    assert_eq!(rows, 32);
    let units = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                StreamEvent::Open {
                    span: SpanKind::Unit { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(units, 32);
    let ends = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::StepEnd { .. }))
        .count();
    assert_eq!(ends, 3, "{text}");
}

#[test]
fn open_execution_live_without_a_run_dir_has_no_writer() {
    let mut inv = invocation(&two_loops(), Path::new("unused"), 1);
    inv.run_dir = None;
    let (_s, run, writer) = sc_app::run::open_execution_live(
        registry(),
        inv,
        Vec::new(),
        Vec::new(),
        CancelHandle::default(),
    )
    .unwrap();
    assert!(writer.is_none());
    run.finish().unwrap();
}

#[test]
fn two_loops_of_one_kind_keep_their_rows_and_stops_apart() {
    let events = record_flow(&flow_of(&[("s1", "t.two_loops", "")]), false, 1).0;
    assert_eq!(
        record_lines(&events, "s1"),
        [
            "step_begin",
            "row 0",
            "row 1",
            "row 2",
            "stop done",
            "row 0",
            "row 1",
            "stop done",
            "step_end"
        ]
    );
}

#[test]
fn nested_loops_are_grouped_by_loop_in_the_record() {
    let events = record_flow(&flow_of(&[("s1", "t.nested", "")]), false, 1).0;
    let got: Vec<String> = String::from_utf8(events)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["step"] == "s1")
        .filter_map(|v| {
            let kind = v["row_kind"].as_str().unwrap_or("").to_owned();
            match v["kind"].as_str().unwrap() {
                "row" => Some(format!("{kind} row {}", v["iter"])),
                "stop" => Some(format!("{} stop", v["row_kind"].as_str().unwrap_or("?"))),
                _ => None,
            }
        })
        .collect();
    // The inner loop that ends first has the first loop number, the outer loop gets its number
    // at its first row, the second inner loop is numbered after it.
    assert_eq!(
        got,
        [
            "test.inner row 0",
            "test.inner row 1",
            "test.inner stop",
            "test.rows row 0",
            "test.rows row 1",
            "test.rows stop",
            "test.inner row 0",
            "test.inner row 1",
            "test.inner stop",
        ]
    );
}

/// The depth of each row and stop of `t.nested`, in the order given: `(kind, row or stop,
/// depth)`.
fn depths_of_stream(events: &[StreamEvent]) -> Vec<(String, &'static str, u8)> {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Row { kind, depth, .. } => Some((kind.clone(), "row", *depth)),
            StreamEvent::Stop { kind, depth, .. } => Some((kind.clone(), "stop", *depth)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_loop_has_the_number_of_loops_open_when_it_started_as_its_depth() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_live(live.clone());
    let sink = Shared::default();
    let r = s
        .run_flow(
            &flow(&flow_of(&[("s1", "t.nested", "")])),
            &opts(),
            &mut [Box::new(sink.clone())],
        )
        .unwrap();
    assert!(r.ok);
    let d = |k: &str, w: &'static str, n: u8| (k.to_owned(), w, n);
    // The first inner loop starts before the outer one has a row (depth 0); the second runs
    // inside an open outer loop (depth 1).
    assert_eq!(
        depths_of_stream(&live.events()),
        [
            d("test.inner", "row", 0),
            d("test.inner", "row", 0),
            d("test.inner", "stop", 0),
            d("test.rows", "row", 0),
            d("test.inner", "row", 1),
            d("test.inner", "row", 1),
            d("test.inner", "stop", 1),
            d("test.rows", "row", 0),
            d("test.rows", "stop", 0),
        ]
    );
    // The record is in loop order: the second inner loop comes last.
    let recorded: Vec<(String, &'static str, u8)> = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match &e.body {
            craft_api::event::EventBody::Row { kind, depth, .. } => {
                Some((kind.clone(), "row", *depth))
            }
            craft_api::event::EventBody::Stop { kind, depth, .. } => {
                Some((kind.clone(), "stop", *depth))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        recorded,
        [
            d("test.inner", "row", 0),
            d("test.inner", "row", 0),
            d("test.inner", "stop", 0),
            d("test.rows", "row", 0),
            d("test.rows", "row", 0),
            d("test.rows", "stop", 0),
            d("test.inner", "row", 1),
            d("test.inner", "row", 1),
            d("test.inner", "stop", 1),
        ]
    );
}

#[test]
fn a_run_whose_step_the_stream_does_not_see_is_warned_about() {
    // A subscriber of this thread without the stream layer: the step span opens there.
    let sub = tracing_subscriber::registry();
    let sink = Shared::default();
    let r = tracing::subscriber::with_default(sub, || {
        let mut s = Session::new(registry(), build(), &craft_worker::Workers::default()).unwrap();
        s.run_flow(
            &flow(&flow_of(&[("s1", "t.noop", ""), ("s2", "t.noop", "")])),
            &opts(),
            &mut [Box::new(sink.clone())],
        )
        .unwrap()
    });
    assert!(r.ok, "{:?}", r.steps);
    let warned: Vec<(String, String)> = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match &e.body {
            craft_api::event::EventBody::Diagnostic { diagnostic, .. } => {
                Some((e.step.clone(), diagnostic.code().as_str().to_owned()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        warned,
        [("s1".to_owned(), "APP0423".to_owned())],
        "one warning, at the first step"
    );
    let d = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .find_map(|e| match &e.body {
            craft_api::event::EventBody::Diagnostic { diagnostic, .. } => Some(diagnostic.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(d.severity(), craft_api::diag::Severity::Warning);
    assert!(d.message.contains("rows"), "{}", d.message);
}

#[test]
fn a_bad_detail_is_counted_without_a_listener() {
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default()).unwrap();
    let sink = Shared::default();
    let r = s
        .run_flow(
            &flow(&flow_of(&[("s1", "t.bad_detail", "")])),
            &opts(),
            &mut [Box::new(sink.clone())],
        )
        .unwrap();
    assert!(r.ok);
    assert_eq!(s.bad_events(), 1);
}

#[test]
fn a_bad_row_is_counted_and_never_recorded() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_live(live.clone());
    let sink = Shared::default();
    let r = s
        .run_flow(
            &flow(&flow_of(&[("s1", "t.bad", "")])),
            &opts(),
            &mut [Box::new(sink.clone())],
        )
        .unwrap();
    assert!(r.ok);
    assert_eq!(s.bad_events(), 1);
    let rows: Vec<StreamEvent> = live
        .events()
        .into_iter()
        .filter(|e| matches!(e, StreamEvent::Row { .. }))
        .collect();
    assert_eq!(rows.len(), 1, "only the good row: {rows:?}");
    let recorded = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e.body, craft_api::event::EventBody::Row { .. }))
        .count();
    assert_eq!(recorded, 1);
}

thread_local! {
    /// The fake clock: one per test thread, so tests do not race.
    static NOW: Cell<u64> = const { Cell::new(1_000) };
}

fn set_now(ms: u64) {
    NOW.with(|n| n.set(ms));
}

fn clock() -> u64 {
    NOW.with(Cell::get)
}

fn file_lines(path: &Path) -> Vec<StreamLine> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn stream_lines_carry_the_time_since_the_file_was_created() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.jsonl");
    set_now(1_000);
    let w = Arc::new(StreamWriter::create(&path, clock).unwrap());
    let begin = StreamEvent::StepBegin {
        step: "s1".into(),
        command: "place.global".into(),
    };
    w.event(&begin);
    set_now(1_250);
    w.sample("s1", Progress { done: 3, total: 9 });
    set_now(1_300);
    let end = StreamEvent::StepEnd { step: "s1".into() };
    w.event(&end);
    w.sink().finish().unwrap();
    assert_eq!(
        file_lines(&path),
        [
            StreamLine {
                t_ms: 0,
                event: begin
            },
            StreamLine {
                t_ms: 250,
                event: StreamEvent::Work {
                    step: "s1".into(),
                    done: 3,
                    total: 9
                }
            },
            StreamLine {
                t_ms: 300,
                event: end
            },
        ]
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text.lines().next().unwrap(),
        "{\"t_ms\":0,\"kind\":\"step_begin\",\"step\":\"s1\",\"command\":\"place.global\"}"
    );
}

#[test]
fn work_samples_are_coalesced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.jsonl");
    set_now(5_000);
    let w = StreamWriter::create(&path, clock).unwrap();
    for i in 0..1000u64 {
        set_now(5_000 + i / 20);
        w.sample(
            "s1",
            Progress {
                done: i,
                total: 1000,
            },
        );
    }
    w.flush();
    let got = file_lines(&path);
    assert_eq!(got.len(), 1, "{got:?}");
    // Another step has its own limit; the same step later writes again.
    w.sample("s2", Progress { done: 1, total: 2 });
    set_now(5_000 + 49 + 100);
    w.sample(
        "s1",
        Progress {
            done: 1000,
            total: 1000,
        },
    );
    w.flush();
    assert_eq!(file_lines(&path).len(), 3);
}

#[test]
fn lines_wait_in_the_buffer_until_a_step_end_or_100_ms() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.jsonl");
    set_now(10_000);
    let w = Arc::new(StreamWriter::create(&path, clock).unwrap());
    let begin = StreamEvent::StepBegin {
        step: "s1".into(),
        command: "c".into(),
    };
    set_now(10_010);
    w.event(&begin);
    assert_eq!(file_lines(&path).len(), 0, "buffered, 10 ms old");
    set_now(10_099);
    w.flush_due();
    assert_eq!(file_lines(&path).len(), 0, "99 ms is not due");
    set_now(10_100);
    w.flush_due();
    assert_eq!(file_lines(&path).len(), 1, "100 ms is due");
    set_now(10_110);
    w.event(&begin);
    assert_eq!(file_lines(&path).len(), 1);
    w.event(&StreamEvent::StepEnd { step: "s1".into() });
    assert_eq!(file_lines(&path).len(), 3, "a step end flushes");
}

#[test]
fn task_metrics_go_live_in_the_step() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_live(live.clone());
    s.run_flow(
        &flow(&flow_of(&[("s1", "t.tasks", "")])),
        &opts(),
        &mut [Box::new(MemorySink::default())],
    )
    .unwrap();
    let got = live.text();
    assert_eq!(
        got.len(),
        1 + 128 + 1,
        "step begin, two metrics of 64 tasks and step end"
    );
    assert!(got[1..129].iter().all(|l| l.ends_with(":s1")), "{got:?}");
}

#[test]
fn lock_and_run_use_one_check_of_the_input_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let input = dir.path().join("in.txt");
    std::fs::write(&input, b"first").unwrap();
    let text = flow_of(&[(
        "s1",
        "t.read",
        &format!("params = {{ path = \"{}\" }}", input.display()),
    )]);
    let reg = registry();
    let inv = invocation(&text, &root, 1);
    let (flow1, opts1) = (inv.flow.clone(), inv.opts.clone());
    let (mut s, mut run) =
        open_execution(reg.clone(), inv, Vec::new(), None, CancelHandle::default()).unwrap();
    // The caller checks once, writes the lock from that check, and runs with the same check.
    let checked = sc_app::prepare::prepare(&reg, &flow1, &opts1).unwrap();
    sc_app::run::rewrite_config_lock(&reg, &flow1, &checked, &root).unwrap();
    // The file changes after the check and before the run.
    std::fs::write(&input, b"second, longer").unwrap();
    s.run_in_prepared(&mut run, &flow1, &checked, &opts1)
        .unwrap();
    run.finish().unwrap();
    let lock = std::fs::read_to_string(root.join("config.lock")).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let r =
        craft_db::checkpoint::Reader::open_copy(&root.join("checkpoints/s1.sckpt"), scratch.path())
            .unwrap();
    let step_hash = format!("{}", r.hash());
    assert!(
        lock.contains(&step_hash),
        "the lock must hold the hash the step was stored with ({step_hash}): {lock}"
    );
}

#[test]
fn run_in_checks_the_flow_with_its_own_options() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let mut inv = invocation(&two_loops(), &root, 1);
    inv.opts.to = Some("s1".to_owned());
    let flow1 = inv.flow.clone();
    let (mut s, mut run) =
        open_execution(registry(), inv, Vec::new(), None, CancelHandle::default()).unwrap();
    // Other options for the same flow select other steps.
    let r = s.run_in(&mut run, &flow1, &opts()).unwrap();
    run.finish().unwrap();
    assert_eq!(
        r.steps.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
        ["s1", "s2"]
    );
}

#[test]
fn open_run_appends_across_calls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let inv = invocation(&flow_of(&[("s1", "t.loop", "")]), &root, 1);
    let second = flow(&flow_of(&[("s2", "t.loop", "")]));
    let (flow1, opts1) = (inv.flow.clone(), inv.opts.clone());
    let (mut s, mut run) =
        open_execution(registry(), inv, Vec::new(), None, CancelHandle::default()).unwrap();
    s.run_in(&mut run, &flow1, &opts1).unwrap();
    s.run_in(&mut run, &second, &opts1).unwrap();
    run.finish().unwrap();
    let events = std::fs::read_to_string(root.join("events.jsonl")).unwrap();
    for step in ["s1", "s2"] {
        assert!(
            events.contains(&format!("{{\"step\":\"{step}\",\"kind\":\"step_end\"")),
            "{step} is missing in {events}"
        );
    }
    #[cfg(feature = "parquet")]
    {
        use parquet::file::reader::{FileReader, SerializedFileReader};
        let f = std::fs::File::open(root.join("metrics.parquet")).unwrap();
        let rows = SerializedFileReader::new(f)
            .unwrap()
            .metadata()
            .file_metadata()
            .num_rows();
        assert_eq!(rows, 4, "two metrics of each step");
    }
}

#[test]
fn a_session_run_keeps_the_sinks_open_until_finish() {
    #[derive(Clone, Default)]
    struct Count(Arc<Mutex<(usize, usize)>>);
    impl Sink for Count {
        fn events(&mut self, e: &[craft_api::event::Event]) -> Result<(), Diagnostic> {
            self.0.lock().unwrap().0 += e.len();
            Ok(())
        }
        fn finish(&mut self) -> Result<(), Diagnostic> {
            self.0.lock().unwrap().1 += 1;
            Ok(())
        }
    }
    let count = Count::default();
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default()).unwrap();
    let mut run = s.open_run(vec![Box::new(count.clone())]);
    s.run_in(&mut run, &flow(&two_loops()), &opts()).unwrap();
    assert_eq!(
        *count.0.lock().unwrap(),
        (4, 0),
        "events seen, not finished"
    );
    run.finish().unwrap();
    assert_eq!(count.0.lock().unwrap().1, 1);
}

#[test]
fn open_execution_claims_the_dir_before_the_sinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    assert!(!root.exists());
    let inv = invocation(&flow_of(&[("s1", "t.loop", "")]), &root, 1);
    let (_s, run) =
        open_execution(registry(), inv, Vec::new(), None, CancelHandle::default()).unwrap();
    assert!(root.join("checkpoints").is_dir());
    assert!(root.join("config.lock").is_file());
    assert!(
        root.join("events.jsonl").is_file(),
        "the sink file is in the claimed directory"
    );
    drop(run);
}

#[test]
fn config_lock_is_rewritten_for_the_flow_so_far() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let inv = invocation(&flow_of(&[("s1", "t.loop", "")]), &root, 1);
    let reg = registry();
    let (_s, run) =
        open_execution(reg.clone(), inv, Vec::new(), None, CancelHandle::default()).unwrap();
    let before = std::fs::read_to_string(root.join("config.lock")).unwrap();
    assert!(before.contains("s1") && !before.contains("s2"), "{before}");
    let longer = flow(&two_loops());
    let checked = sc_app::prepare::prepare(&reg, &longer, &opts()).unwrap();
    sc_app::run::rewrite_config_lock(&reg, &longer, &checked, &root).unwrap();
    let after = std::fs::read_to_string(root.join("config.lock")).unwrap();
    assert!(after.contains("s1") && after.contains("s2"), "{after}");
    assert!(!root.join("config.lock.tmp").exists());
    drop(run);
}

#[test]
fn job_progress_is_readable_while_a_step_runs() {
    let barrier = Arc::new(Barrier::new(2));
    let reg = {
        let b = barrier.clone();
        registry_with(move |r| {
            r.add(Box::new(Block(b)));
        })
    };
    let text = flow_of(&[("s1", "t.block", "")]);
    let cancel = CancelHandle::default();
    assert!(cancel.job_progress().is_none());
    #[allow(
        clippy::disallowed_methods,
        reason = "test code: the step runs on a thread"
    )]
    std::thread::scope(|sc| {
        let runner = sc.spawn(|| {
            let f = Flow::parse(&text, "f.toml", &reg).unwrap();
            let mut s = Session::new(reg.clone(), build(), &craft_worker::Workers::default())
                .unwrap()
                .with_cancel(cancel.clone());
            s.run_flow(&f, &opts(), &mut [Box::new(MemorySink::default())])
                .unwrap()
        });
        barrier.wait();
        let (step, p) = cancel.job_progress().expect("a step runs");
        assert_eq!(step, "s1");
        assert_eq!((p.done, p.total), (7, 20));
        barrier.wait();
        assert!(runner.join().unwrap().ok);
    });
}

/// Reads `job_progress` at each step begin.
struct AtBegin {
    cancel: CancelHandle,
    seen: Mutex<Vec<(String, Option<String>)>>,
}

impl StreamListener for AtBegin {
    fn event(&self, e: &StreamEvent) {
        if let StreamEvent::StepBegin { step, .. } = e {
            let path = self.cancel.job_progress().map(|(p, _)| p);
            self.seen.lock().unwrap().push((step.clone(), path));
        }
    }
}

#[test]
fn job_progress_names_its_step() {
    let cancel = CancelHandle::default();
    let probe = Arc::new(AtBegin {
        cancel: cancel.clone(),
        seen: Mutex::default(),
    });
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_cancel(cancel.clone())
        .with_live(probe.clone());
    s.run_flow(
        &flow(&two_loops()),
        &opts(),
        &mut [Box::new(MemorySink::default())],
    )
    .unwrap();
    // At the begin of s2 the job is still the one of s1: the path tells a caller.
    assert_eq!(
        *probe.seen.lock().unwrap(),
        [
            ("s1".to_owned(), None),
            ("s2".to_owned(), Some("s1".to_owned()))
        ]
    );
    assert_eq!(cancel.job_progress().unwrap().0, "s2");
    cancel.clear();
    assert!(cancel.job_progress().is_none());
}

#[test]
#[cfg(debug_assertions)]
fn an_unlisted_phase_fails_the_step_without_a_listener() {
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default()).unwrap();
    let sink = MemorySink::default();
    let r = s
        .run_flow(
            &flow(&flow_of(&[("s1", "t.rogue", "")])),
            &opts(),
            &mut [Box::new(sink)],
        )
        .unwrap();
    assert!(!r.ok, "{:?}", r.steps);
}

#[test]
fn a_prepared_flow_runs_without_a_second_check() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let inv = invocation(&flow_of(&[("s1", "t.loop", "")]), &root, 1);
    let reg = registry();
    let opts1 = inv.opts.clone();
    let (mut s, mut run) =
        open_execution(reg.clone(), inv, Vec::new(), None, CancelHandle::default()).unwrap();
    let next = flow(&two_loops());
    let checked = sc_app::prepare::prepare(&reg, &next, &opts1).unwrap();
    sc_app::run::rewrite_config_lock(&reg, &next, &checked, &root).unwrap();
    let r = s
        .run_in_prepared(&mut run, &next, &checked, &opts1)
        .unwrap();
    run.finish().unwrap();
    assert!(r.ok);
    assert_eq!(r.steps.len(), 2);
    let lock = std::fs::read_to_string(root.join("config.lock")).unwrap();
    assert!(lock.contains("s2"), "{lock}");
}

/// A sky130 placement and timing flow with the standard commands (needs `SC_SKY130_HD`).
mod standard {
    use std::path::Path;
    use std::sync::Arc;

    use super::{Collect, StreamEvent};
    use craft_cmd_base::BuildId;
    use sc_app::Registry;
    use sc_app::flow::Flow;
    use sc_app::session::Session;
    use sc_app::sink::MemorySink;

    fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
        let params = toml::Value::try_from(params).unwrap();
        format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
    }

    fn lib_params(out: &Path) -> serde_json::Value {
        let hd = craft_testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        serde_json::json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        })
    }

    fn flow_text(dir: &Path, knobs: &str) -> String {
        let p = |n: &str| dir.join(n);
        std::fs::write(p("flat.v"), craft_testdata::SKY130_FLAT_V).unwrap();
        let sdc = Path::new(crate::manifest_dir()).join("help/data/flat.sdc");
        let sclib = p("hd.sclib");
        let fp = serde_json::json!({
            "utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
            "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
        });
        let report = serde_json::json!({
            "out_dir": p("timing"), "paths": 2, "digits": 3, "fanout": true, "cap": true,
            "nets": false, "summary": true, "paths_txt": true, "paths_json": true, "points": true, "paths_per_endpoint": 1, "endpoint_slacks": "none", "slack_bins": [0.0, 1000.0],
        });
        let allow = format!("[knobs]\n{knobs}\n[knobs.diag.policy]\nTIM0304 = \"allow\"\n\n");
        [
            allow,
            step("build", "lib.build", &lib_params(&sclib)),
            step(
                "load",
                "lib.load",
                &serde_json::json!({"corner": "tt", "sclib": [sclib]}),
            ),
            step(
                "netlist",
                "io.read_verilog",
                &serde_json::json!({"files": [p("flat.v")]}),
            ),
            step(
                "constraints",
                "io.read_sdc",
                &serde_json::json!({"files": [sdc]}),
            ),
            step("floorplan", "floorplan.init", &fp),
            step(
                "global",
                "place.global",
                &serde_json::json!({"init": "center"}),
            ),
            step(
                "legalize",
                "place.legalize",
                &serde_json::json!({"scope": "all"}),
            ),
            step("detailed", "place.detailed", &serde_json::json!({})),
            step(
                "check",
                "place.check",
                &serde_json::json!({"require": "legal"}),
            ),
            step("report", "timing.report", &report),
        ]
        .concat()
    }

    /// Runs the flow with a listener; returns the registry, the events and the steps.
    pub(super) fn run() -> (Arc<Registry>, Vec<StreamEvent>, Vec<(String, String)>) {
        run_with("")
    }

    /// `run` with lines for the `[knobs]` table.
    pub(super) fn run_with(
        knobs: &str,
    ) -> (Arc<Registry>, Vec<StreamEvent>, Vec<(String, String)>) {
        let dir = tempfile::tempdir().unwrap();
        let build = BuildId::from_parts("0.0.0", None, false);
        let reg = Arc::new(Registry::standard(&build).unwrap());
        let live = Arc::new(Collect::default());
        let mut s = Session::new(reg.clone(), build, &craft_worker::Workers::default())
            .unwrap()
            .with_live(live.clone());
        let flow = Flow::parse(&flow_text(dir.path(), knobs), "flow.toml", &reg).unwrap();
        let steps: Vec<(String, String)> = flow
            .steps
            .iter()
            .map(|s| (s.path.as_str().to_owned(), s.command.clone()))
            .collect();
        let r = s
            .run_flow(
                &flow,
                &super::opts(),
                &mut [Box::new(MemorySink::default())],
            )
            .unwrap();
        assert!(r.ok, "{:?}", r.steps);
        let events = live.0.lock().unwrap().clone();
        (reg, events, steps)
    }
}

#[test]
fn flow_steps_send_their_summaries() {
    let (reg, events, steps) = standard::run();
    let mut listed = 0;
    for (path, command) in &steps {
        for name in reg.command(command).unwrap().meta().summary_metrics {
            listed += 1;
            assert!(
                events.iter().any(|e| matches!(e, StreamEvent::Metric(m)
                    if m.step == *path && m.name == *name)),
                "step `{path}` ({command}) sent no live metric `{name}`"
            );
        }
    }
    // The flow has placement and timing steps with summaries.
    assert!(listed >= 8, "only {listed} summary metrics were checked");
}

#[test]
fn place_global_sends_phases_and_iterations_live() {
    let (_, events, _) = standard::run();
    let lines = text(&events);
    let at = |l: &str| lines.iter().position(|x| x == l);
    // The phases of a plain run, in order, each closed before the next opens.
    let mut last = at("begin global place.global").unwrap();
    for name in ["model", "density", "global", "commit"] {
        let b = at(&format!("+global:{name}")).unwrap_or_else(|| panic!("no phase `{name}`"));
        let e = at(&format!("-global:{name}")).unwrap();
        assert!(last < b && b < e, "{name}: {last} {b} {e}");
        last = e;
    }
    // The iteration metrics arrive inside the solver phase, before the step ends.
    let (gb, ge) = (at("+global:global").unwrap(), at("-global:global").unwrap());
    let iters: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.starts_with("place.global.overflow@") && !l.contains("@-") && l.ends_with(":global")
        })
        .map(|(i, _)| i)
        .collect();
    assert!(!iters.is_empty());
    assert!(
        iters.iter().all(|&i| gb < i && i < ge),
        "{iters:?} in {gb}..{ge}"
    );
    let end = at("end global").unwrap();
    let next = at("begin legalize place.legalize").unwrap();
    assert!(ge < end && end < next);
}

/// The phases that opened in step `step`, as paths, in order.
fn opened(events: &[StreamEvent], step: &str) -> Vec<String> {
    let mut paths = Paths::default();
    events
        .iter()
        .filter_map(|e| {
            let p = paths.follow(e);
            match e {
                StreamEvent::Open {
                    step: s,
                    span: SpanKind::Phase { .. },
                    ..
                } if s == step => p,
                _ => None,
            }
        })
        .collect()
}

/// The phases of the command: the top-level paths. The timer opens its own phases below them.
fn command_phases(events: &[StreamEvent], step: &str) -> Vec<String> {
    opened(events, step)
        .into_iter()
        .filter(|p| !p.contains('/'))
        .collect()
}

#[test]
fn the_timer_phase_opens_only_with_timing_driven_placement() {
    let (_, plain, _) = standard::run_with("\"place.timing.enabled\" = false\n");
    assert_eq!(
        command_phases(&plain, "global"),
        ["model", "density", "global", "commit"]
    );
    let (_, timed, _) = standard::run_with("\"place.timing.enabled\" = true\n");
    assert_eq!(
        command_phases(&timed, "global"),
        ["model", "timer", "density", "global", "commit"]
    );
    // The build of the timer is under the phase of the command, and the delay runs of the
    // placement are under `global`.
    let all = opened(&timed, "global");
    for p in [
        "timer/pack",
        "timer/graph",
        "timer/resolve/walk",
        "global/delay",
    ] {
        assert!(all.iter().any(|x| x == p), "no {p} in {all:?}");
    }
    assert!(!all.iter().any(|x| x.contains("specs")), "{all:?}");
}

#[test]
fn progress_goes_live_in_its_unit_and_never_reaches_the_record() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &craft_worker::Workers::default())
        .unwrap()
        .with_live(live.clone());
    let text = flow_of(&[("s1", "t.count", "")]);
    let r = s
        .run_flow(
            &flow(&text),
            &opts(),
            &mut [Box::new(MemorySink::default())],
        )
        .unwrap();
    assert!(r.ok, "{:?}", r.steps);
    assert_eq!(
        live.text(),
        [
            "begin s1 t.count",
            "+s1:p",
            "0/4:s1",
            "1/4:s1",
            "2/4:s1",
            "3/4:s1",
            "4/4:s1",
            "-s1:p",
            "end s1",
        ],
        "work units (1000) never appear"
    );
    let units: Vec<String> = live
        .events()
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Open {
                span: SpanKind::Phase { unit, .. },
                ..
            } => Some(unit.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(units, ["items"]);
    let events = live.events();
    let phase = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::Open {
                id,
                span: SpanKind::Phase { .. },
                ..
            } => Some(*id),
            _ => None,
        })
        .unwrap();
    let spans: Vec<Option<u64>> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Count { span, .. } => Some(*span),
            _ => None,
        })
        .collect();
    assert_eq!(spans, vec![Some(phase); 5], "a count names its phase");
    assert!(
        record_flow(&text, true, 1) == record_flow(&text, false, 1),
        "the record differs with a listener"
    );
}

fn phase_open(id: u64) -> StreamEvent {
    StreamEvent::Open {
        step: "s1".into(),
        id,
        parent: None,
        span: SpanKind::Phase {
            name: "p".into(),
            unit: String::new(),
            total: 0,
        },
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_write_error_is_the_error_of_the_sink() {
    // /dev/full takes every write with ENOSPC.
    let w = Arc::new(StreamWriter::create(Path::new("/dev/full"), clock).unwrap());
    set_now(0);
    w.event(&StreamEvent::StepBegin {
        step: "s1".into(),
        command: "c".into(),
    });
    w.event(&StreamEvent::StepEnd { step: "s1".into() });
    let d = w.sink().finish().unwrap_err();
    assert_eq!(d.code().as_str(), "IO0002", "{d:?}");
    assert!(d.message.contains("write"), "{}", d.message);
}

#[cfg(target_os = "linux")]
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "the test waits for the flusher thread of the writer on the wall clock"
)]
fn a_flush_error_of_the_flusher_shows_before_the_end_of_the_run() {
    // The line waits in the buffer (no later event, no step end); the flusher thread flushes it
    // after 100 ms, /dev/full refuses, and the failure is there with no call of `finish`.
    let w = StreamWriter::create_now(Path::new("/dev/full")).unwrap();
    w.event(&phase_open(1));
    assert!(w.failure().is_none());
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < end && w.failure().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let d = w.failure().expect("the flusher found the write error");
    assert_eq!(d.code().as_str(), "IO0002", "{d:?}");
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "the test waits for the flusher thread of the writer on the wall clock"
)]
fn the_last_lines_before_a_quiet_time_reach_the_file() {
    // No later event, no sampler: the thread of the writer flushes the line.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.jsonl");
    let w = StreamWriter::create_now(&path).unwrap();
    w.event(&phase_open(1));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < end && std::fs::read_to_string(&path).unwrap().is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(file_lines(&path).len(), 1);
}

#[test]
fn a_file_at_its_cap_says_so_and_keeps_the_steps_and_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.jsonl");
    set_now(0);
    let w = Arc::new(StreamWriter::create(&path, clock).unwrap());
    w.set_max_bytes(600);
    for id in 0..20 {
        w.event(&phase_open(id));
    }
    w.event(&StreamEvent::StepEnd { step: "s1".into() });
    let note = w.capped().expect("the cap was reached");
    assert_eq!(note.code().as_str(), "APP0424", "{note:?}");
    assert!(note.message.contains("not in it"), "{}", note.message);
    w.sink().finish().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.len() < 1500, "{} bytes", text.len());
    assert!(text.contains("stream.capped"), "{text}");
    assert!(text.contains("stream.dropped"), "{text}");
    assert!(text.contains("step_end"), "{text}");
}

#[test]
fn rows_and_stops_stay_in_the_file_past_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.jsonl");
    set_now(0);
    let w = Arc::new(StreamWriter::create(&path, clock).unwrap());
    w.set_max_bytes(300);
    for id in 0..10 {
        w.event(&phase_open(id));
    }
    w.event(&StreamEvent::Row {
        step: "s1".into(),
        iter: 3,
        limit: None,
        target: None,
        values: vec![1.0],
        kind: "k".into(),
        depth: 0,
    });
    w.event(&StreamEvent::Stop {
        step: "s1".into(),
        kind: "k".into(),
        code: "X".into(),
        depth: 0,
    });
    w.sink().finish().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"kind\":\"row\""), "{text}");
    assert!(text.contains("\"kind\":\"stop\""), "{text}");
}
