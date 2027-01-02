//! The detail of a stage and what is made of it: the estimate (the maxima) and the worst
//! value of each sink over the edges; the estimates of a model are those of its detail.
#![allow(clippy::float_cmp, reason = "exact hand values")]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::{SinkWire, StageDetail, StageEst, StageModel, StageSink};

fn w(delay_ps: f64, slew_ps: f64) -> SinkWire {
    SinkWire { delay_ps, slew_ps }
}

/// Two sinks; the fall edge has the larger load and delay, the rise edge the larger output
/// slew, and the largest slew of all is at the second sink on the fall edge.
fn detail() -> StageDetail {
    StageDetail {
        load_ff: [3.0, 3.5],
        delay_ps: [20.0, 25.0],
        out_slew_ps: [40.0, 30.0],
        sink: [
            vec![w(2.0, 41.0), w(5.0, 38.0)],
            vec![w(1.5, 31.0), w(6.0, 45.0)],
        ],
    }
}

#[test]
fn the_estimate_is_the_maximum_of_the_detail() {
    assert_eq!(
        detail().est(),
        StageEst {
            load_ff: 3.5,
            delay_ps: 25.0,
            worst_slew_ps: 45.0,
        }
    );
    // The output slew counts when no sink is slower.
    let mut d = detail();
    d.out_slew_ps[0] = 50.0;
    assert_eq!(d.est().worst_slew_ps, 50.0);
}

#[test]
fn an_edge_without_an_arc_counts_for_nothing() {
    let mut d = detail();
    d.delay_ps[1] = f64::NAN;
    d.out_slew_ps[1] = f64::NAN;
    d.sink[1] = vec![w(f64::NAN, f64::NAN); 2];
    assert_eq!(
        d.est(),
        StageEst {
            load_ff: 3.5,
            delay_ps: 20.0,
            worst_slew_ps: 41.0,
        }
    );
    let mut out = vec![w(9.0, 9.0)];
    d.worst_sinks(&mut out);
    assert_eq!(out, [w(2.0, 41.0), w(5.0, 38.0)]);
}

#[test]
fn the_worst_sink_takes_each_value_from_its_worse_edge() {
    let mut out = Vec::new();
    detail().worst_sinks(&mut out);
    assert_eq!(out, [w(2.0, 41.0), w(6.0, 45.0)]);
}

#[test]
fn a_uniform_stage_has_its_values_on_both_edges_and_no_wire() {
    let d = StageDetail::uniform(2.0, 7.0, 11.0, 3);
    assert_eq!(d.load_ff, [2.0; 2]);
    assert_eq!(d.delay_ps, [7.0; 2]);
    assert_eq!(d.out_slew_ps, [11.0; 2]);
    assert_eq!(d.sink, [vec![w(0.0, 11.0); 3], vec![w(0.0, 11.0); 3]]);
}

/// A model whose detail depends on the input slew and the driver pin.
struct M;

impl StageModel for M {
    fn stage_detail(
        &self,
        _cell: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let mut d = detail();
        d.delay_ps[0] += in_slew_ps;
        d.sink = [
            vec![w(1.0, 2.0); sinks.len()],
            vec![w(1.0, 2.0); sinks.len()],
        ];
        Ok(d)
    }

    fn driver_stage_detail(
        &self,
        _cell: LibCellId,
        out_pin: u16,
        _driver: u32,
        _at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        Ok(StageDetail::uniform(
            1.0,
            f64::from(out_pin),
            4.0,
            sinks.len(),
        ))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
}

#[test]
fn the_estimates_of_a_model_are_those_of_its_detail() {
    let at = Point { x: 0, y: 0 };
    let sinks = [StageSink {
        at,
        cap_ff: 1.0,
        pin: None,
    }];
    let c = LibCellId::new(0);
    for slew in [0.0, 10.0] {
        assert_eq!(
            M.estimate(c, at, &sinks, slew).unwrap(),
            M.stage_detail(c, at, &sinks, slew).unwrap().est()
        );
    }
    assert_eq!(M.estimate(c, at, &sinks, 10.0).unwrap().delay_ps, 30.0);
    assert_eq!(
        M.estimate_driver(c, 3, sc_buffer::NO_DRIVER, at, &sinks)
            .unwrap(),
        StageEst {
            load_ff: 1.0,
            delay_ps: 3.0,
            worst_slew_ps: 4.0,
        }
    );
}
