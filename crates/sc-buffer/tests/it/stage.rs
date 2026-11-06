//! The per-sink estimates a stage model gives by default: the Elmore delay of a straight wire
//! of the unit RC of the model from the output to each sink, and the worst slew of the stage.

use sc_api::diag::Diagnostic;
use sc_buffer::{SinkEst, StageEst, StageModel, StageSink};
use sc_core::geom::Point;
use sc_core::id::LibCellId;

/// A model with only the defaults of the per-sink estimates: the delay and slew of a stage
/// do not matter here, its unit RC does.
struct Rc(f64, f64);

impl StageModel for Rc {
    fn estimate(
        &self,
        _cell: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageEst, Diagnostic> {
        Ok(StageEst {
            load_ff: sinks.iter().map(|s| s.cap_ff).sum(),
            delay_ps: 10.0 + in_slew_ps,
            worst_slew_ps: 33.0,
        })
    }

    fn estimate_driver(
        &self,
        _cell: LibCellId,
        _out_pin: u16,
        _at: Point,
        sinks: &[StageSink],
    ) -> Result<StageEst, Diagnostic> {
        Ok(StageEst {
            load_ff: sinks.iter().map(|s| s.cap_ff).sum(),
            delay_ps: 20.0,
            worst_slew_ps: 44.0,
        })
    }

    fn wire_rc(&self) -> (f64, f64) {
        (self.0, self.1)
    }
}

fn sinks() -> [StageSink; 2] {
    [
        StageSink {
            at: Point { x: 1_000, y: 0 },
            cap_ff: 2.0,
        },
        StageSink {
            at: Point { x: 0, y: -3_000 },
            cap_ff: 5.0,
        },
    ]
}

/// `r l (c l / 2 + C)` per sink, `l` the rectilinear distance from the output: 1000 DBU into
/// 2 fF and 3000 DBU into 5 fF on 0.001 kOhm and 0.2 fF per DBU; the slew is the stage's.
#[test]
fn the_default_per_sink_estimate_is_the_elmore_delay_of_a_straight_wire() {
    let m = Rc(0.001, 0.2);
    let at = Point { x: 0, y: 0 };
    let mut out = Vec::new();
    let e = m
        .estimate_sinks(LibCellId::new(0), at, &sinks(), 7.0, &mut out)
        .unwrap();
    assert_eq!(e.delay_ps, 17.0);
    let elmore = |l: f64, cap: f64| 0.001 * l * (0.2 * l / 2.0 + cap);
    assert_eq!(
        out,
        [
            SinkEst {
                wire_ps: elmore(1_000.0, 2.0),
                slew_ps: 33.0
            },
            SinkEst {
                wire_ps: elmore(3_000.0, 5.0),
                slew_ps: 33.0
            },
        ]
    );
    let mut drv = Vec::new();
    let d = m
        .estimate_driver_sinks(LibCellId::new(0), 1, at, &sinks(), &mut drv)
        .unwrap();
    assert_eq!(d.delay_ps, 20.0);
    assert_eq!(drv[1].wire_ps, elmore(3_000.0, 5.0));
    assert_eq!(drv[0].slew_ps, 44.0);
    // A lumped model has no wire.
    let mut lumped = Vec::new();
    Rc(0.0, 0.0)
        .estimate_sinks(LibCellId::new(0), at, &sinks(), 7.0, &mut lumped)
        .unwrap();
    assert!(lumped.iter().all(|s| s.wire_ps == 0.0), "{lumped:?}");
}
