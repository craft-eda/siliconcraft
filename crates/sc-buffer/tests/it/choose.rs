//! The choice of a buffer for a cluster: the smallest that meets the limits of its stage.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_buffer::choose::{Stage, by_area, largest, pick};
use sc_buffer::cluster::Cx;
use sc_buffer::{BufferCell, BuildKnobs, StageDetail, StageModel, StageSink};
use sc_core::geom::Point;
use sc_core::id::LibCellId;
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
