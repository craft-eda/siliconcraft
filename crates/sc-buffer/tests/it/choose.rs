//! The choice of a buffer for a cluster: the smallest that meets the limits of its stage.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::choose::{
    Stage, by_area, fast_buffers, fast_buffers_with, largest, pick, pick_timed,
};
use sc_buffer::cluster::Cx;
use sc_buffer::{BufferCell, BuildKnobs, StageDetail, StageModel, StageSink};
use sc_steiner::{Lut, SteinerKnobs};

/// A lumped stage: the load is the sum of the pin capacitances; the slew is `slew_per_ff[cell]`
/// ps for each fF of load (a weak cell is slower).
struct Model {
    slew_per_ff: [f64; 3],
}

impl StageModel for Model {
    fn stage_detail(
        &self,
        cell: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(StageDetail::uniform(
            load,
            0.0,
            load * self.slew_per_ff[cell.raw() as usize],
            sinks.len(),
        ))
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail(cell, at, sinks, 0.0)
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
}

/// `B0` (area 2, 1 fF in, 20 fF out), `B1` (area 8, 4 fF in, 100 fF out) and the largest `B2` (area 20, 8 fF in, 500 fF out), the fallback.
fn cells() -> Vec<BufferCell> {
    let c = |id: u32, area: f64, cin: f64, max_cap: f64| BufferCell {
        cell: LibCellId::new(id),
        name: format!("B{id}"),
        area_um2: area,
        in_cap_ff: cin,
        in_fanout: 1.0,
        in_max_trans: f64::INFINITY,
        out_max_cap: max_cap,
        out_max_fanout: f64::INFINITY,
        out_max_trans: 100.0,
        in_off: Point { x: 0, y: 0 },
        out_off: Point { x: 0, y: 0 },
        width_sites: 0,
    };
    vec![
        c(0, 2.0, 1.0, 20.0),
        c(1, 8.0, 4.0, 100.0),
        c(2, 20.0, 8.0, 500.0),
    ]
}

fn knobs(gain: f64) -> BuildKnobs {
    BuildKnobs {
        share: 1.0,
        gain,
        max_fanout: f64::INFINITY,
        logical: false,
        steiner: SteinerKnobs::new(12, 0.3),
        full: false,
        critical_slack: 0.0,
        vg: false,
        dp_sinks: 64,
        punch: true,
        curve_terms: 8192,
        step_dbu: 1000,
        segments: 0,
    }
}

/// The index `pick` gives for `n` sinks of 4 fF.
fn picked(model: &Model, gain: f64, n: usize) -> usize {
    let cells = cells();
    let k = knobs(gain);
    let cx = Cx {
        model,
        bmax: &cells[largest(&cells)],
        knobs: &k,
        lut: Lut::load().unwrap(),
    };
    let sinks = vec![
        StageSink {
            at: Point { x: 0, y: 0 },
            cap_ff: 4.0,
            pin: None,
        };
        n
    ];
    let st = Stage {
        at: Point { x: 0, y: 0 },
        sinks: &sinks,
        fanout: f64::from(u32::try_from(n).unwrap()),
        min_trans: f64::INFINITY,
    };
    pick(&cx, &cells, &by_area(&cells), largest(&cells), &st).unwrap()
}

#[test]
fn a_load_the_small_buffer_meets_the_limits_for_gets_the_small_buffer_whatever_the_gain() {
    // 12 fF: the small buffer is within its 20 fF and its slew limit (12 ps against 100); a
    // gain target of 4 would allow 4 fF on it and 16 fF on the big one.
    let m = Model {
        slew_per_ff: [1.0, 0.5, 0.2],
    };
    assert_eq!(picked(&m, 4.0, 3), 0, "gain 4");
    assert_eq!(picked(&m, 100.0, 3), 0, "gain 100");
}

#[test]
fn a_broken_limit_of_the_small_buffer_picks_the_big_one() {
    let m = Model {
        slew_per_ff: [1.0, 0.5, 0.2],
    };
    // 28 fF is above the 20 fF capacitance limit of the small buffer.
    assert_eq!(picked(&m, 4.0, 7), 1, "capacitance");
    // 12 fF at 10 ps per fF is 120 ps on the small buffer (limit 100), 6 ps on the big one.
    let slow = Model {
        slew_per_ff: [10.0, 0.5, 0.2],
    };
    assert_eq!(picked(&slow, 4.0, 3), 1, "slew");
}

/// Delay `d0[cell] + k[cell] * load`, no wire.
struct Lin5 {
    d0: [f64; 5],
    k: [f64; 5],
    /// The load axis of every cell.
    axis: Vec<f64>,
}

impl StageModel for Lin5 {
    fn stage_detail(
        &self,
        cell: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        let c = cell.raw() as usize;
        Ok(StageDetail::uniform(
            load,
            self.d0[c] + self.k[c] * load,
            0.0,
            sinks.len(),
        ))
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail(cell, at, sinks, 0.0)
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }

    fn load_axis(&self, _cell: LibCellId) -> Vec<f64> {
        self.axis.clone()
    }
}

/// The stack rule of the `OpenROAD` resizer, with `R_max` the largest slope of a delay (here
/// 1.0, of `B0`): sorted by input capacitance `B0` (1), `B1`, `B3`, `B4` (4, by ID), `B2` (8).
/// `B1` against `B0`: `B0` is slower at the first load, so `B1` is kept. `B0` against `B1` has
/// the penalty 1.0 * (4 - 1) = 3, which `B1` does not make up at load 1 (3.2 + 3 > 6), so `B0`
/// stays. `B3` and `B4` are outmatched by `B1`. `B2` is slower than `B1` below a load of 30 but
/// faster above it, so neither outmatches the other.
#[test]
fn fast_buffers_drops_a_dominated_buffer_and_keeps_the_rest() {
    let mut b = cells();
    // B3: the input of B1 and a larger delay at every load: dominated. B4: a copy of B1.
    let mut b3 = b[1].clone();
    b3.cell = LibCellId::new(3);
    b3.name = "B3".into();
    let mut b4 = b[1].clone();
    b4.cell = LibCellId::new(4);
    b4.name = "B4".into();
    b.push(b3);
    b.push(b4);
    let m = Lin5 {
        // B0 is slow and small, B1 fast with a larger input, B2 the slowest at light load but
        // the best at heavy load.
        d0: [5.0, 3.0, 6.0, 4.0, 3.0],
        k: [1.0, 0.2, 0.1, 0.3, 0.2],
        axis: vec![1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0],
    };
    // B0 is not outmatched: B1 is faster but has a larger input capacitance.
    assert_eq!(fast_buffers(&m, &b, 1.0).unwrap(), [0, 1, 2]);
    // The list order does not matter.
    let rev: Vec<BufferCell> = b.iter().rev().cloned().collect();
    let got = fast_buffers(&m, &rev, 1.0).unwrap();
    let ids: Vec<u32> = got.iter().map(|&i| rev[i].cell.raw()).collect();
    assert_eq!(ids, [2, 1, 0]);
}

/// With no load axis nothing is tested, nothing outmatches anything and every buffer stays.
#[test]
fn fast_buffers_keeps_everything_when_no_load_is_tested() {
    let mut b = cells();
    let mut b3 = b[1].clone();
    b3.cell = LibCellId::new(3);
    b.push(b3);
    let m = Lin5 {
        d0: [5.0, 3.0, 6.0, 3.0, 3.0],
        k: [1.0, 0.2, 0.1, 0.2, 0.2],
        axis: Vec::new(),
    };
    assert_eq!(fast_buffers(&m, &b, 1.0).unwrap(), [0, 1, 2, 3]);
    // The same cells with a short axis: the copy of `B1` goes, and so does `B2`, which `B1`
    // outmatches at the loads up to 4.
    let m = Lin5 {
        axis: vec![1.0, 2.0, 4.0],
        ..m
    };
    assert_eq!(fast_buffers(&m, &b, 1.0).unwrap(), [0, 1]);
}

/// A share of 0 is no limit; with buffers of no capacitance limit it must not make the limit
/// NaN (0 times infinity), which no load meets, so that nothing is tested and every buffer stays.
#[test]
fn a_share_of_zero_with_no_capacitance_limit_tests_the_loads() {
    let mut b = cells();
    for c in &mut b {
        c.out_max_cap = f64::INFINITY;
    }
    let m = Lin5 {
        d0: [5.0, 3.0, 6.0, 3.0, 3.0],
        k: [1.0, 0.2, 0.1, 0.2, 0.2],
        axis: vec![1.0, 2.0, 4.0],
    };
    let none = fast_buffers(&m, &b, 0.0).unwrap();
    assert_eq!(none, fast_buffers(&m, &b, 1.0).unwrap());
    assert!(none.len() < b.len(), "{none:?}");
}

/// The drive resistance of the extra input capacitance is the one the caller gives: with 1.0 the
/// larger input of `B1` costs 3 and `B0` stays; with 0 it costs nothing and `B1`, faster at every
/// load, outmatches `B0`, which goes.
#[test]
fn fast_buffers_takes_the_drive_resistance_it_is_given() {
    let b = cells();
    let m = Lin5 {
        d0: [5.0, 3.0, 6.0, 4.0, 3.0],
        k: [1.0, 0.2, 0.1, 0.3, 0.2],
        axis: vec![1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0],
    };
    assert_eq!(fast_buffers_with(&m, &b, 1.0, 1.0).unwrap(), [0, 1, 2]);
    let got = fast_buffers_with(&m, &b, 1.0, 0.0).unwrap();
    assert!(!got.contains(&0) && got.contains(&1), "{got:?}");
}

/// `pick_timed`: three sinks of 4 fF (12 fF) with required times 100, 120 and 150 ps take the
/// buffer of `pick`, `B0` (delay 10 + 5 L = 70 ps), and the required time at its input is the
/// least required time of a sink less the delay, 30 ps; with a sink of 80 ps it is 10 ps.
#[test]
fn pick_timed_gives_the_buffer_of_pick_and_the_required_time_at_its_input() {
    let model = Lin5 {
        d0: [10.0, 20.0, 30.0, 0.0, 0.0],
        k: [5.0, 2.0, 1.0, 0.0, 0.0],
        axis: vec![0.0, 100.0],
    };
    let cells = cells();
    let bk = knobs(4.0);
    let cx = Cx {
        model: &model,
        bmax: &cells[largest(&cells)],
        knobs: &bk,
        lut: Lut::load().unwrap(),
    };
    let sinks = vec![
        StageSink {
            at: Point { x: 0, y: 0 },
            cap_ff: 4.0,
            pin: None,
        };
        3
    ];
    let st = Stage {
        at: Point { x: 0, y: 0 },
        sinks: &sinks,
        fanout: 3.0,
        min_trans: f64::INFINITY,
    };
    let order = by_area(&cells);
    let big = largest(&cells);
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let (got, req) =
        pick_timed(&cx, &cells, &order, big, &st, &[100.0, 120.0, 150.0], 0.0).unwrap();
    assert_eq!(got, pick(&cx, &cells, &order, big, &st).unwrap());
    assert_eq!(got, 0);
    assert!(near(req, 30.0), "{req}");
    let (_, req) = pick_timed(&cx, &cells, &order, big, &st, &[100.0, 80.0, 150.0], 0.0).unwrap();
    assert!(near(req, 10.0), "{req}");
}
