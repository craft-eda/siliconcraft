//! The setup candidates of a stage, on a linear stage model with exact expected figures.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_buffer::{BufferCell, Sizes, StageDetail, StageEst, StageModel, StageSink};
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, NetId, PortId};
use sc_db::LibSet;
use sc_opt::setup::{
    AREA_UNIT, Candidate, CellData, Cells, Class, Dir, Dirs, Env, FanIn, FanLoad, Kind, Limits,
    Move, NetRef, Next, PinData, Shares, Side, Sink, Stage, best, candidates, rank, score,
    swap_loads,
};

use crate::common::{cell, libset};

const AT: Point = Point { x: 0, y: 0 };

/// Delay = `d0 + res * load`, slew = load, no wire. (d0 ps, res ps/fF) per cell name.
struct Linear {
    params: Vec<(LibCellId, f64, f64)>,
    /// A cell with no delay on either edge (no arc).
    no_arc: Option<LibCellId>,
    /// The delay of the falling edge is this many times that of the rising edge.
    fall_x: f64,
    /// The slew at the output is `res * load` instead of the load.
    slew_by_res: bool,
    /// The delay of a buffer stage grows by this much per ps of its input slew.
    slew_k: f64,
    /// Each sink has a slew of the output plus this much per fF of its own capacitance.
    sink_k: f64,
    /// The delay of the stage behind through its path pin is `8 + next_k * the slew at the pin`
    /// (a model that reads the slew of the path pin, as the timer does).
    next_k: f64,
    /// Each sink of an inverter has a wire delay of this many ps per fF of its capacitance and
    /// ps/fF of the resistance of the driver.
    wire_k: f64,
    /// The cells that have it.
    wire_on: Vec<LibCellId>,
}

impl Linear {
    fn new(libs: &LibSet) -> Linear {
        let p = |n: &str, d0, res| (cell(libs, n), d0, res);
        Linear {
            no_arc: None,
            fall_x: 1.0,
            slew_by_res: false,
            slew_k: 0.0,
            sink_k: 0.0,
            next_k: 0.0,
            wire_k: 0.0,
            wire_on: vec![cell(libs, "INV1"), cell(libs, "INV2")],
            params: vec![
                p("INV1", 10.0, 2.0),
                p("INV2", 12.0, 1.0),
                p("BUF1", 5.0, 3.0),
                p("BUF2", 6.0, 1.0),
            ],
        }
    }
}

impl StageModel for Linear {
    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }

    fn stage_detail(
        &self,
        c: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let (_, d0, res) = *self.params.iter().find(|p| p.0 == c).unwrap();
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        let delay = if self.no_arc == Some(c) {
            f64::NAN
        } else {
            d0 + res * load + self.slew_k * in_slew_ps
        };
        let slew = if self.slew_by_res { res * load } else { load };
        let mut d = StageDetail::uniform(load, delay, slew, sinks.len());
        for e in 0..2 {
            for (w, k) in d.sink[e].iter_mut().zip(sinks) {
                w.slew_ps += self.sink_k * k.cap_ff;
            }
        }
        if self.wire_on.contains(&c) {
            for e in 0..2 {
                for (w, k) in d.sink[e].iter_mut().zip(sinks) {
                    w.delay_ps += self.wire_k * res * k.cap_ff;
                }
            }
        }
        d.delay_ps[1] *= self.fall_x;
        Ok(d)
    }

    fn driver_arc_detail(
        &self,
        _c: LibCellId,
        _out_pin: u16,
        _driver: u32,
        _at: Point,
        sinks: &[StageSink],
        _from_pin: u16,
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        let slew = if in_slew_ps[0].is_nan() {
            0.0
        } else {
            in_slew_ps[0]
        };
        Ok(StageDetail::uniform(
            1.0,
            8.0 + self.next_k * slew,
            1.0,
            sinks.len(),
        ))
    }

    fn driver_stage_detail(
        &self,
        c: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail(c, at, sinks, 0.0)
    }
}

/// The data of the inverters: area, input capacitance, limits.
struct Lib {
    data: Vec<(LibCellId, CellData)>,
    /// The capacitance of a pin of any cell, by the index of the pin: it replaces the capacitance
    /// of the cell.
    pins: Vec<(u16, f64)>,
    /// The setup time of the data pin of a cell.
    setups: Vec<(LibCellId, f64)>,
    /// The setup time grows by this much per ps of the data slew.
    setup_slew_k: f64,
    /// The delay of an input port with its driving cell, per fF of its load.
    port_ps_per_ff: f64,
}

impl Cells for Lib {
    fn data(&self, _s: &Stage, c: LibCellId) -> Option<CellData> {
        self.data.iter().find(|d| d.0 == c).map(|d| d.1)
    }

    fn pin_data(&self, _s: &Stage, _net: NetRef, c: LibCellId, pin: u16) -> Option<PinData> {
        self.data.iter().find(|d| d.0 == c).map(|d| PinData {
            cap_ff: self
                .pins
                .iter()
                .find(|p| p.0 == pin)
                .map_or(d.1.in_cap_ff, |p| p.1),
            max_trans_ps: d.1.in_max_trans_ps,
        })
    }

    fn setup_gain_ps(&self, s: &Stage, to: LibCellId, now: f64, new: f64) -> Option<f64> {
        let at = |c: LibCellId| self.setups.iter().find(|p| p.0 == c).map(|p| p.1);
        Some(at(s.cell)? + self.setup_slew_k * now - at(to)? - self.setup_slew_k * new)
    }

    fn port_detail(
        &self,
        _port: PortId,
        _at: Point,
        sinks: &[StageSink],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        // A port with a drive of 1 ps/fF: the slew is the load, and the delay of its driving
        // cell is 0.
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(Some(StageDetail::uniform(
            load,
            self.port_ps_per_ff * load,
            load,
            sinks.len(),
        )))
    }
}

fn lib(libs: &LibSet, inv2_limits: Limits) -> Lib {
    let d = |n: &str, area, cap, limits| {
        (
            cell(libs, n),
            CellData {
                area_um2: area,
                in_cap_ff: cap,
                in_max_trans_ps: f64::INFINITY,
                out_at: AT,
                limits,
            },
        )
    };
    Lib {
        pins: Vec::new(),
        setups: Vec::new(),
        setup_slew_k: 0.0,
        port_ps_per_ff: 0.0,
        data: vec![
            d("INV1", 1.0, 1.0, Limits::NONE),
            d("INV2", 1.5, 3.0, inv2_limits),
            d("BUF1", 2.0, 1.0, Limits::NONE),
            d("BUF2", 3.0, 1.0, Limits::NONE),
        ],
    }
}

fn sink(cap: f64, slack: f64) -> Sink {
    Sink {
        at: AT,
        cap_ff: cap,
        fanout: 1.0,
        slack_ps: slack,
        pin: None,
    }
}

fn stage(libs: &LibSet, drv: &str, sinks: Vec<Sink>) -> Stage {
    Stage {
        id: 7,
        class: Class::Data,
        inst: InstId::new(5),
        cell: cell(libs, drv),
        out_pin: 1,
        in_pin: 0,
        driver: 0,
        at: AT,
        net: NetId::new(3),
        in_nets: vec![NetId::new(1), NetId::new(2)],
        sinks,
        crit: 0,
        slack_ps: -10.0,
        sink_trans_ps: f64::INFINITY,
        fanin: None,
        sides: Vec::new(),
        next: None,
        edge: None,
        restrict: None,
        setup_pin: None,
    }
}

/// A fan-in `BUF1` with two load pins: the path pin (capacitance `pin`) and one of 2 fF.
fn fanin(libs: &LibSet, pin: f64) -> FanIn {
    FanIn {
        port: None,
        ties: Vec::new(),
        cell: cell(libs, "BUF1"),
        out_pin: 1,
        driver: 0,
        at: AT,
        sinks: vec![
            StageSink {
                at: AT,
                cap_ff: pin,
                pin: None,
            },
            StageSink {
                at: AT,
                cap_ff: 2.0,
                pin: None,
            },
        ],
        pin: 0,
        limits: Limits::NONE,
        sink_trans_ps: f64::INFINITY,
        edge: None,
        slack_ps: Vec::new(),
    }
}

fn bufcell(libs: &LibSet, name: &str, max_cap: f64) -> BufferCell {
    BufferCell {
        cell: cell(libs, name),
        name: name.to_owned(),
        area_um2: if name == "BUF1" { 2.0 } else { 3.0 },
        in_cap_ff: 1.0,
        in_fanout: 1.0,
        in_max_trans: f64::INFINITY,
        out_max_cap: max_cap,
        out_max_fanout: f64::INFINITY,
        out_max_trans: f64::INFINITY,
        in_off: AT,
        out_off: AT,
        width_sites: 0,
    }
}

struct Fix {
    libs: LibSet,
    model: Linear,
    sizes: Sizes,
    lib: Lib,
    buffers: Vec<BufferCell>,
}

fn fix(inv2_limits: Limits, buffers: &[&str]) -> Fix {
    let libs = libset();
    let buffers = buffers.iter().map(|n| bufcell(&libs, n, 100.0)).collect();
    Fix {
        model: Linear::new(&libs),
        sizes: Sizes::new(&libs, |_| false),
        lib: lib(&libs, inv2_limits),
        libs,
        buffers,
    }
}

impl Fix {
    fn env(&self) -> Env<'_> {
        Env {
            model: &self.model,
            sizes: &self.sizes,
            cells: &self.lib,
            buffers: &self.buffers,
            limit_share: 0.9,
            split_margin_ps: 5.0,
            site_um2: 0.25,
        }
    }
}

fn resize(c: &Candidate) -> (LibCellId, Dir) {
    match c.mv {
        Move::Resize { to, dir, .. } => (to, dir),
        Move::Split { .. } | Move::Swap { .. } => panic!("not a resize"),
    }
}

#[test]
fn upsize_gain_includes_the_fanin_and_the_score_is_gain_per_area() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    s.fanin = Some(fanin(&f.libs, 1.0));
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    let c = &c[0];
    assert_eq!(resize(c), (cell(&f.libs, "INV2"), Dir::Up));
    // Load 12 fF: INV1 10 + 2*12 = 34 ps, INV2 12 + 12 = 24 ps, gain 10 ps. Fan-in BUF1: load
    // 1 + 2 = 3 fF gives 14 ps; the INV2 pin has 3 fF, load 5 fF, 20 ps: loss 6 ps.
    assert_eq!(c.gain_fs, 4000);
    // 0.5 um2 over a site of 0.25 um2.
    assert_eq!(c.area_fp, 2 * AREA_UNIT);
    assert_eq!(c.score, 4000 * 1024 / 3072);
    assert_eq!(c.score, score(c.gain_fs, c.area_fp));
    assert_eq!(c.stage, 7);
    assert_eq!(c.claims.inst, InstId::new(5));
    assert_eq!(c.claims.write_nets, [NetId::new(3)]);
    assert_eq!(c.claims.read_nets, [NetId::new(1), NetId::new(2)]);
}

#[test]
fn the_gain_is_read_on_the_edge_of_the_path() {
    let mut f = fix(Limits::NONE, &[]);
    f.model.fall_x = 3.0;
    let gain = |edge: Option<usize>, fan_edge: Option<usize>| {
        // The other sinks have room: the gain is that of the path.
        let mut s = stage(
            &f.libs,
            "INV1",
            vec![sink(4.0, -10.0), sink(4.0, 100.0), sink(4.0, 100.0)],
        );
        s.edge = edge;
        let mut fi = fanin(&f.libs, 1.0);
        fi.edge = fan_edge;
        s.fanin = Some(fi);
        candidates(&s, &f.env(), &Dirs::new()).unwrap()[0].gain_fs
    };
    // Rising: the 4 ps of the test above. Falling at the stage, rising in front: 3 * 10 ps of
    // the stage less the 6 ps of the fan-in. Both falling: 3 times the rising gain. No edge: the
    // larger delay of each stage.
    assert_eq!(gain(Some(0), Some(0)), 4000);
    assert_eq!(gain(Some(1), Some(0)), 24000);
    assert_eq!(gain(Some(1), Some(1)), 12000);
    assert_eq!(gain(None, None), 12000);
}

#[test]
fn score_without_added_area_is_the_gain() {
    assert_eq!(score(5000, 0), 5000);
    assert_eq!(score(5000, -300), 5000);
    assert_eq!(score(-5000, 0), -5000);
    assert_eq!(score(2000, AREA_UNIT), 1000);
}

#[test]
fn downsize_wins_through_the_fanin_and_the_no_flip_rule_stops_it() {
    let f = fix(Limits::NONE, &[]);
    // One 1 fF sink: INV2 12 + 1 = 13 ps, INV1 10 + 2 = 12 ps (gain 1 ps); the fan-in sees
    // 3 fF less on the path pin: load 5 -> 3, 20 -> 14 ps (gain 6 ps).
    let mut s = stage(&f.libs, "INV2", vec![sink(1.0, -10.0)]);
    s.fanin = Some(fanin(&f.libs, 3.0));
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(resize(&c[0]), (cell(&f.libs, "INV1"), Dir::Down));
    assert_eq!(c[0].gain_fs, 7000);
    assert_eq!(c[0].area_fp, -2 * AREA_UNIT);
    assert_eq!(c[0].score, 7000);
    let mut d = Dirs::new();
    d.record(s.inst, Dir::Up);
    assert_eq!(candidates(&s, &f.env(), &d).unwrap(), []);
    // The same direction stays allowed, another instance is free.
    let mut d = Dirs::new();
    d.record(s.inst, Dir::Down);
    assert_eq!(candidates(&s, &f.env(), &d).unwrap().len(), 1);
    let mut d = Dirs::new();
    d.record(InstId::new(99), Dir::Up);
    assert_eq!(candidates(&s, &f.env(), &d).unwrap().len(), 1);
}

#[test]
fn the_no_flip_rule_blocks_the_upsize_after_a_downsize() {
    let f = fix(Limits::NONE, &[]);
    let s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 1);
    let mut d = Dirs::new();
    d.record(s.inst, Dir::Down);
    assert_eq!(candidates(&s, &f.env(), &d).unwrap(), []);
}

#[test]
fn a_candidate_stays_within_the_share_of_the_limits() {
    // INV2 allows 12 fF; the share 0.9 makes it 10.8 fF, the load is 12 fF.
    let lim = Limits {
        max_cap_ff: 12.0,
        ..Limits::NONE
    };
    let f = fix(lim, &[]);
    let s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
    // 13.5 fF * 0.9 = 12.15 fF holds it.
    let lim = Limits {
        max_cap_ff: 13.5,
        ..Limits::NONE
    };
    let f = fix(lim, &[]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 1);
}

#[test]
fn a_restricted_driver_only_becomes_a_listed_cell() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    s.restrict = Some(vec![cell(&f.libs, "INV1")]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
    s.restrict = Some(vec![cell(&f.libs, "INV1"), cell(&f.libs, "INV2")]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 1);
}

#[test]
fn only_a_data_stage_has_candidates() {
    let f = fix(Limits::NONE, &["BUF1"]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0), sink(10.0, 100.0)]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 2);
    for class in [Class::Clock, Class::Sequential, Class::Fixed, Class::Port] {
        s.class = class;
        assert_eq!(
            candidates(&s, &f.env(), &Dirs::new()).unwrap(),
            [],
            "{class:?}"
        );
        assert!(best(&s, &f.env(), &Dirs::new()).unwrap().is_none());
    }
}

#[test]
fn split_moves_the_slack_rich_sinks_behind_a_buffer_and_ranks_below_the_resize() {
    let f = fix(Limits::NONE, &["BUF1"]);
    // Critical 4 fF (slack -10), two 10 fF sinks with slack 50 (above -10 + 5), one 10 fF
    // sink with slack -8 (below the margin: stays).
    let s = stage(
        &f.libs,
        "INV1",
        vec![
            sink(4.0, -10.0),
            sink(10.0, 100.0),
            sink(10.0, 100.0),
            sink(10.0, -8.0),
        ],
    );
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 2);
    // Resize: load 34: INV1 78 ps, INV2 46 ps: gain 32 ps, 2 sites: 32000 * 1024 / 3072.
    assert_eq!(resize(&c[0]), (cell(&f.libs, "INV2"), Dir::Up));
    assert_eq!(c[0].gain_fs, 32000);
    assert_eq!(c[0].score, 10666);
    // Split: kept 4 + 10 + buffer 1 = 15 fF: 40 ps, gain 38 ps; BUF1 2 um2 = 8 sites.
    match &c[1].mv {
        Move::Split { buffer, sinks, .. } => {
            assert_eq!(*buffer, cell(&f.libs, "BUF1"));
            assert_eq!(sinks, &[1, 2]);
        }
        Move::Resize { .. } | Move::Swap { .. } => panic!("not a split"),
    }
    assert_eq!(c[1].gain_fs, 38000);
    assert_eq!(c[1].area_fp, 8 * AREA_UNIT);
    assert_eq!(c[1].score, 38000 * 1024 / (9 * 1024));
    assert_eq!(best(&s, &f.env(), &Dirs::new()).unwrap().unwrap(), c[0]);
}

#[test]
fn split_respects_the_limits_of_the_buffer() {
    let mut f = fix(Limits::NONE, &["BUF1"]);
    // The buffer would drive 20 fF; it carries 15 fF * 0.9 only.
    f.buffers[0] = bufcell(&f.libs, "BUF1", 15.0);
    let s = stage(
        &f.libs,
        "INV1",
        vec![sink(4.0, -10.0), sink(10.0, 100.0), sink(10.0, 100.0)],
    );
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].mv.kind(), Kind::Resize);
    // With room the split is there.
    f.buffers[0] = bufcell(&f.libs, "BUF1", 30.0);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 2);
    assert_eq!(c[1].mv.kind(), Kind::Split);
}

#[test]
fn a_cell_without_a_delay_is_not_proposed() {
    let mut f = fix(Limits::NONE, &[]);
    let s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 1);
    f.model.no_arc = Some(cell(&f.libs, "INV2"));
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn a_slew_above_the_share_of_the_limit_is_refused() {
    // INV2 on 12 fF has a slew of 12 ps; 13 ps * 0.9 = 11.7 ps.
    let lim = Limits {
        max_trans_ps: 13.0,
        ..Limits::NONE
    };
    let f = fix(lim, &[]);
    let s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
    // The transition limit of the sinks counts as well.
    let f = fix(Limits::NONE, &[]);
    let mut s = s;
    s.sink_trans_ps = 13.0;
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn a_larger_input_pin_must_not_break_the_fanin_net() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    s.fanin = Some(fanin(&f.libs, 1.0));
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 1);
    // The fan-in net would carry 5 fF, a slew of 5 ps; its sinks allow 5 ps * 0.9 only.
    s.fanin.as_mut().unwrap().sink_trans_ps = 5.0;
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn a_moved_sink_must_survive_the_delay_of_the_buffer() {
    let f = fix(Limits::NONE, &["BUF1"]);
    // Above the path slack plus the margin (-10 + 5), but the buffer adds 5 + 3 * 10 = 35 ps.
    let s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0), sink(10.0, 0.0)]);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert!(c.iter().all(|c| c.mv.kind() == Kind::Resize));
    assert_eq!(c.len(), 1);
}

#[test]
fn the_buffer_of_a_split_sits_at_the_centroid_of_its_sinks() {
    let f = fix(Limits::NONE, &["BUF1"]);
    let mut s = stage(
        &f.libs,
        "INV1",
        vec![sink(4.0, -10.0), sink(10.0, 100.0), sink(10.0, 100.0)],
    );
    s.sinks[1].at = Point { x: 10, y: 20 };
    s.sinks[2].at = Point { x: 30, y: 40 };
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    let Move::Split { at, .. } = c.iter().find(|c| c.mv.kind() == Kind::Split).unwrap().mv else {
        panic!("a split");
    };
    assert_eq!(at, Point { x: 20, y: 30 });
}

#[test]
fn rank_breaks_the_last_tie_by_instance() {
    let f = fix(Limits::NONE, &[]);
    let mk = |i: u32| {
        let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
        s.inst = InstId::new(i);
        best(&s, &f.env(), &Dirs::new()).unwrap().unwrap()
    };
    let (a, b) = (mk(2), mk(9));
    assert_eq!(a.score, b.score);
    assert_eq!(rank(&a, &b), std::cmp::Ordering::Less);
    assert_eq!(rank(&b, &a), std::cmp::Ordering::Greater);
}

#[test]
fn equal_scores_break_by_kind_then_cell_then_instance() {
    // Two buffers with the same area, input capacitance and delay: the same score.
    let mut f = fix(Limits::NONE, &["BUF2", "BUF1"]);
    f.buffers[0].area_um2 = 2.0;
    // Make both buffers drive the same: the stage figures do not depend on the buffer output.
    let s = stage(&f.libs, "INV2", vec![sink(4.0, -10.0), sink(10.0, 100.0)]);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    let cells: Vec<_> = c
        .iter()
        .filter_map(|c| match c.mv {
            Move::Split { buffer, .. } => Some(buffer),
            Move::Resize { .. } | Move::Swap { .. } => None,
        })
        .collect();
    assert_eq!(c[0].score, c[1].score);
    assert_eq!(cells, [cell(&f.libs, "BUF1"), cell(&f.libs, "BUF2")]);
}

#[test]
fn candidates_do_not_depend_on_the_visiting_order() {
    let f = fix(Limits::NONE, &["BUF1", "BUF2"]);
    let stages: Vec<Stage> = (0..64)
        .map(|i| {
            let mut s = stage(
                &f.libs,
                if i % 3 == 0 { "INV2" } else { "INV1" },
                (0..=i % 5)
                    .map(|k| sink(1.0 + f64::from(k) * 2.0, if k == 0 { -10.0 } else { 40.0 }))
                    .collect(),
            );
            s.id = i;
            s.inst = InstId::new(i);
            s.fanin = Some(fanin(&f.libs, 1.0 + f64::from(i % 4)));
            s
        })
        .collect();
    let run = |threads: usize| -> Vec<Vec<Candidate>> {
        let env = f.env();
        let mut out: Vec<Option<Vec<Candidate>>> = vec![None; stages.len()];
        // The visiting order of `threads` workers that each take every `threads`-th stage.
        for t in 0..threads {
            for i in (t..stages.len()).step_by(threads) {
                out[i] = Some(candidates(&stages[i], &env, &Dirs::new()).unwrap());
            }
        }
        out.into_iter().map(Option::unwrap).collect()
    };
    let one = run(1);
    assert!(one.iter().any(|v| !v.is_empty()));
    assert_eq!(one, run(8));
    assert_eq!(one, run(16));
}

#[test]
fn a_resize_reports_the_shares_of_the_fanin_limits_it_uses() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    let mut fi = fanin(&f.libs, 1.0);
    // The fan-in net carries 3 fF now and 5 fF with the INV2 pin (3 fF); its capacitance limit
    // is 10 fF, 9 fF at the share of 0.9, and the slew (the load here) is limited to 20 ps,
    // 18 ps at the share.
    fi.limits = Limits {
        max_cap_ff: 10.0,
        max_trans_ps: 20.0,
        ..Limits::NONE
    };
    s.fanin = Some(fi);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    let FanLoad {
        driver,
        before,
        after,
    } = c[0].fanin[0];
    assert_eq!(driver, 0);
    let near = |a: f64, b: f64| (a - b).abs() < 1e-12;
    // The load and the slew are two shares, not their maximum.
    assert!(
        near(before.cap, 3.0 / 9.0) && near(before.slew, 3.0 / 18.0),
        "{before:?}"
    );
    assert!(
        near(after.cap, 5.0 / 9.0) && near(after.slew, 5.0 / 18.0),
        "{after:?}"
    );
    // A stage without a fan-in has none.
    s.fanin = None;
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c[0].fanin, []);
}

/// A `BUF1` in front of a side input: the pin of the driver (capacitance `pin`) and one of 2 fF.
fn side(libs: &LibSet, pin: f64, max_cap: f64) -> Side {
    Side {
        port: None,
        cell: cell(libs, "BUF1"),
        out_pin: 1,
        driver: 4,
        at: AT,
        sinks: vec![
            StageSink {
                at: AT,
                cap_ff: pin,
                pin: None,
            },
            StageSink {
                at: AT,
                cap_ff: 2.0,
                pin: None,
            },
        ],
        pins: vec![(0, 1)],
        limits: Limits {
            max_cap_ff: max_cap,
            ..Limits::NONE
        },
        sink_trans_ps: f64::INFINITY,
        slack_ps: Vec::new(),
    }
}

#[test]
fn a_larger_input_pin_must_not_break_the_net_of_a_side_input() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    // The side net carries 1 + 2 = 3 fF now and 3 + 2 = 5 fF with the INV2 pin (3 fF); at the
    // share 0.9 a limit of 10 fF allows 9 fF, a limit of 5 fF allows 4.5 fF.
    s.sides = vec![side(&f.libs, 1.0, 10.0)];
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    let l = c[0].fanin[0];
    assert_eq!(l.driver, 4);
    assert!((l.before.cap - 3.0 / 9.0).abs() < 1e-12 && (l.after.cap - 5.0 / 9.0).abs() < 1e-12);
    s.sides = vec![side(&f.libs, 1.0, 5.0)];
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn a_side_net_over_its_limits_does_not_block_a_resize_that_does_not_load_it_more() {
    let f = fix(Limits::NONE, &[]);
    // The side net carries 3 fF now against 4.5 fF allowed (limit 5 fF at the share 0.9): INV2
    // would make it 5 fF, a rise above the limit, so the upsize is refused. The downsize of
    // INV2 to INV1 takes the pin from 3 fF to 1 fF: the net is over its limit of 3 fF at the
    // share (limit 3 fF -> 2.7) before, still over after, but not higher.
    let mut s = stage(&f.libs, "INV2", vec![sink(1.0, -10.0)]);
    // The fan-in (path pin 3 fF) gains 6 ps from the smaller pin, so the downsize wins.
    s.fanin = Some(fanin(&f.libs, 3.0));
    s.sides = vec![side(&f.libs, 3.0, 3.0)];
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(resize(&c[0]), (cell(&f.libs, "INV1"), Dir::Down));
    let l = c[0].fanin[1];
    assert!(l.before.cap > 1.0 && l.after.cap < l.before.cap, "{l:?}");
}

#[test]
fn the_pins_tied_to_the_path_net_count() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    let mut fi = fanin(&f.libs, 1.0);
    fi.limits = Limits {
        max_cap_ff: 6.0,
        ..Limits::NONE
    };
    s.fanin = Some(fi.clone());
    // The net carries 3 fF; the INV2 pin makes it 5 fF, within 5.4 fF.
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 1);
    // A second pin of the driver on the net (the 2 fF sink) takes 3 fF as well: 6 fF, over 5.4.
    fi.ties = vec![(1, 1)];
    s.fanin = Some(fi);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn a_larger_pin_must_meet_the_transition_limit_of_the_new_cell_on_a_side_net() {
    // The side net's slew (its load) is 5 ps with INV2; INV2's pin allows 5 ps, 4.5 at the share.
    let libs = libset();
    let mut f = fix(Limits::NONE, &[]);
    let mut s = stage(&libs, "INV1", vec![sink(4.0, -10.0); 3]);
    s.sides = vec![side(&libs, 1.0, f64::INFINITY)];
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap().len(), 1);
    f.lib.data[1].1.in_max_trans_ps = 5.0;
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn an_input_port_that_drives_the_path_net_or_a_side_net_is_held_to_its_limits() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    // The port drives the net of the path pin: 1 + 2 = 3 fF now, 5 fF with INV2, and its
    // capacitance limit of 5 fF allows 4.5 fF at the share.
    let mut fi = fanin(&f.libs, 1.0);
    fi.port = Some(PortId::new(0));
    fi.limits = Limits {
        max_cap_ff: 5.0,
        ..Limits::NONE
    };
    s.fanin = Some(fi.clone());
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
    fi.limits.max_cap_ff = 10.0;
    s.fanin = Some(fi);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    // A port gives no delay, so the gain is the stage's own: 10 ps.
    assert_eq!((c.len(), c[0].gain_fs), (1, 10_000));
    // The same on a side net.
    s.fanin = None;
    let mut sd = side(&f.libs, 1.0, 5.0);
    sd.port = Some(PortId::new(1));
    s.sides = vec![sd];
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn the_shares_of_a_net_are_kept_apart() {
    let lim = Limits {
        max_cap_ff: 10.0,
        max_trans_ps: 100.0,
        max_fanout: f64::INFINITY,
    };
    let est = StageEst {
        load_ff: 2.0,
        delay_ps: 0.0,
        worst_slew_ps: 50.0,
    };
    let sh = Shares::of(&lim, est, 40.0, 1.0);
    assert_eq!((sh.cap, sh.slew), (0.2, 1.25));
    let inf = Shares::of(&Limits::NONE, est, f64::INFINITY, 0.9);
    assert_eq!((inf.cap, inf.slew), (0.0, 0.0));
}

/// A swap trades the capacitances of two pins between their nets: the net that takes the larger
/// pin must stay within its limits at the share, like the net in front of a resized pin.
#[test]
fn a_swap_must_not_break_the_net_that_takes_the_larger_pin() {
    let mut f = fix(Limits::NONE, &[]);
    // The path pin is pin 0 (1 fF), the other is pin 1 (4 fF).
    f.lib.pins = vec![(0, 1.0), (1, 4.0)];
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0)]);
    let mut fi = fanin(&f.libs, 1.0);
    // The path net carries 1 + 2 = 3 fF now and 4 + 2 = 6 fF with pin 1; at the share 0.9 a
    // limit of 10 fF allows 9 fF, a limit of 6 fF allows 5.4 fF.
    fi.limits = Limits {
        max_cap_ff: 10.0,
        ..Limits::NONE
    };
    s.fanin = Some(fi.clone());
    s.sides = vec![side(&f.libs, 4.0, 100.0)];
    let l = swap_loads(&s, &f.env(), 0, 1).unwrap().unwrap().loads;
    // The path net first, then the side net (which gets the smaller pin).
    assert_eq!(l.len(), 2);
    assert!(
        (l[0].before.cap - 3.0 / 9.0).abs() < 1e-12 && (l[0].after.cap - 6.0 / 9.0).abs() < 1e-12
    );
    assert_eq!(l[1].driver, 4);
    fi.limits = Limits {
        max_cap_ff: 6.0,
        ..Limits::NONE
    };
    s.fanin = Some(fi);
    assert_eq!(swap_loads(&s, &f.env(), 0, 1).unwrap(), None);
    // The side net takes the larger pin the other way round.
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0)]);
    s.sides = vec![side(&f.libs, 1.0, 6.0)];
    s.sides[0].pins = vec![(0, 0)];
    assert_eq!(swap_loads(&s, &f.env(), 1, 0).unwrap(), None);
}

/// A flop gets a larger cell: the stage in front of its data pin is slower with the larger pin
/// and the setup time of the data pin changes with the cell. Both count in the gain. The data pin
/// is the one of the side stage (pin 1 of the cell); without a `setup_pin` neither counts.
#[test]
fn the_data_pin_of_a_flop_counts_in_the_gain_of_a_larger_cell() {
    let mut f = fix(Limits::NONE, &[]);
    let (inv1, inv2) = (cell(&f.libs, "INV1"), cell(&f.libs, "INV2"));
    f.lib.setups = vec![(inv1, 5.0), (inv2, 2.0)];
    let gain = |pin: Option<u16>| {
        let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
        s.sides = vec![side(&f.libs, 1.0, 100.0)];
        s.setup_pin = pin;
        candidates(&s, &f.env(), &Dirs::new()).unwrap()[0].gain_fs
    };
    // Load 12 fF: INV1 34 ps, INV2 24 ps, 10 ps. The side BUF1 net carries 1 + 2 = 3 fF now and
    // 3 + 2 = 5 fF with the INV2 pin: 14 ps to 20 ps, a loss of 6 ps. The setup time falls from
    // 5 ps to 2 ps, a gain of 3 ps.
    assert_eq!(gain(None), 10000);
    assert_eq!(gain(Some(1)), 10000 - 6000 + 3000);
}

fn next_stage(libs: &LibSet) -> Next {
    Next {
        cell: cell(libs, "BUF1"),
        out_pin: 1,
        driver: 9,
        at: AT,
        sinks: vec![StageSink {
            at: AT,
            cap_ff: 1.0,
            pin: None,
        }],
        in_pin: 0,
        crit: 0,
        edge: None,
    }
}

#[test]
fn the_gain_counts_the_slew_the_stage_behind_the_path_sink_gets() {
    let mut f = fix(Limits::NONE, &[]);
    f.model.slew_by_res = true;
    f.model.next_k = 0.5;
    let gain = |next: bool| {
        let mut s = stage(
            &f.libs,
            "INV1",
            vec![sink(4.0, -10.0), sink(4.0, 100.0), sink(4.0, 100.0)],
        );
        if next {
            s.next = Some(next_stage(&f.libs));
        }
        candidates(&s, &f.env(), &Dirs::new()).unwrap()[0].gain_fs
    };
    // Load 12 fF: INV1 34 ps and a slew of 24 ps, INV2 24 ps and 12 ps: 10 ps. The stage behind
    // reads 12 ps less at its path pin, half of it in delay: 6 ps more.
    assert_eq!(gain(false), 10_000);
    assert_eq!(gain(true), 16_000);
}

#[test]
fn a_port_in_front_of_the_path_pin_counts_its_own_delay() {
    let mut f = fix(Limits::NONE, &[]);
    f.lib.port_ps_per_ff = 0.5;
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    let mut fi = fanin(&f.libs, 1.0);
    fi.port = Some(PortId::new(0));
    s.fanin = Some(fi);
    // The port drives 1 + 2 = 3 fF now and 3 + 2 = 5 fF with the INV2 pin: 1 ps more.
    assert_eq!(
        candidates(&s, &f.env(), &Dirs::new()).unwrap()[0].gain_fs,
        9_000
    );
}

#[test]
fn the_buffer_of_a_split_is_timed_at_the_slew_of_its_own_pin() {
    let mut f = fix(Limits::NONE, &["BUF2"]);
    f.model.slew_k = 1.0;
    f.model.sink_k = 1.0;
    let s = stage(
        &f.libs,
        "INV1",
        vec![
            sink(1.0, -10.0),
            sink(10.0, -10.0),
            sink(1.0, 15.0),
            sink(1.0, 15.0),
        ],
    );
    // Kept: 1 + 10 + 1 (buffer) = 12 fF; the slew at the 10 fF sink is 12 + 10 = 22 ps, at the
    // buffer pin 13 ps. The buffer has 6 + 2 + 13 = 21 ps (35 at the worst slew). The driver goes
    // from 36 ps (13 fF) to 34 ps, so the moved sinks are 19 ps later, within the 25 ps they
    // have; at the worst slew the buffer alone is 30 ps.
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    let split = c.iter().find(|c| c.mv.kind() == Kind::Split).unwrap();
    assert_eq!(split.gain_fs, 2_000);
}

#[test]
fn a_moved_sink_pays_for_the_change_of_the_driver_stage_too() {
    let f = fix(Limits::NONE, &["BUF1"]);
    // The driver goes from 10 + 2 * 14 = 38 ps to 10 + 2 * 5 = 20 ps; the buffer is 5 + 3 * 10 =
    // 35 ps: the moved sink ends 17 ps later and has 20 ps, where the buffer delay alone (35 ps)
    // would refuse it.
    let s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0), sink(10.0, 10.0)]);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert!(c.iter().any(|c| c.mv.kind() == Kind::Split));
}

#[test]
fn the_setup_time_of_a_flop_is_read_at_the_slew_the_net_gives() {
    let mut f = fix(Limits::NONE, &[]);
    let (inv1, inv2) = (cell(&f.libs, "INV1"), cell(&f.libs, "INV2"));
    f.lib.setups = vec![(inv1, 5.0), (inv2, 2.0)];
    f.lib.setup_slew_k = 0.5;
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    s.sides = vec![side(&f.libs, 1.0, 100.0)];
    s.setup_pin = Some(1);
    // The side net has 3 fF (slew 3 ps) now and 5 fF (5 ps) with the INV2 pin: 10 ps stage gain,
    // 6 ps lost in front, the setup time 3 ps less and 1 ps more for the 2 ps of slew.
    let g = candidates(&s, &f.env(), &Dirs::new()).unwrap()[0].gain_fs;
    assert_eq!(g, 10_000 - 6_000 + 3_000 - 1_000);
}

/// The path pin of `INV1` becomes the 3 fF pin of `INV2`: the buffer in front goes from 14 to 20
/// ps, and every other sink of its net arrives 6 ps later. The path stage gains 4 ps (see
/// `upsize_gain_includes_the_fanin_and_the_score_is_gain_per_area`).
fn fan_slack(other: f64) -> (Fix, Stage) {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    let mut fi = fanin(&f.libs, 1.0);
    fi.slack_ps = vec![-10.0, other];
    s.fanin = Some(fi);
    (f, s)
}

#[test]
fn a_side_sink_of_the_fanin_with_room_leaves_the_gain_as_it_is() {
    let (f, s) = fan_slack(100.0);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].gain_fs, 4000);
}

#[test]
fn a_side_sink_of_the_fanin_that_ends_below_the_path_lowers_the_gain() {
    // The other sink has -2 ps and ends at -8 ps; the path ends at -6 ps. The worst slack goes
    // from -10 to -8 ps: 2 ps.
    let (f, s) = fan_slack(-2.0);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].gain_fs, 2000);
}

#[test]
fn a_resize_that_helps_its_path_but_breaks_a_side_sink_is_rejected() {
    // The other sink has -9 ps and ends at -15 ps: the worst slack falls from -10 to -15 ps.
    let (f, s) = fan_slack(-9.0);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

/// `INV2` drives a 1 fF path sink and a 4 fF other sink (load 5 fF), each with a wire delay of 2
/// ps per fF and ps/fF of the driver. As `INV1` the cell takes 3 ps more and the wire to the path
/// sink 2 ps more; the buffer in front gains 6 ps, which every sink of the cell shares. The path
/// gains 1 ps; the other sink, whose wire grows by 8 ps, ends 5 ps later.
fn down_slack(other: f64) -> (Fix, Stage) {
    let mut f = fix(Limits::NONE, &[]);
    f.model.wire_k = 2.0;
    let mut s = stage(&f.libs, "INV2", vec![sink(1.0, -10.0), sink(4.0, other)]);
    s.fanin = Some(fanin(&f.libs, 3.0));
    (f, s)
}

#[test]
fn a_downsize_that_slows_an_other_sink_with_room_keeps_its_gain() {
    let (f, s) = down_slack(100.0);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(resize(&c[0]), (cell(&f.libs, "INV1"), Dir::Down));
    assert_eq!(c[0].gain_fs, 1000);
}

#[test]
fn a_downsize_that_helps_its_path_but_breaks_an_other_sink_of_the_driver_is_rejected() {
    // The other sink has the slack of the path and ends 5 ps later, though the path gains 1 ps.
    let (f, s) = down_slack(-10.0);
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
}

#[test]
fn the_gain_of_the_stage_in_front_is_shared_by_the_other_sinks_of_the_driver() {
    // The same stage with equal sinks: the buffer in front gains 6 ps for every sink and the
    // wire of each grows alike, so a sink with the slack of the path keeps the gain.
    let mut f = fix(Limits::NONE, &[]);
    f.model.wire_k = 2.0;
    let mut s = stage(&f.libs, "INV2", vec![sink(1.0, -10.0), sink(1.0, -10.0)]);
    s.fanin = Some(fanin(&f.libs, 3.0));
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].gain_fs > 0, "{c:?}");
}

#[test]
fn an_upsize_does_not_lose_to_an_other_sink_of_the_driver_it_speeds_up() {
    // The upsize makes every sink of the stage earlier: an other sink at the slack of the
    // path leaves the gain as it is.
    let f = fix(Limits::NONE, &[]);
    let s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0), sink(4.0, -10.0)]);
    let c = candidates(&s, &f.env(), &Dirs::new()).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(resize(&c[0]).1, Dir::Up);
    // 10 + 2 * 8 = 26 ps as `INV1`, 12 + 8 = 20 ps as `INV2`.
    assert_eq!(c[0].gain_fs, 6000);
}

#[test]
fn a_sink_of_a_side_input_net_counts_like_one_of_the_path_net() {
    let f = fix(Limits::NONE, &[]);
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0); 3]);
    let mut sd = side(&f.libs, 1.0, 100.0);
    sd.slack_ps = vec![-10.0, -9.0];
    s.sides = vec![sd];
    // The stage gains 10 ps, the other sink of the side net loses 6 ps (-9 to -15 ps).
    assert_eq!(candidates(&s, &f.env(), &Dirs::new()).unwrap(), []);
    s.sides[0].slack_ps = vec![-10.0, 50.0];
    assert_eq!(
        candidates(&s, &f.env(), &Dirs::new()).unwrap()[0].gain_fs,
        10_000
    );
}

#[test]
fn a_swap_counts_the_slowdown_of_the_other_sinks_of_the_nets() {
    let mut f = fix(Limits::NONE, &[]);
    f.lib.pins = vec![(0, 1.0), (1, 4.0)];
    let mut s = stage(&f.libs, "INV1", vec![sink(4.0, -10.0)]);
    let mut fi = fanin(&f.libs, 1.0);
    fi.slack_ps = vec![-10.0, -3.0];
    s.fanin = Some(fi);
    // The path net goes from 3 to 6 fF: 14 to 23 ps, 9 ps later at its other sink.
    let l = swap_loads(&s, &f.env(), 0, 1).unwrap().unwrap();
    assert_eq!(l.others_now_ps, -3.0);
    assert_eq!(l.others_after_ps, -12.0);
}
