//! Live events of a session, open runs and `job_progress`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    clippy::assert_is_empty,
    reason = "test code"
)]

mod common;

use std::path::Path;
use std::sync::{Arc, Barrier, Mutex};

use common::{build, flow_of, opts, registry_with};
use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::live::{LiveEvent, LiveListener};
use sc_app::flow::Flow;
use sc_app::run::{Invocation, open_execution};
use sc_app::session::{CancelHandle, FanOut, Session};
use sc_app::sink::{MemorySink, Sink};
use sc_kernel::Ctx;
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

#[derive(Default)]
struct Collect(Mutex<Vec<LiveEvent>>);

impl LiveListener for Collect {
    fn live(&self, e: &LiveEvent) {
        self.0.lock().unwrap().push(e.clone());
    }
}

impl Collect {
    /// The events as short text: `begin s1`, `+p`, `m@0=1.5`, `-p`.
    fn text(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|e| match e {
                LiveEvent::StepBegin { step, command } => format!("begin {step} {command}"),
                LiveEvent::Phase { step, path, begin } => {
                    format!(
                        "{}{step}:{}",
                        if *begin { "+" } else { "-" },
                        path.join("/")
                    )
                }
                LiveEvent::Metric(m) => {
                    format!("{}@{}={}:{}", m.name, m.iter.unwrap(), m.value, m.step)
                }
            })
            .collect()
    }
}

fn registry() -> Arc<sc_app::Registry> {
    registry_with(|r| {
        r.add(Box::new(Loop));
    })
}

fn flow(text: &str) -> Flow {
    Flow::parse(text, "f.toml", &registry()).unwrap()
}

fn two_loops() -> String {
    flow_of(&[("s1", "t.loop", ""), ("s2", "t.loop", "")])
}

#[test]
fn live_events_follow_the_step_order() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &sc_worker::Workers::default())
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
            "begin s2 t.loop",
            "+s2:p",
            "m@0=1.5:s2",
            "m@1=0.5:s2",
            "-s2:p",
        ]
    );
}

#[test]
fn fan_out_sends_every_event_to_every_listener() {
    let (a, b) = (Arc::new(Collect::default()), Arc::new(Collect::default()));
    let fan = Arc::new(FanOut(vec![a.clone(), b.clone()]));
    let mut s = Session::new(registry(), build(), &sc_worker::Workers::default())
        .unwrap()
        .with_live(fan);
    s.run_flow(
        &flow(&two_loops()),
        &opts(),
        &mut [Box::new(MemorySink::default())],
    )
    .unwrap();
    assert_eq!(a.text().len(), 10);
    assert_eq!(a.text(), b.text());
}

fn invocation(flow_text: &str, run_dir: &Path, threads: u32) -> Invocation {
    let text = format!("[knobs]\n\"run.threads\" = {threads}\n{flow_text}");
    Invocation {
        flow: flow(&text),
        opts: opts(),
        run_dir: Some(run_dir.to_path_buf()),
        input_run: None,
        sarif: None,
        terminal: None,
        notes: Vec::new(),
    }
}

/// Runs the flow in a new run directory, with or without a listener, and returns the bytes of
/// `events.jsonl` and `metrics.parquet`.
fn record(live: bool, threads: u32) -> (Vec<u8>, Option<Vec<u8>>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let listener: Option<Arc<dyn LiveListener>> = live.then(|| Arc::new(Collect::default()) as _);
    let inv = invocation(&two_loops(), &root, threads);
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
        fn events(&mut self, e: &[sc_api::event::Event]) -> Result<(), Diagnostic> {
            self.0.lock().unwrap().0 += e.len();
            Ok(())
        }
        fn finish(&mut self) -> Result<(), Diagnostic> {
            self.0.lock().unwrap().1 += 1;
            Ok(())
        }
    }
    let count = Count::default();
    let mut s = Session::new(registry(), build(), &sc_worker::Workers::default()).unwrap();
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
    sc_app::run::rewrite_config_lock(&reg, &longer, &opts(), &root).unwrap();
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
    assert_eq!(cancel.job_progress(), None);
    #[allow(
        clippy::disallowed_methods,
        reason = "test code: the step runs on a thread"
    )]
    std::thread::scope(|sc| {
        let runner = sc.spawn(|| {
            let f = Flow::parse(&text, "f.toml", &reg).unwrap();
            let mut s = Session::new(reg.clone(), build(), &sc_worker::Workers::default())
                .unwrap()
                .with_cancel(cancel.clone());
            s.run_flow(&f, &opts(), &mut [Box::new(MemorySink::default())])
                .unwrap()
        });
        barrier.wait();
        let p = cancel.job_progress().expect("a step runs");
        assert_eq!((p.done, p.total), (7, 20));
        barrier.wait();
        assert!(runner.join().unwrap().ok);
    });
}
