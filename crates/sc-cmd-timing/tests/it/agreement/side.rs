//! The side-path case: an upsize loads the net of a side input, and a flop behind that net is
//! the more critical end.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use sc_cmd_timing::testing::{Opts, proposals};
use sc_opt::setup::{Dir, Move};

use super::fixture::{cell, endpoints, side_case, timer, trial};

/// The gate `g` of the fixture drives four flops on the path of input `a` (slack 160 ps); the
/// flop behind the side net of `g` has 31 ps. Every larger `nand2` speeds up the path of `a` and
/// slows that flop, so the worst slack of the cone falls with each of them. An estimate that
/// counts the slack of the other sinks of the side net does not propose them; one that does not
/// proposes them with a gain.
#[test]
fn an_upsize_that_loads_a_critical_side_net_is_no_gain() {
    for wire in ["none", "steiner"] {
        for (a, s) in [(500.0, 420.0), (460.0, 420.0)] {
            let (db, g) = side_case(a, s);
            let mut t = timer(&db, wire);
            for to in ["nand2_2", "nand2_4"] {
                let d = trial(
                    &mut t,
                    &db,
                    &sc_timing::Move::Resize {
                        inst: g,
                        to: cell(to),
                    },
                );
                assert!(
                    d.wns < -0.5,
                    "{wire}: the upsize to {to} should lose on the side flop, wns {:.2}",
                    d.wns
                );
            }
            let mut seen = 0;
            for (e, _) in endpoints(&mut t) {
                for p in proposals(&mut t, &db, e, &Opts::default()).unwrap() {
                    if p.stage.inst != g {
                        continue;
                    }
                    seen += 1;
                    for c in &p.candidates {
                        let Move::Resize { to, dir, .. } = c.mv else {
                            continue;
                        };
                        let d = trial(&mut t, &db, &sc_timing::Move::Resize { inst: g, to });
                        let est = c.gain_fs as f64 / 1000.0;
                        assert!(
                            dir == Dir::Down || est <= d.wns + 2.0,
                            "{wire}: the estimate gives {est:.1} ps for an upsize whose cone changes by {:.1} ps",
                            d.wns
                        );
                    }
                }
            }
            assert!(seen >= 4, "{wire}: the stage of g is read on {seen} paths");
        }
    }
}
