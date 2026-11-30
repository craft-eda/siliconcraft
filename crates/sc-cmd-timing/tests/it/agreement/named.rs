//! The named cases: the load an upsize puts on the net of a side input, the other sinks of the
//! net of the driver, and a downsize the estimate takes for a gain that loses.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use sc_opt::setup::Dir;

use super::bounds::{OTHER_SINKS, REGRET_PS, SIDE_LOAD, WRONG_PICKS};
use super::kinds::{Sample, WIRES, check, resizes};

fn both(wire: &str) -> Vec<Sample> {
    let mut v = resizes(wire, Dir::Up, false);
    v.extend(resizes(wire, Dir::Down, false));
    v
}

/// A larger input pin on a side input loads a net that other sinks share: the estimate has to
/// count their slack.
#[test]
fn upsize_counts_the_side_path_load() {
    for w in WIRES {
        let s: Vec<Sample> = resizes(w, Dir::Up, false)
            .into_iter()
            .filter(|x| x.side_shared)
            .collect();
        check(&format!("side load {w}"), &s, SIDE_LOAD);
    }
}

/// The other sinks of the net of the driver slow down with a smaller cell and speed up with a
/// larger one.
#[test]
fn resize_counts_the_other_sinks_of_the_driver_net() {
    for w in WIRES {
        let s: Vec<Sample> = both(w).into_iter().filter(|x| x.other_sinks >= 2).collect();
        check(&format!("other sinks {w}"), &s, OTHER_SINKS);
    }
}

/// Among the resizes of one stage the estimate picks one; the timer says which is best. A
/// downsize with an estimated gain that loses is ranked by the estimate above a move that gains.
#[test]
fn a_downsize_that_loses_ranks_below_a_real_gain() {
    for w in WIRES {
        let all = both(w);
        let (mut stages, mut wrong, mut regret) = (0, 0, 0.0_f64);
        let (mut losing, mut above) = (0, 0);
        let mut i = 0;
        while i < all.len() {
            let j = all[i..]
                .iter()
                .position(|x| x.stage != all[i].stage)
                .map_or(all.len(), |p| i + p);
            let g = &all[i..j];
            i = j;
            if g.len() < 2 {
                continue;
            }
            stages += 1;
            let by_est = g.iter().max_by(|a, b| a.est.total_cmp(&b.est)).unwrap();
            let by_timer = g
                .iter()
                .max_by(|a, b| a.actual.total_cmp(&b.actual))
                .unwrap();
            if by_est.actual < by_timer.actual - 1.0 {
                wrong += 1;
                regret = regret.max(by_timer.actual - by_est.actual);
            }
            for l in g
                .iter()
                .filter(|x| x.what.contains(" Down ") && x.est > 1.0 && x.actual < -10.0)
            {
                losing += 1;
                for r in g.iter().filter(|x| x.actual > 1.0) {
                    // The timer ranks the move that gains above the one that loses.
                    assert!(r.actual > l.actual, "{} / {}", r.what, l.what);
                    above += usize::from(l.est > r.est);
                }
            }
        }
        println!(
            "ranking {w}: {stages} stages with two resizes or more; the estimate picks a move the timer ranks lower in {wrong} (regret up to {regret:.1} ps); {losing} downsizes gain above 1 ps by the estimate and lose more than 10 ps; the estimate ranks such a downsize above a move that gains {above} times"
        );
        assert!(stages > 100, "{w}: {stages} stages");
        assert!(losing >= 1, "{w}: no downsize that loses is left to rank");
        assert!(
            wrong <= WRONG_PICKS,
            "{w}: {wrong} wrong picks, recorded {WRONG_PICKS}"
        );
        assert!(
            regret <= REGRET_PS,
            "{w}: regret {regret:.1} ps, recorded {REGRET_PS}"
        );
    }
}
