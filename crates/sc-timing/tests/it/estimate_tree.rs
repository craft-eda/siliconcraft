//! The tree of the wire estimate (`timing.estimate_tree`) on a hand-made net of 13 pins: the
//! length of the tree and the resistance and Elmore delay of the path to the far sink, for the
//! minimum-length tree and for the shallow one, against values worked out by hand. The note
//! `TIM0448` (its last part needs `SC_ASAP7`).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::Point;
use sc_steiner::{Lut, steiner};
use sc_timing::para::wire_ctx;
use sc_timing::wire::elmore::{RcTree, elmore};
use sc_timing::wire::unit_rc::UnitRc;
use sc_timing::wire::{pd_knobs, pd_unread, steiner_knobs};
use sc_timing::{TimingKnobs, WireKnobs};

use crate::layer_rc::with_rc;

/// 1000 DBU are one um.
const DBU: f64 = 1000.0;
/// kOhm per um and fF per um of every wire, and the pin capacitance of a sink in fF.
const R: f64 = 0.1;
const C: f64 = 0.2;
const PIN: f64 = 1.0;

/// The net, in um: the driver at the origin, a hook around it.
///
/// ```text
///   y 2.5      t2  t3  t4  t5  r2
///   y 1                        r1
///   y 0    D   b1  b2  b3  b4  b5  b6      (r1 and r2 above b6)
///          x 0   1   2   3   4   5   6
/// ```
///
/// Pins: 0 the driver, 1 to 6 `b1` to `b6` at `(1..6, 0)`, 7 `r1` at `(6, 1)`, 8 `r2` at
/// `(6, 2.5)`, 9 to 12 `t5` down to `t2` at `(5..2, 2.5)`. The far sink is `t2`, pin 12.
fn pins() -> Vec<(Point, u32)> {
    let mut at = vec![(0, 0)];
    at.extend((1..=6).map(|x| (x * 1000, 0)));
    at.extend([(6000, 1000), (6000, 2500)]);
    at.extend((2..=5).rev().map(|x| (x * 1000, 2500)));
    (0u32..)
        .zip(at)
        .map(|(id, (x, y))| (Point { x, y }, id))
        .collect()
}

/// The far sink `t2`.
const FAR: usize = 12;

/// The length of the tree in um, and the resistance in kOhm and the Elmore delay in ps of the
/// path from the driver to the far sink.
fn far(tk: &TimingKnobs) -> (f64, f64, f64) {
    let pins = pins();
    let tree = steiner(&pins, &steiner_knobs(tk), Lut::load().unwrap());
    let unit = UnitRc {
        h: (R, C),
        v: (R, C),
        via: sc_timing::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    };
    let mut caps = vec![PIN; pins.len()];
    caps[0] = 0.0;
    let rc = RcTree::build(&tree, &unit, DBU, &caps);
    let at = rc.node[FAR] as usize;
    let mut path_r = 0.0;
    let mut n = at;
    while n != 0 {
        path_r += rc.r[n];
        n = rc.parent[n] as usize;
    }
    #[allow(clippy::cast_precision_loss, reason = "a short length")]
    let um = tree.length() as f64 / DBU;
    (um, path_r, elmore(&rc)[at])
}

fn close(got: f64, want: f64) -> bool {
    (got - want).abs() < 1e-9
}

/// The shortest tree is the chain along the hook: any other link between the two rows is 2.5 um
/// against 1 um at `r2`. Its length is 6 + 1 + 1.5 + 4 = 12.5 um, and the far sink is at its
/// end: 12.5 um of wire, 1.25 kOhm.
///
/// Elmore delay of the far sink: per segment of the chain, its resistance times half its own
/// capacitance, the wire behind it and the pins at and behind its end.
///
/// ```text
/// D-b1 .. b5-b6   0.1 * (0.2 * (12.0, 11.0, 10.0, 9.0, 8.0, 7.0) + (12, 11, 10, 9, 8, 7))
///                 = 1.44 + 1.32 + 1.20 + 1.08 + 0.96 + 0.84            = 6.84
/// b6-r1           0.1  * (0.2 * 6.0  + 6)                               = 0.72
/// r1-r2 (1.5 um)  0.15 * (0.2 * 4.75 + 5)                               = 0.8925
/// r2-t5 .. t3-t2  0.1 * (0.2 * (3.5, 2.5, 1.5, 0.5) + (4, 3, 2, 1))
///                 = 0.47 + 0.35 + 0.23 + 0.11                           = 1.16
///                                                                 total = 9.6125 ps
/// ```
#[test]
fn the_default_tree_is_the_shortest_and_the_far_sink_is_at_its_end() {
    let tk = TimingKnobs::default();
    assert_eq!(tk.estimate_tree, "min_length");
    let (um, r, d) = far(&tk);
    assert!(close(um, 12.5), "length {um}");
    assert!(close(r, 1.25), "path resistance {r}");
    assert!(close(d, 9.6125), "Elmore {d}");
    // The Prim-Dijkstra knobs are not read: a degree below the net changes nothing.
    let tk = TimingKnobs {
        pd_degree: 2,
        pd_alpha: 1.0,
        ..TimingKnobs::default()
    };
    assert_eq!(far(&tk), (um, r, d));
}

/// The shallow tree (13 pins are above `timing.pd_degree` 11; weight 0.45). Prim-Dijkstra adds
/// the pin with the least `0.45 * path length of the tree node + distance to it`:
/// `b1` to `b6` along the row (1, 1.45, 1.9, 2.35, 2.8, 3.25), then `t2` from `b2`
/// (0.45 * 2 + 2.5 = 3.4, before `r1` at 0.45 * 6 + 1 = 3.7), `t3` (0.45 * 4.5 + 1 = 3.025),
/// `t4` (3.475), `r1` (3.7), `t5` (0.45 * 6.5 + 1 = 3.925) and `r2` from `t5`
/// (0.45 * 7.5 + 1 = 4.375, against 0.45 * 7 + 1.5 = 4.65 from `r1`).
/// Length 6 + 1 + 2.5 + 3 + 1 = 13.5 um, 1 um more than the shortest tree; the far sink of
/// that tree is 4.5 um from the driver, 0.45 kOhm.
///
/// ```text
/// D-b1            0.1  * (0.2 * 13.0 + 12)   = 1.46
/// b1-b2           0.1  * (0.2 * 12.0 + 11)   = 1.34
/// b2-t2 (2.5 um)  0.25 * (0.2 * 5.25 + 5)    = 1.5125
///                                      total = 4.3125 ps
/// ```
#[test]
fn the_shallow_tree_is_longer_and_brings_the_far_sink_near() {
    let tk = TimingKnobs {
        estimate_tree: "shallow".to_owned(),
        ..TimingKnobs::default()
    };
    assert_eq!(steiner_knobs(&tk), pd_knobs(&tk));
    let (um, r, d) = far(&tk);
    assert!(close(um, 13.5), "length {um}");
    assert!(close(r, 0.45), "path resistance {r}");
    assert!(close(d, 4.3125), "Elmore {d}");
    // Under `shallow` the degree is read: above the net, the tree is the shortest one again.
    let tk = TimingKnobs {
        pd_degree: 13,
        ..tk
    };
    let (um, r, _) = far(&tk);
    assert!(close(um, 12.5) && close(r, 1.25), "{um} {r}");
}

/// `TIM0448`: a Prim-Dijkstra knob off its default is named when the estimate does not read it,
/// and only then; the wire context of a timer carries the note.
#[test]
fn a_pd_knob_the_estimate_does_not_read_is_named() {
    let set = |degree: i64, alpha: f64, tree: &str| TimingKnobs {
        pd_degree: degree,
        pd_alpha: alpha,
        estimate_tree: tree.to_owned(),
        ..TimingKnobs::default()
    };
    assert!(pd_unread(&TimingKnobs::default()).is_none());
    assert!(pd_unread(&set(20, 0.3, "shallow")).is_none());
    let n = pd_unread(&set(20, 0.45, "min_length")).unwrap();
    assert_eq!(n.code().as_str(), "TIM0448");
    assert!(
        n.message.starts_with(
            "`timing.pd_degree` = 20 is set and `timing.estimate_tree` is `min_length`"
        ),
        "{}",
        n.message
    );
    assert!(!n.message.contains("pd_alpha"), "{}", n.message);
    let n = pd_unread(&set(20, 0.3, "min_length")).unwrap();
    assert!(
        n.message
            .starts_with("`timing.pd_degree` = 20 and `timing.pd_alpha` = 0.3 are set"),
        "{}",
        n.message
    );
    assert!(
        n.message
            .contains("applies to the topology of the global router"),
        "{}",
        n.message
    );
    // The layer range of the kit of `wire_c_table`: the layer above it has no RC.
    let wk = WireKnobs {
        signal_layer_range: vec!["M1".to_owned(), "M9".to_owned()],
        ..WireKnobs::default()
    };
    let codes = |tk: &TimingKnobs| -> Vec<String> {
        wire_ctx(with_rc(), tk, &wk)
            .unwrap()
            .notes
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .filter(|c| c == "TIM0448")
            .collect()
    };
    assert_eq!(codes(&set(11, 0.3, "min_length")), ["TIM0448"]);
    assert_eq!(codes(&set(11, 0.3, "shallow")), Vec::<String>::new());
    assert_eq!(codes(&TimingKnobs::default()), Vec::<String>::new());
}
