//! `cts.check` and `cts.build` on a generated sky130 design, placed and legalised (needs
//! `SC_SKY130_HD`): every register clock pin is a sink of a built tree, the placement stays
//! legal, the record holds the trees, the result is the same at 1, 2 and 8 threads, and a
//! failing check changes nothing.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_api::event::{Event, EventBody, Metric};
use craft_cmd_base::BuildId;
use craft_db::Design;
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};
use sc_ctree::{ClockTreeRecord, Obj, Role};
use sc_timing::stage::StageWire;

use crate::timing_driven::generated;

/// A sink that keeps the events and metrics.
#[derive(Clone, Default)]
pub(super) struct Memory(Arc<Mutex<MemorySink>>);

impl Sink for Memory {
    fn events(&mut self, e: &[Event]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().events(e)
    }

    fn metrics(&mut self, m: &[Metric]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().metrics(m)
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        Ok(())
    }
}

pub(super) fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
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

/// The flow: the generated design placed and legalised, then `tail`.
fn flow_text(dir: &Path, knobs: &str, tail: &str) -> String {
    flow_on(
        dir,
        &generated::verilog(1500, 742),
        &generated::sdc(2000),
        knobs,
        tail,
    )
}

/// The flow: netlist `verilog` with constraints `sdc`, placed and legalised, then `tail`.
fn flow_on(dir: &Path, verilog: &str, sdc: &str, knobs: &str, tail: &str) -> String {
    flow_util(dir, verilog, sdc, knobs, tail, 0.5)
}

/// [`flow_on`] with the utilisation of the floorplan.
pub(super) fn flow_util(
    dir: &Path,
    verilog: &str,
    sdc: &str,
    knobs: &str,
    tail: &str,
    utilisation: f64,
) -> String {
    let p = |n: &str| dir.join(n);
    std::fs::write(p("d.v"), verilog).unwrap();
    std::fs::write(p("d.sdc"), sdc).unwrap();
    let sclib = p("hd.sclib");
    [
        format!(
            "[knobs]\n{knobs}\n[knobs.diag.policy]\nTIM0304 = \"allow\"\nTIM0509 = \"allow\"\n\n"
        ),
        step("build", "lib.build", &lib_params(&sclib)),
        step(
            "load",
            "lib.load",
            &serde_json::json!({"corner": "tt", "sclib": [sclib]}),
        ),
        step(
            "netlist",
            "io.read_verilog",
            &serde_json::json!({"files": [p("d.v")]}),
        ),
        step(
            "constraints",
            "io.read_sdc",
            &serde_json::json!({"files": [p("d.sdc")]}),
        ),
        step(
            "floorplan",
            "floorplan.init",
            &serde_json::json!({
                "utilisation": utilisation, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            }),
        ),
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
        tail.to_owned(),
    ]
    .concat()
}

pub(super) const CELLS: &str = "\"cts.cells\" = [\"sky130_fd_sc_hd__clkbuf_4\", \"sky130_fd_sc_hd__clkbuf_8\", \"sky130_fd_sc_hd__clkbuf_16\"]\n\"cts.max_slew_ps\" = 400.0\n\"place.global.target_density\" = 1.0\n";

/// [`CELLS`] with the clock wire given, for a test whose numbers hold on one tree: the tree then
/// does not follow a new fit of the clock row of the kit.
fn cells_on_a_given_wire() -> String {
    format!(
        "{CELLS}\"wire.clock_r_kohm_per_um\" = 0.000892857\n\"wire.clock_c_ff_per_um\" = 0.0832827\n"
    )
}

/// Runs the flow; the session, whether it passed and the sink.
pub(super) fn run(text: &str) -> (Session, bool, Memory) {
    let (s, r, sink) = run_report(text);
    (s, r.ok, sink)
}

/// Runs the flow; the session, its report and the sink.
fn run_report(text: &str) -> (Session, sc_app::session::RunReport, Memory) {
    let build = BuildId::from_parts("0.0.0", None, false);
    let reg = Arc::new(Registry::standard(&build).unwrap());
    let mut s = Session::new(
        reg.clone(),
        build.clone(),
        &craft_worker::Workers::default(),
    )
    .unwrap();
    let flow = Flow::parse(text, "flow.toml", &reg).unwrap();
    let opts = sc_app::prepare::RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build,
        workers: craft_worker::Workers::default(),
    };
    let sink = Memory::default();
    let r = s
        .run_flow(&flow, &opts, &mut [Box::new(sink.clone())])
        .unwrap();
    (s, r, sink)
}

fn codes(sink: &Memory) -> Vec<String> {
    let g = sink.0.lock().unwrap();
    g.events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } => Some(diagnostic.code().as_str().to_owned()),
            _ => None,
        })
        .collect()
}

fn metric(sink: &Memory, name: &str) -> f64 {
    let g = sink.0.lock().unwrap();
    g.metrics
        .iter()
        .rev()
        .find(|m| m.name == name)
        .map(|m| m.value)
        .unwrap()
}

/// The clock pins of the registers of `d`, by name.
fn register_clock_pins(d: &Design) -> Vec<craft_core::id::PinId> {
    use craft_core::names::NameLookup;
    let libs = d.libs.as_deref().unwrap();
    let mut out = Vec::new();
    for p in 0..d.pins.len() {
        let pin = craft_core::id::PinId::new(p);
        if !d.pins.is_alive(pin) {
            continue;
        }
        let inst = *d.pins.inst.get(p);
        let craft_db::MasterRef::LibCell(c) = d.insts.master.get(inst.raw()).to_owned() else {
            continue;
        };
        let m = libs.master(c);
        if m.seq.is_some() && d.name(*d.pins.port.get(p)) == "CLK" {
            out.push(pin);
        }
    }
    out
}

#[test]
fn build_reaches_every_register_once_and_keeps_the_placement_legal() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("check", "cts.check", &serde_json::json!({})),
        step("cts", "cts.build", &serde_json::json!({})),
        step(
            "legal",
            "place.check",
            &serde_json::json!({"require": "legal"}),
        ),
        step("report", "cts.report", &serde_json::json!({})),
    ]
    .concat();
    let (s, report, sink) = run_report(&flow_text(dir.path(), CELLS, &tail));
    assert!(report.ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let rec = ClockTreeRecord::of(&snap.design).unwrap();
    assert!(rec.is_live());
    let regs = register_clock_pins(&snap.design);
    assert!(regs.len() > 100, "{}", regs.len());
    for p in &regs {
        let r = rec.find(Obj::Pin(*p)).unwrap();
        assert_eq!(rec.trees()[r.tree as usize].role(r.node), Role::Sink);
    }
    let mut buffers = 0u64;
    for t in rec.trees() {
        assert_eq!(t.meta().builder, "level_cluster 1");
        for i in 0..t.len() {
            if t.role(i) == Role::Buffer {
                assert!(t.owned(i));
                buffers += 1;
            }
        }
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a count"
    )]
    let made = metric(&sink, "cts.build.buffers") as u64;
    assert_eq!(buffers, made);
    assert!(made > 5, "{made}");
    // The levels of the build are those of the report, the most of any tree.
    let levels = output(&report, "report")["trees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["levels"].as_u64().unwrap())
        .max()
        .unwrap();
    assert!(levels >= 2, "{levels}");
    assert_eq!(output(&report, "cts")["buffer_levels"], levels);
    assert_eq!(output(&report, "report")["buffer_levels"], levels);
    // The checks found nothing to warn about, and the build kept its limits.
    let c = codes(&sink);
    assert!(c.contains(&"CTS0010".to_owned()), "{c:?}");
    assert!(!c.iter().any(|x| x == "CTS0008" || x == "CTS0011"), "{c:?}");
}

/// A later edit puts a data cell on a clock buffer: the legalisation of the illegal cells moves
/// the data cell and keeps the clock buffer where it is, so the record stays true. A register
/// that is not legal may move: the repair can give it a larger cell.
#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "the design, the snapshot and the cells of the test"
)]
fn legalising_the_illegal_cells_keeps_the_clock_tree_cells() {
    use craft_db::{MasterRef, PlaceStatus};
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("check", "cts.check", &serde_json::json!({})),
        step("cts", "cts.build", &serde_json::json!({})),
    ]
    .concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &tail));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    let inst_of = |o: Obj| match o {
        Obj::Pin(p) => Some(*d.pins.inst.get(p.raw())),
        _ => None,
    };
    let tree = &rec.trees()[0];
    let node = |role: Role| {
        (0..tree.len())
            .filter(|&i| tree.role(i) == role)
            .find_map(|i| inst_of(tree.obj(i)))
            .unwrap()
    };
    let (buffer, flop) = (node(Role::Buffer), node(Role::Sink));
    let clock_cells: std::collections::BTreeSet<_> = (0..tree.len())
        .filter_map(|i| inst_of(tree.obj(i)))
        .collect();
    // Two small movable cells that are no part of the tree.
    let others: Vec<_> = (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .filter(|&i| {
            d.insts.is_alive(i)
                && !clock_cells.contains(&i)
                && *d.insts.status.get(i.raw()) == PlaceStatus::Placed
                && matches!(*d.insts.master.get(i.raw()), MasterRef::LibCell(_))
        })
        .take(2)
        .collect();
    assert_eq!(others.len(), 2);
    let reg = crate::synth_check::registry();
    let mut c = crate::synth_check::ctx(&reg, None, false);
    c.db = s.db().fork();
    let place_of = |d: &Design, i: craft_core::id::InstId| craft_core::geom::Point {
        x: *d.insts.x.get(i.raw()),
        y: *d.insts.y.get(i.raw()),
    };
    let at = |i: craft_core::id::InstId| place_of(d, i);
    let orient = |i: craft_core::id::InstId| *d.insts.orient.get(i.raw());
    let mut t = c.db.begin();
    t.place(
        others[0],
        at(buffer),
        orient(others[0]),
        PlaceStatus::Placed,
    )
    .unwrap();
    t.place(others[1], at(flop), orient(others[1]), PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("a data cell on each");
    crate::synth_check::call(
        &reg,
        &mut c,
        "place.legalize",
        serde_json::json!({"scope": "illegal"}),
    )
    .unwrap();
    let after = c.db.snapshot();
    let a = &after.design;
    assert_eq!(place_of(a, buffer), at(buffer));
    // The register is no cell of the tree: it moves with the cell on it.
    assert_ne!(place_of(a, flop), at(flop));
    assert_ne!(place_of(a, others[0]), at(buffer));
    assert!(ClockTreeRecord::of(a).unwrap().is_live());
    crate::synth_check::call(
        &reg,
        &mut c,
        "place.check",
        serde_json::json!({"require": "legal"}),
    )
    .unwrap();
}

/// The place of every instance by ID; new instances come after the ones that were there.
fn places(s: &Session) -> Vec<(i32, i32)> {
    let snap = s.db().snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i)))
        .collect()
}

/// The message of the first diagnostic with `code`.
fn message_of(sink: &Memory, code: &str) -> Option<String> {
    sink.0
        .lock()
        .unwrap()
        .events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } if diagnostic.code().as_str() == code => {
                Some(diagnostic.message.clone())
            }
            _ => None,
        })
}

/// The buffers keep the sites at their planned points and the cells they land on give way:
/// every buffer moves at most the snap to its site and row, the placed cells under and next to
/// the buffers move, and the placement stays legal; `CTS0028` gives the moves of both.
#[test]
fn the_buffers_keep_their_points_and_the_cells_they_land_on_move() {
    let dir = tempfile::tempdir().unwrap();
    let (before, ok, sink) = run(&flow_text(dir.path(), CELLS, ""));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let before = places(&before);
    let dir = tempfile::tempdir().unwrap();
    let tail = step("cts", "cts.build", &serde_json::json!({}));
    let (after, ok, sink) = run(&flow_text(dir.path(), &cells_on_a_given_wire(), &tail));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = after.db().snapshot();
    let (m, _) = sc_place::PlaceModel::build(&snap, &craft_kernel::Job::new(None)).unwrap();
    assert!(sc_place::check(&m, &m.objs.at, &m.objs.orient).is_legal());
    let after = places(&after);
    assert!(after.len() > before.len());
    let moved = before.iter().zip(&after).filter(|(a, b)| a != b).count();
    let fell_back = message_of(&sink, "CTS0025");
    assert!(fell_back.is_none(), "{fell_back:?}");
    let note = message_of(&sink, "CTS0028").expect("the note of the moves");
    // 14 of the 18 buffers take the sites at their points and 4 move up to 3.6 um, off points
    // that other buffers of the plan share (a placement that moves the placed cells only to
    // make room near a buffer leaves them a median 4.1 um and at most 21.8 um away).
    // The placed cells give way: the note counts every placed cell that moved. None leaves the
    // extent of the window of the buffer it gives way to (largest 45.5 um in the grown window of
    // 20 um, whose extent is 63.8 um); a cell that would take the room of another window of the
    // tile makes its buffer give up and the window grows.
    assert_eq!(
        note,
        format!(
            "14 of 18 clock cells took the site at their planned points (median move 1.8 um), 4 moved farther than a row where their point has no site: largest 3.6 um (`g1365`); {moved} other cells moved to make room: median 5.1 um, p95 35.9 um, largest 45.5 um"
        )
    );
    assert_eq!(moved, 293);
}

/// A clock cell past `cts.max_buffer_move_um` is the error `CTS0029` (not `CTS0021`, the bound
/// of the free sites), and the build changes nothing.
#[test]
fn a_clock_cell_past_the_bound_is_its_own_error_that_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let knobs = format!("{CELLS}\"cts.max_buffer_move_um\" = 0.0\n");
    let tail = step("cts", "cts.build", &serde_json::json!({}));
    let (s, ok, sink) = run(&flow_text(dir.path(), &knobs, &tail));
    assert!(!ok);
    assert!(!codes(&sink).contains(&"CTS0021".to_owned()));
    let e = message_of(&sink, "CTS0029").expect("the error of the bound");
    assert!(
        e.contains("lands on the nearest site clear of fixed objects and clock cells at ("),
        "{e}"
    );
    assert!(e.contains("above `cts.max_buffer_move_um` = 0"), "{e}");
    assert!(e.contains("clock cell `"), "{e}");
    assert!(e.contains("planned at ("), "{e}");
    let snap = s.db().snapshot();
    assert!(ClockTreeRecord::of(&snap.design).is_none_or(|r| !r.is_live() || r.trees().is_empty()));
}

/// The netlist view, the places of the instances and the record.
type Built = (
    std::collections::BTreeMap<String, Vec<String>>,
    Vec<(i32, i32)>,
    ClockTreeRecord,
);

/// The design and the record after the build, at `threads`.
fn at_threads(threads: u32) -> Built {
    let dir = tempfile::tempdir().unwrap();
    let knobs = format!("{CELLS}\"run.threads\" = {threads}\n");
    let (s, ok, sink) = run(&flow_text(
        dir.path(),
        &knobs,
        &step("cts", "cts.build", &serde_json::json!({})),
    ));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let view = craft_db::view::view(d, craft_db::view::ViewOpts::default());
    let places = (0..d.insts.len())
        .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i)))
        .collect();
    (view, places, ClockTreeRecord::of(d).unwrap().clone())
}

#[test]
fn build_is_the_same_at_1_2_and_8_threads() {
    let one = at_threads(1);
    for t in [2, 8] {
        let other = at_threads(t);
        assert!(one.0 == other.0, "netlist differs at {t} threads");
        assert!(one.1 == other.1, "placement differs at {t} threads");
        assert!(one.2 == other.2, "record differs at {t} threads");
    }
}

#[test]
fn a_failing_check_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (s0, ok0, _) = run(&flow_text(dir.path(), "", ""));
    assert!(ok0);
    let before = craft_db::view::view(
        &s0.db().snapshot().design,
        craft_db::view::ViewOpts::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let (s, ok, sink) = run(&flow_text(
        dir.path(),
        "",
        &step("cts", "cts.build", &serde_json::json!({})),
    ));
    assert!(!ok);
    let c = codes(&sink);
    assert!(c.contains(&"CTS0001".to_owned()), "{c:?}");
    let snap = s.db().snapshot();
    assert!(ClockTreeRecord::of(&snap.design).is_none());
    let after = craft_db::view::view(&snap.design, craft_db::view::ViewOpts::default());
    assert!(before == after, "the failed build changed the netlist");
}

/// The build names the skew groups, balance points and exceptions it does not use (`CTS0033`),
/// keeps them in the record, and says nothing about them when there are none.
#[test]
fn the_build_names_the_user_data_it_does_not_use() {
    let build = step("cts", "cts.build", &serde_json::json!({}));
    let dir = tempfile::tempdir().unwrap();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &build));
    assert!(ok);
    assert_eq!(message_of(&sink, "CTS0033"), None);
    let d = &s.db().snapshot().design;
    let mut pins: Vec<String> = register_clock_pins(d)
        .iter()
        .take(7)
        .map(|p| format!("{}/CLK", d.inst_name(*d.pins.inst.get(p.raw()))))
        .collect();
    pins.sort();

    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step(
            "group",
            "cts.group",
            &serde_json::json!({"name": "low", "pins": [pins[0]]}),
        ),
        step(
            "balance",
            "cts.balance_point",
            &serde_json::json!({"pin": pins[1], "offset_ps": 20.0}),
        ),
        step(
            "exclude",
            "cts.exclude",
            &serde_json::json!({"pins": pins[2..7]}),
        ),
        build,
    ]
    .concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &tail));
    assert!(ok);
    assert_eq!(
        message_of(&sink, "CTS0033").unwrap(),
        format!(
            "the build does not use the user data of the clock tree record: skew groups (1: low), balance points (1: {}), exceptions (5: {}, ...)",
            pins[1],
            pins[2..6].join(", ")
        )
    );
    let snap = s.db().snapshot();
    let user = ClockTreeRecord::of(&snap.design).unwrap().user_arc();
    assert_eq!(user.exclude, pins[2..7]);
    assert_eq!(user.balance_points.len(), 1);
    assert_eq!(user.groups.len(), 1);
}

/// The rounds of `cts.refine` after the build, with no sizing for area after them: the latency
/// the timer gives does not grow, the skew stays within its bound, every register stays a sink
/// of the record and the placement stays legal.
#[test]
fn refine_keeps_the_bounds_and_the_trees() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step("refine", "cts.refine", &serde_json::json!({})),
        step(
            "legal",
            "place.check",
            &serde_json::json!({"require": "legal"}),
        ),
    ]
    .concat();
    let (s, report, sink) = run_report(&flow_text(dir.path(), &no_target(), &tail));
    assert!(report.ok, "{:#?}", sink.0.lock().unwrap().events);
    // The state returned is the lowest of the states the timer measured within the slew
    // limit: the worst tracking error, then the 95th percentile, then the skew over all trees.
    let out = output(&report, "refine");
    let track = |f: &serde_json::Value| {
        (
            f["track_worst_ps"].as_f64().unwrap(),
            f["track_p95_ps"].as_f64().unwrap(),
            f["skew_ps"].as_f64().unwrap(),
        )
    };
    let limit = out["max_slew_ps"].as_f64().unwrap();
    let end = track(&out["after"]);
    let mut seen = 0;
    for p in out["passes"].as_array().unwrap() {
        if p["after"]["slew_max_ps"].as_f64().unwrap() > limit {
            continue;
        }
        let t = track(&p["after"]);
        assert!(
            end.0
                .total_cmp(&t.0)
                .then(end.1.total_cmp(&t.1))
                .then(end.2.total_cmp(&t.2))
                .is_le()
                || !p["kept"].as_bool().unwrap(),
            "the result {end:?} is above a kept state {t:?}"
        );
        seen += 1;
    }
    assert!(seen > 0);
    // The figures go down: the skew, or the skew stays and the tracking error.
    let (k0, k1) = (
        metric(&sink, "cts.refine.skew_start_ps"),
        metric(&sink, "cts.refine.skew_ps"),
    );
    let (w0, w1) = (
        metric(&sink, "cts.refine.track_worst_start_ps"),
        metric(&sink, "cts.refine.track_worst_ps"),
    );
    let (p0, p1) = (
        metric(&sink, "cts.refine.track_p95_start_ps"),
        metric(&sink, "cts.refine.track_p95_ps"),
    );
    assert!(w0 > 0.0, "{w0}");
    assert!(
        w1.total_cmp(&w0)
            .then(p1.total_cmp(&p0))
            .then(k1.total_cmp(&k0))
            .is_le(),
        "skew {k0} to {k1}, worst {w0} to {w1}, p95 {p0} to {p1}"
    );
    // On this design no pass lowers the worst tracking error, so none is kept: a pass that
    // lowers only the skew is refused.
    let kept = out["passes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kept"].as_bool().unwrap())
        .count();
    assert!(
        (metric(&sink, "cts.refine.passes_kept") - f64::from(u32::try_from(kept).unwrap())).abs()
            < 1e-9
    );
    let bound = metric(&sink, "cts.refine.skew_bound_ps");
    assert!((bound - metric(&sink, "cts.refine.skew_start_ps")).abs() < 1e-9);
    let c = codes(&sink);
    assert!(c.contains(&"CTS0016".to_owned()), "{c:?}");
    assert!(!c.iter().any(|x| x == "CTR0101"), "{c:?}");
    let snap = s.db().snapshot();
    let rec = ClockTreeRecord::of(&snap.design).unwrap();
    assert!(rec.is_live());
    for p in register_clock_pins(&snap.design) {
        let r = rec.find(Obj::Pin(p)).unwrap();
        assert_eq!(rec.trees()[r.tree as usize].role(r.node), Role::Sink);
    }
}

/// The knobs of `CELLS` with no target of the tracking error.
fn no_target() -> String {
    format!("{CELLS}\"cts.refine.track_target_pct\" = 0.0\n")
}

/// After the rounds, sizing for area goes on while the tracking error stays below its target
/// (#1791). On the tree of this design: with no target or one of 5 % the tree keeps its area
/// (with 5 % the passes for area are tried and none is kept), with one of 10 % it gets smaller,
/// the error stays below the target and the skew within the bound. The result is the same at 1
/// and 8 threads. The design is one of the generated ones whose tree behaves so on the given
/// clock wire (seeds 4 and 6 of the first 16); on the tree of most others no pass for area is
/// proposed with a target of 5 %, so the test would not see one refused.
#[test]
fn refine_saves_area_below_the_tracking_target() {
    let refine = |pct: f64, threads: u32| {
        let dir = tempfile::tempdir().unwrap();
        let knobs = format!(
            "{}\"cts.refine.track_target_pct\" = {pct:?}\n\"run.threads\" = {threads}\n",
            cells_on_a_given_wire()
        );
        let tail = [
            step("cts", "cts.build", &serde_json::json!({})),
            "knobs = { cts.cells = [\"sky130_fd_sc_hd__clkbuf_8\"] }\n".to_owned(),
            step("refine", "cts.refine", &serde_json::json!({})),
            step(
                "legal",
                "place.check",
                &serde_json::json!({"require": "legal"}),
            ),
        ]
        .concat();
        let text = flow_on(
            dir.path(),
            &generated::verilog(5000, 6),
            &generated::sdc(2000),
            &knobs,
            &tail,
        );
        let (_, report, sink) = run_report(&text);
        assert!(report.ok, "{:#?}", sink.0.lock().unwrap().events);
        output(&report, "refine").clone()
    };
    // The passes of sizing for area after the rounds: whether each was kept.
    let area = |o: &serde_json::Value| -> Vec<bool> {
        let all = o["passes"].as_array().unwrap();
        all.iter()
            .filter(|p| p["pass"] == "area")
            .map(|p| p["kept"].as_bool().unwrap())
            .collect()
    };
    let (off, low, on) = (refine(0.0, 8), refine(5.0, 8), refine(10.0, 8));
    assert_eq!(area(&off), Vec::<bool>::new());
    assert!(
        !area(&low).is_empty() && !area(&low).contains(&true),
        "{low:#}"
    );
    assert_eq!(low["after"], off["after"]);
    assert!(area(&on).contains(&true), "{on:#}");
    let f = |o: &serde_json::Value, k: &str| o["after"][k].as_f64().unwrap();
    assert!(f(&on, "area_um2") < f(&off, "area_um2"), "{on:#}");
    let target = 0.1 * on["before"]["latency_max_ps"].as_f64().unwrap();
    assert!(f(&on, "track_worst_ps") <= target, "{on:#}");
    assert!(f(&on, "track_p95_ps") <= target, "{on:#}");
    assert!(
        f(&on, "skew_ps") <= on["max_skew_ps"].as_f64().unwrap(),
        "{on:#}"
    );
    assert!(f(&on, "slew_max_ps") <= on["max_slew_ps"].as_f64().unwrap());
    assert_eq!(on["passes"], refine(10.0, 1)["passes"]);
}

/// The skew and the latency the model predicts for the moves of a pass are what the timer
/// measures after them: the model times every stage per edge, a port root as an ideal source
/// and each sink at the thresholds of its pin, as the timer does. A model on one slew for both
/// edges, or with no wire from the port, is 20 ps off in skew on this design. The refinement
/// runs one pass with a prediction on this design; the test checks every pass there is.
#[test]
fn refine_predicts_what_the_timer_measures() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step("refine", "cts.refine", &serde_json::json!({})),
    ]
    .concat();
    let (_, report, sink) = run_report(&flow_text(dir.path(), CELLS, &tail));
    assert!(report.ok, "{:#?}", sink.0.lock().unwrap().events);
    let out = output(&report, "refine");
    let mut seen = 0;
    for p in out["passes"].as_array().unwrap() {
        let Some(pred) = p["predicted"].as_object() else {
            continue;
        };
        let (skew, lat) = (
            p["after"]["skew_ps"].as_f64().unwrap(),
            p["after"]["latency_max_ps"].as_f64().unwrap(),
        );
        let (ps, pl) = (
            pred["skew_ps"].as_f64().unwrap(),
            pred["latency_max_ps"].as_f64().unwrap(),
        );
        assert!(
            (ps - skew).abs() < 5.0 && (pl - lat).abs() < 5.0,
            "{} pass: skew predicted {ps}, measured {skew}; latency predicted {pl}, measured {lat}",
            p["pass"]
        );
        seen += 1;
    }
    assert!(seen >= 1, "{seen} passes with a prediction");
}

/// The design and the record after the build and the refinement, at `threads`.
fn refined_at(threads: u32) -> Built {
    let dir = tempfile::tempdir().unwrap();
    let knobs = format!("{CELLS}\"run.threads\" = {threads}\n");
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step("refine", "cts.refine", &serde_json::json!({})),
    ]
    .concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), &knobs, &tail));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let view = craft_db::view::view(d, craft_db::view::ViewOpts::default());
    let places = (0..d.insts.len())
        .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i)))
        .collect();
    (view, places, ClockTreeRecord::of(d).unwrap().clone())
}

#[test]
fn refine_is_the_same_at_1_and_8_threads() {
    let one = refined_at(1);
    let other = refined_at(8);
    assert!(one.0 == other.0, "netlist differs at 8 threads");
    assert!(one.1 == other.1, "placement differs at 8 threads");
    assert!(one.2 == other.2, "record differs at 8 threads");
}

/// A clock tree record dropped by a placement that moves the sinks: the refinement is
/// `CTR0201` and changes nothing.
#[test]
fn refine_of_a_dropped_record_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let head = [
        step("cts", "cts.build", &serde_json::json!({})),
        step(
            "again",
            "place.legalize",
            &serde_json::json!({"scope": "all"}),
        ),
    ]
    .concat();
    let (s0, ok0, _) = run(&flow_text(dir.path(), CELLS, &head));
    assert!(ok0);
    let before = craft_db::view::view(
        &s0.db().snapshot().design,
        craft_db::view::ViewOpts::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let tail = [head, step("refine", "cts.refine", &serde_json::json!({}))].concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &tail));
    assert!(!ok);
    let c = codes(&sink);
    assert!(c.contains(&"CTR0201".to_owned()), "{c:?}");
    let after = craft_db::view::view(
        &s.db().snapshot().design,
        craft_db::view::ViewOpts::default(),
    );
    assert!(before == after, "the failed refinement changed the netlist");
}

/// The stage of a built clock buffer per sink, on the Steiner wire model of the placed design:
/// the same load, delay and worst slew as the stage estimate; each sink has a wire delay, the
/// farthest sink the largest, and the worst slew at the farthest; with a lumped stage every
/// sink has no wire delay and the output slew; the clock wire is the unit RC of the clock nets.
#[test]
#[allow(
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "short names of the design, timer and nodes; exact slews and lumped wires; one flow"
)]
fn the_stage_detail_has_the_wire_of_each_sink() {
    let dir = tempfile::tempdir().unwrap();
    let (s, ok, sink) = run(&flow_text(
        dir.path(),
        CELLS,
        &step("cts", "cts.build", &serde_json::json!({})),
    ));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    let mut tk = sc_timing::TimingKnobs::default();
    "steiner".clone_into(&mut tk.wire);
    // The clock nets on a wire of ten times the resistance and twice the capacitance of the
    // signal wire, per um.
    let wk = sc_timing::WireKnobs {
        signal_r_kohm_per_um: 0.001,
        signal_c_ff_per_um: 0.2,
        clock_r_kohm_per_um: 0.01,
        clock_c_ff_per_um: 0.4,
        ..sc_timing::WireKnobs::default()
    };
    let place = craft_db::DesignPlacement::of(s.db().id(), &snap);
    let mut para = sc_timing::Estimator::new();
    let job = craft_kernel::Job::new(None);
    let (t, _) = sc_timing::Timer::from_db(s.db(), &place, &mut para, &tk, &wk, &job).unwrap();
    // A buffer that drives registers: its sinks at their pins.
    let tree = &rec.trees()[0];
    // The loads of node `i`, through Steiner points.
    let loads = |i: u32| {
        let mut out = Vec::new();
        let mut stack: Vec<u32> = tree.children(i).collect();
        while let Some(c) = stack.pop() {
            if tree.role(c) == Role::Steiner {
                stack.extend(tree.children(c));
            } else {
                out.push(c);
            }
        }
        out.sort_unstable();
        out
    };
    let b = (0..tree.len())
        .find(|&i| {
            let l = loads(i);
            tree.role(i) == Role::Buffer
                && l.len() > 3
                && l.iter().all(|&c| tree.role(c) == Role::Sink)
        })
        .unwrap();
    let Obj::Pin(inp) = tree.obj(b) else {
        panic!("a buffer node is a pin")
    };
    let inst = *d.pins.inst.get(inp.raw());
    let craft_db::MasterRef::LibCell(cell) = *d.insts.master.get(inst.raw()) else {
        panic!("a buffer is a cell")
    };
    let out = d
        .pins_of(inst)
        .into_iter()
        .find(|&p| p != inp)
        .and_then(|p| t.leaf_pin(sc_timing::Scenario(0), p, &place))
        .and_then(|l| l.at)
        .unwrap();
    let sinks: Vec<sc_timing::stage::StageSink> = loads(b)
        .into_iter()
        .map(|c| {
            let Obj::Pin(p) = tree.obj(c) else {
                panic!("a sink is a pin")
            };
            let l = t.leaf_pin(sc_timing::Scenario(0), p, &place).unwrap();
            sc_timing::stage::StageSink {
                at: l.at.unwrap(),
                cap_ff: l.cap_ff,
                pin: None,
            }
        })
        .collect();
    // The estimate and the worst wire delay and slew of each sink over the edges.
    let stage = |wire: StageWire| {
        let d = t
            .stage_calc(sc_timing::Scenario(0), wire)
            .unwrap()
            .stage_detail(cell, out, &sinks, 80.0)
            .unwrap();
        let mut w = Vec::new();
        d.worst_sinks(&mut w);
        (
            d.est(),
            w.iter()
                .map(|x| (x.delay_ps, x.slew_ps))
                .collect::<Vec<_>>(),
        )
    };
    let (e, per) = stage(StageWire::Signal);
    assert_eq!(
        e,
        t.stage_estimate(sc_timing::Scenario(0), cell, out, &sinks, 80.0, false)
            .unwrap()
    );
    assert_eq!(per.len(), sinks.len());
    let dist = |k: usize| {
        let a = sinks[k].at;
        (i64::from(a.x) - i64::from(out.x)).abs() + (i64::from(a.y) - i64::from(out.y)).abs()
    };
    let far = (0..sinks.len()).max_by_key(|&k| (dist(k), k)).unwrap();
    let near = (0..sinks.len()).min_by_key(|&k| (dist(k), k)).unwrap();
    assert!(per.iter().all(|x| x.0 > 0.0), "{per:?}");
    assert!(per[far].0 > per[near].0, "{per:?}");
    assert!(per[far].1 > per[near].1, "{per:?}");
    // The worst slew of the stage is that of a sink: the slews only grow along the wire.
    let max = per.iter().map(|x| x.1).fold(0.0, f64::max);
    assert_eq!(max, e.worst_slew_ps, "{per:?}");
    // The lumped stage: no wire delay, and every sink has the output slew, the worst.
    let (l, lumped) = stage(StageWire::Lumped);
    assert!(
        lumped.iter().all(|x| x.0 == 0.0 && x.1 == l.worst_slew_ps),
        "{lumped:?}"
    );
    // The clock wire is the one of the clock nets: more delay at every sink and more load,
    // and the unit RC per database unit of the knobs.
    let (c, clock) = stage(StageWire::Clock);
    assert!(c.load_ff > e.load_ff, "{c:?} {e:?}");
    assert!(clock.iter().zip(&per).all(|(a, b)| a.0 > b.0), "{clock:?}");
    let dbu = t.dbu_per_um().unwrap();
    let rc = |w: StageWire| {
        t.stage_calc(sc_timing::Scenario(0), w)
            .unwrap()
            .wire_rc_per_dbu()
    };
    let (r, cap) = rc(StageWire::Clock).unwrap();
    assert!((r * dbu - 0.01).abs() < 1e-12 && (cap * dbu - 0.4).abs() < 1e-12);
    let (r, cap) = rc(StageWire::Signal).unwrap();
    assert!((r * dbu - 0.001).abs() < 1e-12 && (cap * dbu - 0.2).abs() < 1e-12);
    assert_eq!(rc(StageWire::Lumped), None);
    // The stage of the cell as a driver has the same wire.
    let out_pin = t
        .buffer_timing(sc_timing::Scenario(0), cell)
        .unwrap()
        .out_pin;
    let dd = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Clock)
        .unwrap()
        .driver_stage_detail(cell, out_pin, sc_buffer::NO_DRIVER, out, &sinks)
        .unwrap();
    let mut drv = Vec::new();
    dd.worst_sinks(&mut drv);
    assert_eq!(dd.est().load_ff, c.load_ff);
    assert_eq!(drv.len(), sinks.len());
    // Both calls read the cell at the transition limit of its input, not at 80 ps: the sink
    // waveform depends on the slew of the driver, so the clock wire is compared with the signal
    // wire of the same driver stage.
    let sig = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Signal)
        .unwrap()
        .driver_stage_detail(cell, out_pin, sc_buffer::NO_DRIVER, out, &sinks)
        .unwrap();
    let mut sdrv = Vec::new();
    sig.worst_sinks(&mut sdrv);
    assert!(
        drv.iter().zip(&sdrv).all(|(a, b)| a.delay_ps > b.delay_ps),
        "{drv:?} {sdrv:?}"
    );
}

/// With no `wire.*` value set a net of a built clock tree has one capacitance everywhere: the
/// clock row of the kit times its Steiner length in the trees of the timer, in the file of
/// `io.write_spef` and in the stage of the clock wire that `cts.build` and `cts.refine` plan
/// with, and `cts.build` states the same rate for its model (`CTS0010`).
#[test]
fn a_built_clock_net_has_the_clock_row_in_the_timer_the_spef_and_the_stage_model() {
    let dir = tempfile::tempdir().unwrap();
    let spef = dir.path().join("out.spef");
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step("spef", "io.write_spef", &serde_json::json!({"path": spef})),
    ]
    .concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &tail));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let row = sc_timing::wire::c_table::clock_c_for_library("sky130_fd_sc_hd__tt_025C_1v80")
        .unwrap()
        .unwrap();
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-9 * b.abs();

    let snap = s.db().snapshot();
    let tk = sc_timing::TimingKnobs {
        wire: "steiner".to_owned(),
        clocks: "propagated".to_owned(),
        ..sc_timing::TimingKnobs::default()
    };
    let wk = sc_timing::WireKnobs::default();
    let place = craft_db::DesignPlacement::of(s.db().id(), &snap);
    let mut para = sc_timing::Estimator::new();
    let job = craft_kernel::Job::new(None);
    let (t, _) = sc_timing::Timer::from_db(s.db(), &place, &mut para, &tk, &wk, &job).unwrap();

    // The stage model on the clock wire.
    let (_, c) = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Clock)
        .unwrap()
        .wire_rc_per_dbu()
        .unwrap();
    assert!(close(c * t.dbu_per_um().unwrap(), row), "{c}");

    // The model of the builder, as its note states it.
    let said: f64 = sink
        .0
        .lock()
        .unwrap()
        .events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } if diagnostic.code().as_str() == "CTS0010" => {
                let m = &diagnostic.message;
                let (head, _) = m.split_once(" fF per um")?;
                head.rsplit(' ').next()?.parse().ok()
            }
            _ => None,
        })
        .unwrap();
    assert!(close(said, row), "{said}");

    // The timer and the file, net by net.
    let text = std::fs::read(&spef).unwrap();
    let (file, _) = sc_spef::read(&text, "out.spef").unwrap();
    let written: std::collections::BTreeMap<String, f64> = file
        .nets
        .iter()
        .map(|n| (n.name.replace('\\', ""), n.caps.iter().map(|c| c.ff).sum()))
        .collect();
    let p = t.net_parasitics(&place).unwrap().unwrap();
    let mut nets = 0;
    for n in &p.nets {
        if !t.clock_net().is_member(n.pins[0]) || n.tree.length() == 0 {
            continue;
        }
        #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
        let want = row * n.tree.length() as f64 / p.dbu_per_um;
        let name = t.net_name(n.net);
        let timed: f64 = n.rc.edge_c.iter().sum();
        assert!(close(timed, want), "{name}: {timed} {want}");
        assert!(
            close(written[&name], want),
            "{name}: {} {want}",
            written[&name]
        );
        nets += 1;
    }
    assert!(nets > 3, "{nets} clock nets");
    assert!(!codes(&sink).contains(&"TIM0463".to_owned()));
}

/// A kit without a clock row: the builder takes the rates of the signal wires for its clock
/// wire and says so, once per command. The library is the one of the kit under another name.
#[test]
fn the_builder_says_that_the_clock_takes_the_signal_rates() {
    let dir = tempfile::tempdir().unwrap();
    let lib = "sky130_fd_sc_hd__tt_025C_1v80";
    let text =
        std::fs::read_to_string(craft_testdata::sky130_hd().join(format!("{lib}.lib"))).unwrap();
    let other = dir.path().join("other.lib");
    std::fs::write(&other, text.replacen(lib, "other_kit", 1)).unwrap();
    let tail = step("check", "cts.check", &serde_json::json!({}));
    let flow = flow_text(dir.path(), CELLS, &tail);
    let path = craft_testdata::sky130_hd().join(format!("{lib}.lib"));
    let flow = flow.replace(&path.display().to_string(), &other.display().to_string());
    let (_, ok, sink) = run(&flow);
    let g = sink.0.lock().unwrap();
    assert!(ok, "{:#?}", g.events);
    let notes: Vec<&str> = g
        .events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } if diagnostic.code().as_str() == "TIM0463" => {
                Some(diagnostic.message.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with(
            "library `other_kit` has no capacitance of clock nets and no `wire.clock_*` knob is \
             set; clock nets take the rates per um of signal wires: "
        ),
        "{}",
        notes[0]
    );
}

/// The three clock tree steps, as the corpus flow runs them.
fn check_build_report() -> String {
    [
        step("check", "cts.check", &serde_json::json!({})),
        step("cts", "cts.build", &serde_json::json!({})),
        step("report", "cts.report", &serde_json::json!({})),
    ]
    .concat()
}

fn output<'a>(r: &'a sc_app::session::RunReport, path: &str) -> &'a serde_json::Value {
    &r.outputs.iter().find(|o| o.0 == path).unwrap().1
}

/// Eight registers: `f0` to `f3` on the clock port, `f4` to `f7` behind the inverter `ci`.
/// Worked by hand: `f4` to `f7` have the clock sense `Fall` (one inverter from the port), `f0`
/// to `f3` have `Rise`. The tree of the port has five leaves (four registers and the input of
/// `ci`), the tree of `ci/Y` has four, and `ci` is the only inverter left.
const INVERTED: &str = "module top (clk, d, q);
  input clk; input [7:0] d; output [7:0] q; wire nclk;
  sky130_fd_sc_hd__clkinv_1 ci (.A(clk), .Y(nclk));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(d[0]), .CLK(clk), .Q(q[0]));
  sky130_fd_sc_hd__dfxtp_1 f1 (.D(d[1]), .CLK(clk), .Q(q[1]));
  sky130_fd_sc_hd__dfxtp_1 f2 (.D(d[2]), .CLK(clk), .Q(q[2]));
  sky130_fd_sc_hd__dfxtp_1 f3 (.D(d[3]), .CLK(clk), .Q(q[3]));
  sky130_fd_sc_hd__dfxtp_1 f4 (.D(d[4]), .CLK(nclk), .Q(q[4]));
  sky130_fd_sc_hd__dfxtp_1 f5 (.D(d[5]), .CLK(nclk), .Q(q[5]));
  sky130_fd_sc_hd__dfxtp_1 f6 (.D(d[6]), .CLK(nclk), .Q(q[6]));
  sky130_fd_sc_hd__dfxtp_1 f7 (.D(d[7]), .CLK(nclk), .Q(q[7]));
endmodule
";

const INVERTED_SDC: &str = "set_units -time ns -capacitance pF
create_clock -name clk -period 2 [get_ports clk]
set_input_transition 0.1 [all_inputs]
set_input_delay 0.2 -clock clk [get_ports {d[*]}]
set_output_delay 0.2 -clock clk [get_ports {q[*]}]
set_load 0.01 [all_outputs]
";

/// The clock pins with their sense and their latest latency of the edge at the pin that is a
/// rising one, by the timer on propagated clocks with Steiner wires.
fn senses(s: &Session) -> Vec<(String, sc_timing::types::Rf, f64)> {
    let snap = s.db().snapshot();
    let mut tk = sc_timing::TimingKnobs::default();
    "steiner".clone_into(&mut tk.wire);
    "propagated".clone_into(&mut tk.clocks);
    let wk = sc_timing::WireKnobs::default();
    let place = craft_db::DesignPlacement::of(s.db().id(), &snap);
    let mut para = sc_timing::Estimator::new();
    let job = craft_kernel::Job::new(None);
    let (mut t, _) = sc_timing::Timer::from_db(s.db(), &place, &mut para, &tk, &wk, &job).unwrap();
    let sinks = t.clock_latency(sc_timing::Scenario(0), &job).unwrap();
    let mut out: Vec<_> = sinks
        .iter()
        .map(|x| (t.name(x.pin), x.pol, x.network[1][0]))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "short names of the session, report and codes"
)]
fn sinks_behind_an_inverter_keep_their_sense_and_are_balanced() {
    use sc_timing::types::Rf;
    let dir = tempfile::tempdir().unwrap();
    let (s, r, sink) = run_report(&flow_on(
        dir.path(),
        INVERTED,
        INVERTED_SDC,
        CELLS,
        &check_build_report(),
    ));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let c = codes(&sink);
    assert!(c.contains(&"CTS0019".to_owned()), "{c:?}");

    let snap = s.db().snapshot();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    assert_eq!(rec.trees().len(), 2);
    // Pins sort before ports: the tree of the inverter output comes first.
    let (below, top) = (&rec.trees()[0], &rec.trees()[1]);
    let name = |o: Obj| sc_ctree::netlist::obj_name(d, o);
    assert_eq!(name(below.root()), "ci/Y");
    assert_eq!(name(top.root()), "clk");
    let leaves = |t: &sc_ctree::Tree, role: Role| -> Vec<String> {
        let mut v: Vec<String> = (0..t.len())
            .filter(|&i| t.role(i) == role)
            .map(|i| name(t.obj(i)))
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        leaves(below, Role::Sink),
        ["f4/CLK", "f5/CLK", "f6/CLK", "f7/CLK"]
    );
    assert_eq!(
        leaves(top, Role::Sink),
        ["f0/CLK", "f1/CLK", "f2/CLK", "f3/CLK"]
    );
    assert_eq!(leaves(top, Role::Gate), ["ci/A"]);

    let got = senses(&s);
    let names: Vec<&str> = got.iter().map(|g| g.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "f0/CLK", "f1/CLK", "f2/CLK", "f3/CLK", "f4/CLK", "f5/CLK", "f6/CLK", "f7/CLK"
        ]
    );
    for (n, pol, _) in &got {
        let want = if ["f4/CLK", "f5/CLK", "f6/CLK", "f7/CLK"].contains(&n.as_str()) {
            Rf::Fall
        } else {
            Rf::Rise
        };
        assert_eq!(*pol, want, "{n}");
    }
    // One latency target: the two groups meet within a buffer stage (about 100 ps on sky130),
    // although the inverted group has one cell more on its path.
    let lat = |lo: usize, hi: usize| {
        let v: Vec<f64> = got[lo..hi].iter().map(|g| g.2).collect();
        (
            v.iter().copied().fold(f64::INFINITY, f64::min),
            v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        )
    };
    let (t_lo, t_hi) = lat(0, 4);
    let (i_lo, i_hi) = lat(4, 8);
    assert!(t_lo > 0.0 && i_lo > 0.0, "{got:?}");
    let spread = t_hi.max(i_hi) - t_lo.min(i_lo);
    assert!(spread < 100.0, "{spread} ps: {got:?}");

    // The report has both groups, each its own tree.
    let rep = output(&r, "report");
    let trees = rep["trees"].as_array().unwrap();
    assert_eq!(trees.len(), 2);
    assert_eq!(trees[0]["root"], "ci/Y");
    assert_eq!(trees[0]["parent_gate"], "ci/A");
    assert_eq!(trees[0]["sinks"], 4);
    assert_eq!(trees[1]["sinks"], 4);
    assert_eq!(trees[1]["gates"], 1);
}

#[test]
fn the_inverted_case_is_the_same_at_1_and_8_threads() {
    let at = |threads: u32| {
        let dir = tempfile::tempdir().unwrap();
        let knobs = format!("{CELLS}\"run.threads\" = {threads}\n");
        let (s, r, sink) = run_report(&flow_on(
            dir.path(),
            INVERTED,
            INVERTED_SDC,
            &knobs,
            &check_build_report(),
        ));
        assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
        let d = s.db().snapshot().design;
        let rec = ClockTreeRecord::of(&d).unwrap().clone();
        (
            craft_db::view::view(&d, craft_db::view::ViewOpts::default()),
            rec,
        )
    };
    let (a, b) = (at(1), at(8));
    assert!(a.0 == b.0, "the netlist differs");
    assert!(a.1 == b.1, "the record differs");
}

/// The kept inverter stays when the trees are taken out: it is no repeater of the record.
#[test]
fn remove_after_the_build_keeps_the_inverter() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step("remove", "cts.remove", &serde_json::json!({})),
    ]
    .concat();
    let (s, r, sink) = run_report(&flow_on(dir.path(), INVERTED, INVERTED_SDC, CELLS, &tail));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let got = senses(&s);
    assert_eq!(
        got.iter()
            .filter(|g| g.1 == sc_timing::types::Rf::Fall)
            .count(),
        4
    );
}

/// No register and only a virtual clock: nothing to build, and each step says so.
#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "short names of the session, report and codes"
)]
fn a_design_with_no_register_has_no_tree_to_build() {
    let v = "module top (a, y); input a; output y;
  sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y));
endmodule
";
    let sdc = "set_units -time ns -capacitance pF
create_clock -name v -period 2
set_input_delay 0.1 -clock v [get_ports a]
set_output_delay 0.1 -clock v [get_ports y]
";
    let dir = tempfile::tempdir().unwrap();
    let (s, r, sink) = run_report(&flow_on(dir.path(), v, sdc, CELLS, &check_build_report()));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let c = codes(&sink);
    assert_eq!(c.iter().filter(|x| *x == "CTS0018").count(), 2, "{c:?}");
    assert!(c.contains(&"CTR0306".to_owned()), "{c:?}");
    assert!(!c.contains(&"CTR0004".to_owned()), "{c:?}");
    assert_eq!(output(&r, "check")["trees"], 0);
    assert_eq!(output(&r, "cts")["buffers"], 0);
    assert_eq!(output(&r, "report")["trees"], serde_json::json!([]));
    let d = s.db().snapshot().design;
    assert!(ClockTreeRecord::of(&d).unwrap().is_live());
}

/// No register and the only clock on an output port: nothing to build either.
#[test]
fn a_design_with_no_register_and_a_clock_on_an_output_port_has_no_tree_to_build() {
    let v = "module top (a, y); input a; output y;
  sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y));
endmodule
";
    let sdc = "set_units -time ns -capacitance pF
create_clock -name c -period 2 [get_ports y]
";
    let dir = tempfile::tempdir().unwrap();
    let (_, r, sink) = run_report(&flow_on(dir.path(), v, sdc, CELLS, &check_build_report()));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let c = codes(&sink);
    assert_eq!(c.iter().filter(|x| *x == "CTS0018").count(), 2, "{c:?}");
    assert!(!c.contains(&"CTR0010".to_owned()), "{c:?}");
    assert_eq!(output(&r, "report")["trees"], serde_json::json!([]));
}

/// Registers and only a virtual clock: the constraints are wrong, so the error stays.
#[test]
fn registers_with_only_a_virtual_clock_stay_an_error() {
    let sdc = "set_units -time ns -capacitance pF
create_clock -name v -period 2
";
    let dir = tempfile::tempdir().unwrap();
    let (_, ok, sink) = run(&flow_on(
        dir.path(),
        INVERTED,
        sdc,
        CELLS,
        &step("check", "cts.check", &serde_json::json!({})),
    ));
    assert!(!ok);
    let c = codes(&sink);
    assert!(c.contains(&"CTR0004".to_owned()), "{c:?}");
    assert!(!c.contains(&"CTS0018".to_owned()), "{c:?}");
    // The error of the trace is in the diagnostics of each command that traces the clocks.
    let reg = crate::synth_check::registry();
    for name in ["cts.adopt", "cts.check", "cts.build"] {
        let listed = reg.command(name).unwrap().meta().diagnostics;
        assert!(listed.contains(&"CTR0004"), "{name}: {listed:?}");
    }
}

/// A generated clock on an output port driven by a register: the port is a load, so the clock
/// has no tree and the register output stays the only driver of its net.
#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "short names of the session, report and codes"
)]
fn a_generated_clock_on_an_output_port_has_no_tree() {
    let v = "module top (clk, d, sck, q);
  input clk, d; output sck; output [1:0] q;
  sky130_fd_sc_hd__dfxtp_1 fs (.D(d), .CLK(clk), .Q(sck));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(d), .CLK(clk), .Q(q[0]));
  sky130_fd_sc_hd__dfxtp_1 f1 (.D(sck), .CLK(clk), .Q(q[1]));
endmodule
";
    let sdc = "set_units -time ns -capacitance pF
create_clock -name clk -period 2 [get_ports clk]
create_generated_clock -name spi -source [get_ports clk] -divide_by 2 [get_ports sck]
set_input_delay 0.2 -clock clk [get_ports d]
set_output_delay 0.2 -clock clk [get_ports q*]
";
    let knobs = format!("{CELLS}\"timing.clocks\" = \"propagated\"\n");
    let dir = tempfile::tempdir().unwrap();
    let (s, r, sink) = run_report(&flow_on(dir.path(), v, sdc, &knobs, &check_build_report()));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let c = codes(&sink);
    assert!(c.contains(&"CTR0009".to_owned()), "{c:?}");
    assert!(!c.contains(&"CTS0015".to_owned()), "{c:?}");
    assert!(!c.contains(&"CTR0305".to_owned()), "{c:?}");
    let rep = output(&r, "report");
    let trees = rep["trees"].as_array().unwrap();
    assert_eq!(trees.len(), 1);
    assert_eq!(trees[0]["root"], "clk");
    assert_eq!(trees[0]["clocks"], serde_json::json!(["clk"]));
    let l = &trees[0]["latency"][0];
    assert_eq!(
        (&l["propagated"], &l["sinks"]),
        (&serde_json::json!(true), &serde_json::json!(3))
    );
    assert!(l["rise"]["max_latency"].as_f64().unwrap() > 0.0);
    // `fs/Q` stays on the net of the port and of `f1/D`.
    let d = s.db().snapshot().design;
    let mut drivers = 0;
    for p in 0..d.pins.len() {
        let pin = craft_core::id::PinId::new(p);
        if d.pins.is_alive(pin)
            && sc_ctree::netlist::obj_name(&d, Obj::Pin(pin)) == "fs/Q"
            && (*d.pins.net.get(p)).is_some()
        {
            drivers += 1;
        }
    }
    assert_eq!(drivers, 1);
}

/// With Steiner wires on propagated clocks, the latency and skew of `cts.report`, which times the
/// clock network alone, are those of `timing.clock_skew`, which runs the full timer, bit for bit.
#[test]
fn the_report_with_wires_equals_the_full_timer() {
    let dir = tempfile::tempdir().unwrap();
    let knobs = format!("{CELLS}\ntiming.wire = \"steiner\"\ntiming.clocks = \"propagated\"\n");
    let tail = [
        step("check", "cts.check", &serde_json::json!({})),
        step("cts", "cts.build", &serde_json::json!({})),
        step("report", "cts.report", &serde_json::json!({})),
        step("skew", "timing.clock_skew", &serde_json::json!({})),
    ]
    .concat();
    let (_s, r, sink) = run_report(&flow_text(dir.path(), &knobs, &tail));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let report = output(&r, "report");
    let trees = report["trees"].as_array().unwrap();
    assert_eq!(trees.len(), 1, "{report}");
    let latency = &trees[0]["latency"].as_array().unwrap()[0];
    assert_eq!(latency["propagated"], serde_json::json!(true));
    assert!(latency["sinks"].as_u64().unwrap() > 100, "{latency}");
    let clock = &output(&r, "skew")["clocks"][0];
    assert_eq!(clock["clock"], latency["clock"]);
    for edge in ["rise", "fall"] {
        assert!(clock[edge]["skew"].as_f64().unwrap() > 0.0, "{clock}");
        for field in ["min_latency", "max_latency", "skew"] {
            assert_eq!(
                latency[edge][field].as_f64().unwrap().to_bits(),
                clock[edge][field].as_f64().unwrap().to_bits(),
                "{edge} {field}"
            );
        }
        assert_eq!(latency[edge]["min_pin"], clock[edge]["min_pin"], "{edge}");
        assert_eq!(latency[edge]["max_pin"], clock[edge]["max_pin"], "{edge}");
    }
}

/// A design with two clock gates on `clk`: `cga` drives `a` registers, `cgb` drives `b`, and
/// `c` registers sit on the clock port.
#[allow(
    clippy::many_single_char_names,
    reason = "the counts of the three groups"
)]
fn gated(a: usize, b: usize, c: usize) -> String {
    use std::fmt::Write as _;
    let n = a + b + c;
    let mut v = format!(
        "module top (clk, en, d, q);\n  input clk, en; input [{m}:0] d; output [{m}:0] q; wire ga, gb;\n  \
         sky130_fd_sc_hd__dlclkp_1 cga (.CLK(clk), .GATE(en), .GCLK(ga));\n  \
         sky130_fd_sc_hd__dlclkp_1 cgb (.CLK(clk), .GATE(en), .GCLK(gb));\n",
        m = n - 1
    );
    for i in 0..n {
        let ck = if i < a {
            "ga"
        } else if i < a + b {
            "gb"
        } else {
            "clk"
        };
        let _ = writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.D(d[{i}]), .CLK({ck}), .Q(q[{i}]));"
        );
    }
    v.push_str("endmodule\n");
    v
}

const GATED_SDC: &str = "set_units -time ns -capacitance pF
create_clock -name clk -period 10 [get_ports clk]
set_input_transition 0.1 [all_inputs]
set_input_delay 0.2 -clock clk [get_ports {d[*] en}]
set_output_delay 0.2 -clock clk [get_ports {q[*]}]
set_load 0.01 [all_outputs]
";

/// A clock that enters a gate through two pins: `mix` drives the clock pins of `n` registers and
/// `sel` an output port, and `n` registers sit on the clock port.
fn two_pin_gates(n: usize) -> String {
    use std::fmt::Write as _;
    let mut v = format!(
        "module top (clk, en, d, q, y);\n  input clk, en; input [{m}:0] d; output [{m}:0] q; \
         output y; wire gx;\n  \
         sky130_fd_sc_hd__a21o_2 mix (.A1(clk), .A2(en), .B1(clk), .X(gx));\n  \
         sky130_fd_sc_hd__a21o_2 sel (.A1(clk), .A2(en), .B1(clk), .X(y));\n",
        m = 2 * n - 1
    );
    for i in 0..2 * n {
        let ck = if i < n { "gx" } else { "clk" };
        let _ = writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.D(d[{i}]), .CLK({ck}), .Q(q[{i}]));"
        );
    }
    v.push_str("endmodule\n");
    v
}

/// `cts.refine` takes a clock that enters a gate through two pins. The record has the tree below
/// the gate `mix` under one of them, so the other is a load of its net and no end of the clock. The
/// gate `sel` leads to no clock pin, so both of its pins are data. The skew of the step is that of
/// the registers alone.
#[test]
fn refine_takes_a_gate_that_the_clock_enters_through_two_pins() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        check_build_report(),
        step("refine", "cts.refine", &serde_json::json!({})),
    ]
    .concat();
    let sdc = format!("{GATED_SDC}set_output_delay 0.2 -clock clk [get_ports y]\n");
    let (s, r, sink) = run_report(&flow_util(
        dir.path(),
        &two_pin_gates(12),
        &sdc,
        CELLS,
        &tail,
        0.25,
    ));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let mut tk = sc_timing::TimingKnobs::default();
    "steiner".clone_into(&mut tk.wire);
    "propagated".clone_into(&mut tk.clocks);
    let wk = sc_timing::WireKnobs::default();
    let place = craft_db::DesignPlacement::of(s.db().id(), &snap);
    let mut para = sc_timing::Estimator::new();
    let job = craft_kernel::Job::new(None);
    let (mut t, _) = sc_timing::Timer::from_db(s.db(), &place, &mut para, &tk, &wk, &job).unwrap();
    let pins: Vec<_> = (0..24)
        .map(|i| t.vertex(&format!("f{i}/CLK")).unwrap())
        .collect();
    let rise: Vec<f64> = t
        .clock_pin_times(sc_timing::Scenario(0), &pins, &job)
        .unwrap()
        .iter()
        .map(|x| x.as_ref().unwrap().latency[1][0])
        .collect();
    let (lo, hi) = rise
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &x| {
            (l.min(x), h.max(x))
        });
    let skew = metric(&sink, "cts.refine.skew_ps");
    assert!((skew - (hi - lo)).abs() < 1e-6, "{skew} and {}", hi - lo);
}

/// A divider register `div` on `clk` whose output is the clock `clk_slow` of `n` registers. It
/// is also the select of the mux `mx`, which drives the output port `y` through a buffer, and
/// goes through the gate `nx` to the data pin of `div` itself. `n` registers sit on `clk`.
fn divided(n: usize) -> String {
    use std::fmt::Write as _;
    let mut v = format!(
        "module top (clk, en, d, q, y);\n  input clk, en; input [{m}:0] d; output [{m}:0] q; \
         output y; wire cs, nq, ym;\n  \
         sky130_fd_sc_hd__dfxtp_2 div (.D(nq), .CLK(clk), .Q(cs));\n  \
         sky130_fd_sc_hd__nand2_1 nx (.A(cs), .B(en), .Y(nq));\n  \
         sky130_fd_sc_hd__mux2_1 mx (.A0(d[0]), .A1(d[1]), .S(cs), .X(ym));\n  \
         sky130_fd_sc_hd__buf_1 ob (.A(ym), .X(y));\n",
        m = 2 * n - 1
    );
    for i in 0..2 * n {
        let ck = if i < n { "cs" } else { "clk" };
        let _ = writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.D(d[{i}]), .CLK({ck}), .Q(q[{i}]));"
        );
    }
    v.push_str("endmodule\n");
    v
}

/// A clock that is the select of a mux to an output port ends at the mux, as in the timer: the
/// build puts no clock buffer behind it, and the refinement has a latency at every buffer. The
/// skew of the refinement is that of the registers: the mux and the gate count in no figure.
#[test]
fn a_gate_that_leads_to_no_clock_pin_ends_the_tree() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        check_build_report(),
        step("refine", "cts.refine", &serde_json::json!({})),
        step("after", "cts.report", &serde_json::json!({})),
    ]
    .concat();
    let sdc = format!(
        "{GATED_SDC}create_generated_clock -name clk_slow -source [get_ports clk] -divide_by 2 \
         [get_pins div/Q]\nset_output_delay 0.2 -clock clk [get_ports y]\n"
    );
    let (s, r, sink) = run_report(&flow_util(
        dir.path(),
        &divided(40),
        &sdc,
        CELLS,
        &tail,
        0.25,
    ));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let d = s.db().snapshot().design;
    let rec = ClockTreeRecord::of(&d).unwrap();
    assert!(rec.is_live());
    let name = |o| sc_ctree::netlist::obj_name(&d, o);
    let mut roots: Vec<String> = rec.trees().iter().map(|t| name(t.root())).collect();
    roots.sort();
    assert_eq!(roots, ["clk", "div/Q"]);
    let slow = rec
        .trees()
        .iter()
        .find(|t| name(t.root()) == "div/Q")
        .unwrap();
    let data: Vec<String> = (0..slow.len())
        .filter(|&i| slow.role(i) == Role::Sink)
        .map(|i| name(slow.obj(i)))
        .filter(|n| !n.ends_with("/CLK"))
        .collect();
    assert_eq!(data.len(), 2, "{data:?}");
    assert!(data.contains(&"mx/S".to_owned()) && data.contains(&"nx/A".to_owned()));
    // The mux still drives the buffer of the port alone, and the buffer is not one of a tree.
    let mut on_mux: Vec<String> = Vec::new();
    let pin = |want: &str| {
        (0..d.pins.len())
            .map(craft_core::id::PinId::new)
            .find(|&p| d.pins.is_alive(p) && name(Obj::Pin(p)) == want)
            .unwrap()
    };
    let net = *d.pins.net.get(pin("mx/X").raw());
    for p in 0..d.pins.len() {
        let p = craft_core::id::PinId::new(p);
        if d.pins.is_alive(p) && *d.pins.net.get(p.raw()) == net {
            on_mux.push(name(Obj::Pin(p)));
        }
    }
    on_mux.sort();
    assert_eq!(on_mux, ["mx/X", "ob/A"]);
    assert!(rec.find(Obj::Pin(pin("ob/A"))).is_none());
    // The figures are those of the registers.
    let regs = register_clock_pins(&d).len() as u64;
    let trees = output(&r, "after")["trees"].as_array().unwrap();
    let counted: u64 = trees
        .iter()
        .flat_map(|t| t["latency"].as_array().unwrap())
        .map(|l| l["sinks"].as_u64().unwrap())
        .sum();
    assert_eq!(counted, regs, "{trees:?}");
    let ends = |f: &str, pick: fn(f64, f64) -> f64| {
        trees
            .iter()
            .flat_map(|t| t["latency"].as_array().unwrap())
            .map(|l| l["rise"][f].as_f64().unwrap())
            .reduce(pick)
            .unwrap()
    };
    let (hi, lo) = (ends("max_latency", f64::max), ends("min_latency", f64::min));
    let after = &output(&r, "refine")["after"];
    let fig = |f: &str| after[f].as_f64().unwrap();
    assert!((fig("latency_max_ps") - hi).abs() < 1e-6, "{after} {hi}");
    assert!(
        (fig("skew_ps") - (hi - lo)).abs() < 1e-6,
        "{after} {hi} {lo}"
    );
}

/// The worst slew, by the timer on propagated clocks with Steiner wires, at the pins that the
/// output of the gate `gate` drives.
#[allow(
    clippy::many_single_char_names,
    reason = "short names of the session, timer, design and tree"
)]
fn slew_after_gate(s: &Session, gate: &str) -> f64 {
    let snap = s.db().snapshot();
    let mut tk = sc_timing::TimingKnobs::default();
    "steiner".clone_into(&mut tk.wire);
    "propagated".clone_into(&mut tk.clocks);
    let wk = sc_timing::WireKnobs::default();
    let place = craft_db::DesignPlacement::of(s.db().id(), &snap);
    let mut para = sc_timing::Estimator::new();
    let job = craft_kernel::Job::new(None);
    let (mut t, _) = sc_timing::Timer::from_db(s.db(), &place, &mut para, &tk, &wk, &job).unwrap();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    let tree = rec
        .trees()
        .iter()
        .find(|t| sc_ctree::netlist::obj_name(d, t.root()) == format!("{gate}/GCLK"))
        .unwrap();
    let verts: Vec<_> = (1..tree.len())
        .filter(|&i| tree.parent(i) == Some(0))
        .filter_map(|i| match tree.obj(i) {
            Obj::Pin(p) => t.pin_vertex(p),
            _ => None,
        })
        .collect();
    assert_ne!(verts.len(), 0);
    t.clock_pin_times(sc_timing::Scenario(0), &verts, &job)
        .unwrap()
        .iter()
        .flatten()
        .map(|x| x.slew[1][0].max(x.slew[1][1]))
        .fold(0.0, f64::max)
}

/// A clock gate of the weakest size drives the top of the tree below it, or the buffer at its
/// output where it cannot drive the top within the limit. With a slew limit of 80 ps no gate
/// breaks the limit (`CTS0023`), and the timer's slew at the gate's loads is within it.
#[test]
fn a_gate_drives_the_first_stage_below_it_within_the_slew_limit() {
    let dir = tempfile::tempdir().unwrap();
    let knobs = CELLS.replace("400.0", "80.0");
    let (s, r, sink) = run_report(&flow_util(
        dir.path(),
        &gated(32, 2, 4),
        GATED_SDC,
        &knobs,
        &check_build_report(),
        0.25,
    ));
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let warned: Vec<String> = {
        let g = sink.0.lock().unwrap();
        g.events
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Diagnostic { diagnostic, .. }
                    if diagnostic.code().as_str() == "CTS0023"
                        || diagnostic.code().as_str() == "CTS0030"
                        || diagnostic.code().as_str() == "CTS0022" =>
                {
                    Some(diagnostic.message.clone())
                }
                _ => None,
            })
            .collect()
    };
    assert!(!codes(&sink).contains(&"CTS0023".to_owned()), "{warned:?}");
    for g in ["cga", "cgb"] {
        let slew = slew_after_gate(&s, g);
        assert!(slew <= 80.0, "{g}: {slew} ps");
    }
}

/// A clock gate that can drive the top of the tree below it within the slew limit, as it is or
/// with a stronger cell, drives it with no buffer at its output: no buffer of that tree stands
/// at the gate's output pin, no gate breaks the slew limit at the legal places of its loads
/// and the design is legal after the build.
#[test]
fn a_gate_that_can_drive_its_tree_has_no_root_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("check", "cts.check", &serde_json::json!({})),
        step("cts", "cts.build", &serde_json::json!({})),
        step(
            "pc",
            "place.check",
            &serde_json::json!({"require": "legal"}),
        ),
    ]
    .concat();
    let (s, r, sink) = run_report(&flow_util(
        dir.path(),
        &gated(32, 2, 4),
        GATED_SDC,
        CELLS,
        &tail,
        0.25,
    ));
    let c = codes(&sink);
    assert!(r.ok, "{c:?}");
    let snap = s.db().snapshot();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    for g in ["cga", "cgb"] {
        let tree = rec
            .trees()
            .iter()
            .find(|t| sc_ctree::netlist::obj_name(d, t.root()) == format!("{g}/GCLK"))
            .unwrap();
        let at_root: Vec<_> = (1..tree.len())
            .filter(|&i| tree.parent(i) == Some(0))
            .filter(|&i| tree.role(i) == sc_ctree::Role::Buffer && tree.at(i) == tree.at(0))
            .collect();
        assert!(
            at_root.is_empty(),
            "{g}: buffers {at_root:?} at the gate output"
        );
    }
    // No gate breaks the limit at the legal places of its loads.
    assert!(!c.contains(&"CTS0023".to_owned()), "{c:?}");
    assert!(!c.contains(&"PLC0104".to_owned()), "{c:?}");
}

/// A clock gate that takes a wider cell (`CTS0022`) keeps its site and the cells it grows over
/// move (`CTS0028`): the design is legal after the build, without the fall-back to free sites
/// (`CTS0025`).
#[test]
fn a_gate_that_takes_a_wider_cell_is_placed_legally() {
    let dir = tempfile::tempdir().unwrap();
    let knobs = CELLS
        .replace("400.0", "30.0")
        .replace(", \"sky130_fd_sc_hd__clkbuf_16\"", "");
    let tail = [
        step("check", "cts.check", &serde_json::json!({})),
        step("cts", "cts.build", &serde_json::json!({})),
        step(
            "pc",
            "place.check",
            &serde_json::json!({"require": "legal"}),
        ),
    ]
    .concat();
    let (_, r, sink) = run_report(&flow_util(
        dir.path(),
        &gated(32, 2, 4),
        GATED_SDC,
        &knobs,
        &tail,
        0.25,
    ));
    let c = codes(&sink);
    assert!(c.contains(&"CTS0022".to_owned()), "{c:?}");
    // No overlap (`PLC0104`) in the check after the build.
    assert!(!c.contains(&"PLC0104".to_owned()), "{c:?}");
    let note = message_of(&sink, "CTS0028").expect("the note of the moves");
    assert!(
        note.contains(" clock cells took the site at their planned points"),
        "{note}"
    );
    assert!(!c.contains(&"CTS0025".to_owned()), "{c:?}");
    assert!(r.ok, "{c:?}");
}

/// A design with one clock gate per entry of `sizes` on `clk`, gate `k` driving `sizes[k]`
/// registers, and `free` registers on the clock port: trees below the gates of very different
/// latencies. The registers share one data input and their outputs are open, so the design has
/// few ports.
fn many_gated(sizes: &[usize], free: usize) -> String {
    use std::fmt::Write as _;
    let mut v = String::from("module top (clk, en, d);\n  input clk, en, d;\n");
    let mut i = 0;
    for (k, &size) in sizes.iter().enumerate() {
        let _ = writeln!(
            v,
            "  wire g{k};\n  sky130_fd_sc_hd__dlclkp_1 cg{k} (.CLK(clk), .GATE(en), .GCLK(g{k}));"
        );
        for _ in 0..size {
            let _ = writeln!(
                v,
                "  sky130_fd_sc_hd__dfxtp_1 f{i} (.D(d), .CLK(g{k}), .Q());"
            );
            i += 1;
        }
    }
    for _ in 0..free {
        let _ = writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.D(d), .CLK(clk), .Q());"
        );
        i += 1;
    }
    v.push_str("endmodule\n");
    v
}

/// `cts.build` of [`many_gated`] with `knobs`: the model skew and the buffers of its output.
fn gated_build(knobs: &str) -> (f64, u64) {
    let dir = tempfile::tempdir().unwrap();
    let sizes: Vec<usize> = (0..36).map(|k| 1 << (k % 6)).collect();
    let (_, r, sink) = run_report(&flow_util(
        dir.path(),
        &many_gated(&sizes, 64),
        "set_units -time ns -capacitance pF\ncreate_clock -name clk -period 10 [get_ports clk]\nset_input_transition 0.1 [all_inputs]\nset_input_delay 0.2 -clock clk [get_ports {d en}]\n",
        knobs,
        &check_build_report(),
        0.25,
    ));
    assert!(r.ok, "{:?}", codes(&sink));
    let out = output(&r, "cts");
    (
        out["model_skew_ps"].as_f64().unwrap(),
        out["buffers"].as_u64().unwrap(),
    )
}

/// The gate inputs get delay stages and the trees below early gates are padded, so the model
/// skew over the trees of 36 gates of 1 to 32 registers each stays within a stage of the
/// weakest cell, and the built trees pass the self-check of the netlist traced again.
#[test]
fn gate_stages_give_the_gate_inputs_delay_stages() {
    let (skew, buffers) = gated_build(CELLS);
    // 177 ps over 148 buffers; with no stage at the gate inputs the tree above kept the 267 ps
    // between the latencies of the gates' trees.
    assert!(skew < 200.0, "model skew {skew} ps");
    assert!(buffers > 0, "no buffer");
}

/// The DEF written after the build marks exactly the nets of the clock tree record with
/// `+ USE CLOCK`: the clock root, the buffer outputs and the clock gate outputs, and no signal
/// net.
#[test]
fn written_def_marks_the_clock_nets_and_no_signal_net() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.def");
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step(
            "write",
            "io.write_def",
            &serde_json::json!({"out": out, "def_version": "5.8"}),
        ),
    ]
    .concat();
    let (s, report, sink) = run_report(&flow_text(dir.path(), CELLS, &tail));
    assert!(report.ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    let want: std::collections::BTreeSet<String> = rec
        .clock_nets()
        .into_iter()
        .map(|n| d.net_name(n).into_owned())
        .collect();
    assert!(want.len() > 5, "{}", want.len());
    let text = std::fs::read_to_string(&out).unwrap();
    let nets = text
        .split("\nNETS ")
        .nth(1)
        .and_then(|t| t.split("\nEND NETS").next())
        .unwrap();
    let mut got = std::collections::BTreeSet::new();
    let mut signals = 0;
    for entry in nets.split("\n - ").skip(1) {
        let name = entry.split_whitespace().next().unwrap().replace('\\', "");
        if entry.contains("+ USE CLOCK") {
            got.insert(name);
        } else {
            signals += 1;
            assert!(!entry.contains("USE "), "{entry}");
        }
    }
    assert_eq!(got, want);
    assert!(signals > 100, "{signals}");
}
