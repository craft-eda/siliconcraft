//! Live events of a session, open runs and `job_progress`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    clippy::assert_is_empty,
    reason = "test code"
)]

use crate::common;

use std::path::Path;
use std::sync::{Arc, Barrier, Mutex};

use common::{build, flow_of, opts, registry_with};
use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::event::{EventBuf, TaskKey};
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
        sc_kernel::try_map(&keys, |_, &k| {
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
                LiveEvent::Progress {
                    step,
                    unit,
                    done,
                    total,
                } => format!("{done}/{total} {unit}:{step}"),
            })
            .collect()
    }
}

fn registry() -> Arc<sc_app::Registry> {
    registry_with(|r| {
        r.add(Box::new(Loop));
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
    let listener: Option<Arc<dyn LiveListener>> = live.then(|| Arc::new(Collect::default()) as _);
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

#[test]
fn task_metrics_go_live_in_the_step() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &sc_worker::Workers::default())
        .unwrap()
        .with_live(live.clone());
    s.run_flow(
        &flow(&flow_of(&[("s1", "t.tasks", "")])),
        &opts(),
        &mut [Box::new(MemorySink::default())],
    )
    .unwrap();
    let got = live.text();
    assert_eq!(got.len(), 1 + 128, "step begin and two metrics of 64 tasks");
    assert!(got.iter().skip(1).all(|l| l.ends_with(":s1")), "{got:?}");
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
        sc_db::checkpoint::Reader::open_copy(&root.join("checkpoints/s1.sckpt"), scratch.path())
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
fn open_execution_live_writes_live_jsonl_in_the_claimed_dir() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("run");
    let inv = invocation(&two_loops(), &root, 1);
    let opts1 = inv.opts.clone();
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
    let r = s.run_in(&mut run, &flow(&two_loops()), &opts1).unwrap();
    run.finish().unwrap();
    assert!(r.ok);
    let text = std::fs::read_to_string(root.join("live.jsonl")).unwrap();
    let lines: Vec<sc_app::sink::live::LiveLine> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let ends = lines
        .iter()
        .filter(|l| matches!(l, sc_app::sink::live::LiveLine::StepEnd { .. }))
        .count();
    assert_eq!(ends, 2, "{text}");
    // The caller's listener got the same events.
    assert!(seen.0.lock().unwrap().len() >= 2);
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
            let mut s = Session::new(reg.clone(), build(), &sc_worker::Workers::default())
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

impl LiveListener for AtBegin {
    fn live(&self, e: &LiveEvent) {
        if let LiveEvent::StepBegin { step, .. } = e {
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
    let mut s = Session::new(registry(), build(), &sc_worker::Workers::default())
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
    let mut s = Session::new(registry(), build(), &sc_worker::Workers::default()).unwrap();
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

    use super::{Collect, LiveEvent};
    use sc_app::flow::Flow;
    use sc_app::session::Session;
    use sc_app::sink::MemorySink;
    use sc_app::{BuildId, Registry};

    fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
        let params = toml::Value::try_from(params).unwrap();
        format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
    }

    fn lib_params(out: &Path) -> serde_json::Value {
        let hd = sc_io::testdata::sky130_hd();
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
        std::fs::write(p("flat.v"), sc_io::testdata::SKY130_FLAT_V).unwrap();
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
        let allow = format!(
            "[knobs]\n{knobs}\n[knobs.diag.policy]\nTIM0303 = \"allow\"\nTIM0304 = \"allow\"\n\n"
        );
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
    pub(super) fn run() -> (Arc<Registry>, Vec<LiveEvent>, Vec<(String, String)>) {
        run_with("")
    }

    /// `run` with lines for the `[knobs]` table.
    pub(super) fn run_with(knobs: &str) -> (Arc<Registry>, Vec<LiveEvent>, Vec<(String, String)>) {
        let dir = tempfile::tempdir().unwrap();
        let build = BuildId::from_parts("0.0.0", None, false);
        let reg = Arc::new(Registry::standard(&build).unwrap());
        let live = Arc::new(Collect::default());
        let mut s = Session::new(reg.clone(), build, &sc_worker::Workers::default())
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
                events.iter().any(|e| matches!(e, LiveEvent::Metric(m)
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
    let at = |f: &dyn Fn(&LiveEvent) -> bool| events.iter().position(f);
    let phase = |name: &str, begin: bool| {
        at(&|e| {
            matches!(e, LiveEvent::Phase { step, path, begin: b }
                if step == "global" && path == &[name.to_owned()] && *b == begin)
        })
    };
    // The phases of a plain run, in order, each closed before the next opens.
    let mut last =
        at(&|e| matches!(e, LiveEvent::StepBegin { step, .. } if step == "global")).unwrap();
    for name in ["model", "density", "global", "commit"] {
        let b = phase(name, true).unwrap_or_else(|| panic!("no phase `{name}`"));
        let e = phase(name, false).unwrap();
        assert!(last < b && b < e, "{name}: {last} {b} {e}");
        last = e;
    }
    // The iteration metrics arrive inside the solver phase, before the step ends.
    let (gb, ge) = (
        phase("global", true).unwrap(),
        phase("global", false).unwrap(),
    );
    let iters: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            matches!(e, LiveEvent::Metric(m)
                if m.step == "global" && m.name == "place.global.overflow" && m.iter.is_some())
        })
        .map(|(i, _)| i)
        .collect();
    assert!(!iters.is_empty());
    assert!(
        iters.iter().all(|&i| gb < i && i < ge),
        "{iters:?} in {gb}..{ge}"
    );
    let next =
        at(&|e| matches!(e, LiveEvent::StepBegin { step, .. } if step == "legalize")).unwrap();
    assert!(ge < next);
}

/// The phases that opened in step `step`, in order.
fn opened(events: &[LiveEvent], step: &str) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            LiveEvent::Phase {
                step: s,
                path,
                begin: true,
            } if s == step => Some(path.join("/")),
            _ => None,
        })
        .collect()
}

#[test]
fn the_timer_phase_opens_only_with_timing_driven_placement() {
    let (_, plain, _) = standard::run();
    assert_eq!(
        opened(&plain, "global"),
        ["model", "density", "global", "commit"]
    );
    let (_, timed, _) = standard::run_with("\"place.timing.enabled\" = true\n");
    assert_eq!(
        opened(&timed, "global"),
        ["model", "timer", "density", "global", "commit"]
    );
}

#[test]
fn progress_goes_live_in_its_unit_and_never_reaches_the_record() {
    let live = Arc::new(Collect::default());
    let mut s = Session::new(registry(), build(), &sc_worker::Workers::default())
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
            "0/4 items:s1",
            "1/4 items:s1",
            "2/4 items:s1",
            "3/4 items:s1",
            "4/4 items:s1",
            "-s1:p",
        ],
        "work units (1000) never appear"
    );
    assert!(
        record_flow(&text, true, 1) == record_flow(&text, false, 1),
        "the record differs with a listener"
    );
}
