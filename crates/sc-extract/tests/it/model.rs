//! Extraction from a wire model with closed formulas, so that each value is a hand calculation.
//!
//! The fixture has m1 (along x), m2 (along y) and m3 (along x), 0.14 um wide by default, with a
//! pitch of 0.34 um: the longest piece is 4 x 4 x 0.34 = 5.44 um long.

use std::sync::Mutex;

use craft_core::geom::{Orient, Rect};
use craft_core::id::{LayerId, NetId};
use craft_db::{PlaceStatus, Seg};
use craft_kernel::{Job, determinism_check};
use sc_extract::{
    Around, Extraction, LayerCap, Line, Neighbour, NoAnswer, Past, Scratch, Tip, ViaCut, WireCap,
    WireEnd, WireModel, extract_model,
};

use crate::common::*;

/// Coupling to a neighbour in fF/um, times the gap in um.
pub(crate) const SIDE: f64 = 0.01;
/// fF/um to the metal below and above for a covered share of 1.
const DOWN: f64 = 0.2;
pub(crate) const UP: f64 = 0.3;
/// fF/um to ground behind the metal below and above.
pub(crate) const G_DOWN: f64 = 0.05;
pub(crate) const G_UP: f64 = 0.02;
/// kOhm/um of a wire 1 um wide at 0 degrees.
pub(crate) const RHO: f64 = 0.001;
/// fF/um to the wires three metals above, times their distance over their width.
const THIRD: f64 = 0.08;

/// Coupling `SIDE / gap` plus 1 per mask number of the neighbour, crossing coupling by the
/// covered share, constant ground. It has no answer for a wire of the width `refuse_um`; `bad` is
/// its coupling to the left whatever is there, `reach_um` its reach (1 um).
#[derive(Default)]
pub(crate) struct Closed {
    /// Whether the metal below and above has a size that it does not have.
    pub nearest: [bool; 2],
    pub(crate) refuse_um: Option<f64>,
    pub(crate) reach_um: Option<f64>,
    /// The capacitance and the reach of the end of a wire, both 0 without it.
    pub(crate) end: Option<Result<(f64, f64), NoAnswer>>,
    /// The least gap of a neighbour past its end.
    pub(crate) least_um: f64,
    pub(crate) bad: Option<f64>,
    /// What an end has to each rectangle above that is within 1 um of it.
    pub(crate) takes: f64,
    /// What faces the end of a neighbour counts.
    pub(crate) faces: bool,
    /// What the cuts of a via have, and what it was asked with.
    pub(crate) cut: Option<f64>,
    pub(crate) cuts: Mutex<Vec<[sc_extract::AtCut; 2]>>,
    /// No answer for the end of a neighbour.
    pub(crate) no_past: bool,
    /// What an end has to a neighbour on the left and on the right.
    pub(crate) aside: [f64; 2],
    /// What an end has to each rectangle past it, within 1 um to the side and 2 um along.
    pub(crate) front: f64,
    /// How much longer the metal is at an end with nothing in front of it.
    pub(crate) longer_um: f64,
    /// How far it looks for wires three metals above.
    pub(crate) third_um: Option<f64>,
    pub(crate) asked: Mutex<Vec<(Line, Asked)>>,
    pub(crate) tips: Mutex<Vec<Seen>>,
    /// The questions about the ends of neighbours.
    pub(crate) ends_beside: Mutex<Vec<(Line, EndBeside)>>,
}

/// What a question about the end of a neighbour had.
#[derive(Clone, Debug)]
pub(crate) struct EndBeside {
    right: bool,
    above: Vec<sc_extract::Near>,
    from_um: f64,
    wire_um: [f64; 2],
    ahead_um: Option<f64>,
}

/// What a question about an end had.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    run_um: f64,
    at_end: bool,
    ahead: Option<sc_extract::Ahead>,
    front: Vec<sc_extract::Near>,
}

/// A question: the length of the piece, and the rectangles of the next layers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Asked {
    pub(crate) length_um: f64,
    pub(crate) next: [Vec<sc_extract::Near>; 2],
}

/// The part of a piece that each rectangle covers. They do not lie on each other here.
fn covered(near: &[sc_extract::Near], width: f64, length: f64) -> Vec<f64> {
    let inside = |s: [f64; 2], lo: f64, hi: f64| (s[1].min(hi) - s[0].max(lo)).max(0.0);
    let area = |n: &sc_extract::Near| {
        inside(n.shape.across, -0.5 * width, 0.5 * width) * inside(n.shape.along, 0.0, length)
    };
    near.iter().map(|n| area(n) / (width * length)).collect()
}

impl WireModel for Closed {
    fn reach_um(&self, _: u8) -> f64 {
        self.reach_um.unwrap_or(1.0)
    }

    fn next_reach(&self, _: &Line, _: &mut Scratch) -> [[f64; 2]; 2] {
        [[2.0, 1.0]; 2]
    }

    fn capacitance(
        &self,
        line: &Line,
        around: &Around<'_>,
        scratch: &mut Scratch,
    ) -> Result<WireCap, NoAnswer> {
        let length_um = around.length_um;
        // From the start of the piece, as the tests say them.
        let next = around.next.map(|list| {
            let piece = |n: &sc_extract::Near| {
                let mut n = *n;
                n.shape.along = n.shape.along.map(|v| v - around.from_um);
                n
            };
            list.iter().map(piece).collect::<Vec<_>>()
        });
        self.asked.lock().unwrap().push((
            *line,
            Asked {
                length_um,
                next: next.clone(),
            },
        ));
        if self.refuse_um == Some(line.width_um) {
            return Err(NoAnswer {
                reason: "the width is not in the model",
            });
        }
        let side = |n: Option<Neighbour>| n.map_or(0.0, |n| SIDE / n.gap_um + f64::from(n.mask));
        for (side, per_um) in [DOWN, UP].into_iter().enumerate() {
            let parts = covered(&next[side], line.width_um, length_um);
            scratch.next[side].extend(parts.iter().map(|p| p * per_um));
        }
        let crossing = |side: usize| scratch.next[side].iter().sum();
        Ok(WireCap {
            left: self.bad.unwrap_or(side(line.left)),
            right: 2.0 * side(line.right),
            below: LayerCap {
                crossing: crossing(0),
                ground: G_DOWN,
                ..LayerCap::default()
            },
            above: LayerCap {
                crossing: crossing(1),
                ground: G_UP,
                third: around.third[1].map_or(0.0, |m| THIRD * m.width_um / m.space_um),
                ..LayerCap::default()
            },
            nearest: self.nearest,
        })
    }

    fn tip(&self, line: &Line, tip: &Tip<'_>, scratch: &mut Scratch) -> Result<WireCap, NoAnswer> {
        self.tips.lock().unwrap().push(Seen {
            run_um: tip.run_um,
            at_end: tip.at_end,
            ahead: tip.ahead,
            front: tip.front.to_vec(),
        });
        scratch.front.resize(tip.front.len(), self.front);
        let (ground, _) = self.end.unwrap_or(Ok((0.0, 0.0)))?;
        let asked = self.asked.lock().unwrap();
        // Another net can have asked in between, in parallel.
        let last = &asked.iter().rfind(|a| a.0 == *line).unwrap().1;
        let at = if tip.at_end { last.length_um } else { 0.0 };
        let near = last.next[1].iter().map(|n| {
            let [from, to] = n.shape.along;
            if from < at + 1.0 && to > at - 1.0 {
                self.takes
            } else {
                0.0
            }
        });
        scratch.next[1].extend(near);
        let above = LayerCap {
            crossing: scratch.next[1].iter().sum(),
            ground,
            ..LayerCap::default()
        };
        Ok(WireCap {
            above,
            left: line.left.map_or(0.0, |_| self.aside[0]),
            right: line.right.map_or(0.0, |_| self.aside[1]),
            ..WireCap::default()
        })
    }

    fn front_reach(&self, _: u8) -> [f64; 2] {
        if self.front > 0.0 {
            [1.0, 2.0]
        } else {
            [0.0; 2]
        }
    }

    fn moves_ends(&self, _: u8) -> bool {
        self.longer_um > 0.0
    }

    fn longer(&self, _: u8, end: &WireEnd) -> Result<f64, NoAnswer> {
        Ok(if end.ahead.is_some() {
            0.0
        } else {
            self.longer_um
        })
    }

    fn third(&self, _: u8, _: &Around<'_>) -> [Option<f64>; 2] {
        [None, self.third_um]
    }

    fn wire_res(&self, line: &Line, temp_c: f64) -> Result<f64, NoAnswer> {
        if self.refuse_um == Some(line.width_um) {
            return Err(NoAnswer {
                reason: "the width is not in the model",
            });
        }
        // A wire with a neighbour on the left has twice the resistance.
        let near = if line.left.is_some() { 2.0 } else { 1.0 };
        Ok(near * RHO / line.width_um * (1.0 + temp_c / 100.0))
    }

    fn past(&self, _: u8) -> Result<Past, NoAnswer> {
        let (_, reach_um) = self.end.unwrap_or(Ok((0.0, 0.0)))?;
        Ok(Past {
            reach_um,
            least_gap_um: self.least_um,
        })
    }

    /// With `faces`, a tenth of the way to what faces the end; else all of the reach.
    fn past_end(
        &self,
        line: &Line,
        end: &sc_extract::NeighbourEnd<'_>,
        _: &mut Scratch,
    ) -> Result<f64, NoAnswer> {
        let seen = EndBeside {
            right: end.right,
            above: end.next[1].to_vec(),
            from_um: end.from_um,
            wire_um: end.wire_um,
            ahead_um: end.ahead_um,
        };
        self.ends_beside.lock().unwrap().push((*line, seen));
        if self.no_past {
            return Err(NoAnswer {
                reason: "no number for it",
            });
        }
        let all = self.past(line.metal)?.reach_um;
        let ahead = end.ahead_um.filter(|_| self.faces);
        Ok(ahead.map_or(all, |d| 0.1 * d))
    }

    fn cut_reach(&self, _: &ViaCut) -> [f64; 2] {
        [1.0; 2]
    }

    fn cut_cap(
        &self,
        _: &ViaCut,
        around: &[sc_extract::AtCut; 2],
    ) -> Result<Option<sc_extract::CutCap>, NoAnswer> {
        self.cuts.lock().unwrap().push(*around);
        let other_pin = around.iter().any(|a| a.on_pin > 0.0);
        Ok(self.cut.map(|ff| sc_extract::CutCap { ff, other_pin }))
    }

    fn via_res(&self, cut: &ViaCut, temp_c: f64) -> Result<f64, NoAnswer> {
        match (cut.below, cut.size_um) {
            (1, None) => Ok(0.5 + temp_c / 100.0),
            // The size, and the ends of the pads from the centre of the cut.
            (1, Some([x, y])) => {
                let [low, high] = cut.pads;
                Ok(0.001 / (x * x) + y + 10.0 * low.x[1] - 100.0 * high.y[0])
            }
            _ => Err(NoAnswer {
                reason: "no such cut",
            }),
        }
    }
}

pub(crate) fn go(w: &World, m: &Closed) -> Extraction {
    extract_model(
        &w.db.snapshot(),
        &sc_extract::ModelOf::new(m, 25.0),
        &metal_of,
        &|_| None,
        sc_extract::Keep::Nodes,
        &Job::new(None),
    )
    .unwrap()
}

pub(crate) fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} is not {b}");
}

/// The coupling of `a` to `b` as the wires of `a` see it.
pub(crate) fn to(e: &Extraction, a: NetId, b: NetId) -> f64 {
    let n = e.nets.iter().find(|n| n.net == a).unwrap();
    n.couplings
        .by_node()
        .unwrap()
        .iter()
        .filter(|c| c.net == b)
        .map(|c| c.ff)
        .sum()
}

pub(crate) fn ground(e: &Extraction, a: NetId) -> f64 {
    let n = e.nets.iter().find(|n| n.net == a).unwrap();
    n.rc.gnd.iter().sum()
}

pub(crate) fn codes(e: &Extraction) -> Vec<&str> {
    e.diags.iter().map(|d| d.code().as_str()).collect()
}

/// A wire along x and one along y with a neighbour on one side each: the lower coordinate is
/// the left side in both directions.
#[test]
fn left_is_the_side_of_the_lower_coordinate_in_both_directions() {
    let mut w = World::new();
    let [a, low, high, v, west, east] =
        w.route(["a", "low", "high", "v", "west", "east"], |t, n| {
            let h = |t: &mut craft_db::Txn<'_>, net, y| {
                t.add_seg(wire(net, M1, pt(0, y), pt(10_000, y), 140))
                    .unwrap();
            };
            // Gaps of 0.2 um below and 0.4 um above.
            h(t, n[0], 0);
            h(t, n[1], -340);
            h(t, n[2], 540);
            let v = |t: &mut craft_db::Txn<'_>, net, x| {
                t.add_seg(wire(net, M2, pt(x, 50_000), pt(x, 60_000), 140))
                    .unwrap();
            };
            // Gaps of 0.4 um on the left and 0.2 um on the right.
            v(t, n[3], 50_000);
            v(t, n[4], 49_460);
            v(t, n[5], 50_340);
        });
    let e = go(&w, &Closed::default());
    assert!(e.diags.is_empty(), "{:?}", e.diags);
    // 10.14 um of metal.
    close(to(&e, a, low), 10.14 * SIDE / 0.2);
    close(to(&e, a, high), 10.14 * 2.0 * SIDE / 0.4);
    close(to(&e, v, west), 10.14 * SIDE / 0.4);
    close(to(&e, v, east), 10.14 * 2.0 * SIDE / 0.2);
    // A side without a neighbour in reach has no coupling, and ground is what is behind.
    close(ground(&e, a), 10.14 * (G_DOWN + G_UP));
    let n = &e.nets[0];
    assert_eq!(
        (n.net, n.couplings.by_node().unwrap().len()),
        (a, 4),
        "two nodes, two nets"
    );
    assert_eq!(n.rc.couple, []);
    // The fold is ground plus the own view of the couplings.
    let folded = e.clone().folded();
    close(
        folded[0].1.gnd.iter().sum(),
        10.14 * (G_DOWN + G_UP + SIDE / 0.2 + 2.0 * SIDE / 0.4),
    );
    // A pair is the mean of both views: `a` sees `low` on its left, `low` sees `a` on its right.
    let pairs = e.pairs().unwrap();
    let p = pairs.iter().find(|p| (p.a, p.b) == (a, low)).unwrap();
    close(p.from_a.unwrap(), 10.14 * SIDE / 0.2);
    close(p.from_b.unwrap(), 10.14 * 2.0 * SIDE / 0.2);
    close(p.ff, 10.14 * 1.5 * SIDE / 0.2);
    let text = e.pairs_text(&w.db.snapshot().design).unwrap();
    assert!(text.starts_with("net\tnet\tff\na\tlow\t"), "{text}");
    assert_eq!(text.lines().count(), 1 + pairs.len());
}

/// Two wires end beside each other: the wire is cut there, and each net has its part only. The
/// resistance has the same cut.
#[test]
fn a_neighbour_counts_over_the_length_beside_it() {
    let mut w = World::new();
    let [a, b, c] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        // The metal ends at 4.0 and starts at 6.0 um, on the left side.
        t.add_seg(wire(b, M1, pt(0, -340), pt(3_930, -340), 140))
            .unwrap();
        t.add_seg(wire(c, M1, pt(6_070, -440), pt(10_000, -440), 140))
            .unwrap();
    });
    let e = go(&w, &Closed::default());
    // From -0.07 to 4.0 um with a gap of 0.2 um and from 6.0 to 10.07 um with one of 0.3 um.
    close(to(&e, a, b), 4.07 * SIDE / 0.2);
    close(to(&e, a, c), 4.07 * SIDE / 0.3);
    // `b` and `c` are 2 um apart in the direction of the wire: they see `a` only.
    close(to(&e, b, a), 4.07 * 2.0 * SIDE / 0.2);
    close(to(&e, b, c), 0.0);
    // Twice the resistance where there is a neighbour on the left, at 25 degrees.
    let r = RHO / 0.14 * 1.25;
    close(e.nets[0].rc.res[0].2, (2.0 * 2.0 * 4.07 + 2.0) * r);
}

/// Breaks when the question about the end of a neighbour has not both gaps as they are there, the metal above by its place
/// from the end, where the wire begins and ends from there, or what faces the end; or when a neighbour does not act as far
/// as the answer says.
#[test]
fn the_end_of_a_neighbour_is_asked_for_with_what_is_around_it() {
    let mut w = World::new();
    let [a, b, _, _] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        let mut low = |net, x: [i32; 2], y| {
            t.add_seg(wire(net, M1, pt(x[0], y), pt(x[1], y), 140))
                .unwrap();
        };
        low(a, [70, 9_930], 0);
        // On the left `b` ends at 4 um, and `c` begins in line with it at 6 um. `d` is on the right up to 5 um.
        low(b, [70, 3_930], -340);
        low(c, [6_070, 9_930], -340);
        low(d, [70, 4_930], 640);
        t.add_seg(wire(c, M2, pt(4_500, -2_000), pt(4_500, 2_000), 140))
            .unwrap();
    });
    let m = Closed {
        end: Some(Ok((0.0, 0.5))),
        faces: true,
        ..Closed::default()
    };
    let e = go(&w, &m);
    // `b` and `c` act a tenth of the 2 um between them.
    close(to(&e, a, b), 4.2 * SIDE / 0.2);
    let seen = m.ends_beside.lock().unwrap();
    let near = |x: f64, y: f64| (x - y).abs() < 1e-9;
    // Of `a`, at the end of `b`.
    let here = seen.iter().filter(|(q, s)| {
        !s.right && near(s.wire_um[0], -4.0) && q.right.is_some_and(|n| near(n.gap_um, 0.5))
    });
    let here: Vec<_> = here.collect();
    assert_eq!(here.len(), 1, "{seen:?}");
    let (q, end) = here[0];
    assert!(near(q.left.unwrap().gap_um, 0.2), "{q:?}");
    assert!(near(end.wire_um[1], 6.0), "{end:?}");
    assert!(near(end.ahead_um.unwrap(), 2.0), "{end:?}");
    assert_eq!(end.above.len(), 1, "{end:?}");
    let along = end.above[0].shape.along;
    let along = along.map(|v| v - end.from_um);
    assert!(near(along[0], 0.43) && near(along[1], 0.57), "{end:?}");
    // At the end of `d` nothing is on the left, and nothing faces it.
    let other = seen.iter().filter(|(q, s)| s.right && q.left.is_none());
    let other: Vec<_> = other.filter(|(_, s)| near(s.wire_um[0], -5.0)).collect();
    assert_eq!(other.len(), 1, "{seen:?}");
    assert_eq!(other[0].1.ahead_um, None);
}

/// Breaks when a neighbour acts past its end where the model has no answer for that end, or nothing says so.
#[test]
fn a_neighbour_without_an_answer_for_its_end_acts_as_drawn() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(9_930, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(70, -340), pt(3_930, -340), 140))
            .unwrap();
    });
    for (no_past, length) in [(false, 4.5), (true, 4.0)] {
        let m = Closed {
            end: Some(Ok((0.0, 0.5))),
            no_past,
            ..Closed::default()
        };
        let e = go(&w, &m);
        close(to(&e, a, b), length * SIDE / 0.2);
        let told = e.diags.iter().filter(|d| d.code().as_str() == "EXT0138");
        let told: Vec<&String> = told.map(|d| &d.message).collect();
        assert_eq!(told.len(), usize::from(no_past), "{told:?}");
        assert!(told.iter().all(|t| t.contains("no number for it")));
    }
}

/// The gap and the width of a neighbour are in the question up to the reach of the model (1 um),
/// and a wire farther away is no neighbour.
#[test]
fn a_neighbour_is_a_wire_within_the_reach() {
    let mut w = World::new();
    let [a, _, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        // Gaps of 1.0 um on the left and 1.001 um on the right.
        t.add_seg(wire(b, M1, pt(100, -1_170), pt(1_100, -1_170), 200))
            .unwrap();
        t.add_seg(wire(c, M1, pt(70, 1_141), pt(1_130, 1_141), 140))
            .unwrap();
    });
    let m = Closed::default();
    let e = go(&w, &m);
    // The nets ask in any order; only `a` has a neighbour on its left.
    let asked = m.asked.lock().unwrap();
    let q: Vec<&Line> = asked
        .iter()
        .map(|q| &q.0)
        .filter(|l| l.left.is_some())
        .collect();
    let left = Neighbour {
        gap_um: 1.0,
        width_um: 0.2,
        mask: 0,
    };
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!((q[0].left, q[0].right), (Some(left), None));
    assert_eq!(e.nets[0].couplings.by_node().unwrap().len(), 2);
    close(ground(&e, a), 1.2 * (G_DOWN + G_UP));
}

/// The capacitance goes to the nodes of the resistor it lies in.
#[test]
fn a_node_has_half_of_the_pieces_beside_it() {
    let mut w = World::new();
    let [_, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        // A stub at 2 um makes a node there.
        t.add_seg(wire(a, M1, pt(2_000, 0), pt(2_000, 3_000), 140))
            .unwrap();
        // A neighbour from 6 um on.
        t.add_seg(wire(b, M1, pt(6_070, -340), pt(10_000, -340), 140))
            .unwrap();
    });
    let e = go(&w, &Closed::default());
    let n = &e.nets[0];
    let at = |x, y| u32::try_from(node_at(&n.rc, M1, pt(x, y))).unwrap();
    let half = 4.07 * SIDE / 0.2 / 2.0;
    let got: Vec<(u32, NetId)> = n
        .couplings
        .by_node()
        .unwrap()
        .iter()
        .map(|c| (c.node, c.net))
        .collect();
    let mut want = vec![(at(2_000, 0), b), (at(10_000, 0), b)];
    want.sort_unstable();
    assert_eq!(got, want);
    n.couplings
        .by_node()
        .unwrap()
        .iter()
        .for_each(|c| close(c.ff, half));
    // The first piece is 2.07 um with its end; nothing of it is on the far node.
    close(n.rc.gnd[at(0, 0) as usize], 2.07 * (G_DOWN + G_UP) / 2.0);
}

/// Breaks when metal on the next layer cuts a wire, when a rectangle is moved, turned or cut off at the piece, or
/// when its coupling goes to another net.
#[test]
fn the_metal_of_the_next_layer_is_in_the_question_as_it_is() {
    let mut w = World::new();
    // 1.2 um of metal. Above it two wires of 0.14 um of `b`, one of 0.2 um of `c` and
    // one of 0.14 um of `d`, which ends on the middle of `a` and covers half of its width.
    let [a, b, c, d] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        for (net, x, top, width) in [
            (b, 200, 5_000, 140),
            (b, 600, 5_000, 140),
            (c, 880, 5_000, 200),
            (d, 1_100, -70, 140),
        ] {
            t.add_seg(wire(net, M2, pt(x, -5_000), pt(x, top), width))
                .unwrap();
        }
    });
    let m = Closed::default();
    let e = go(&w, &m);
    // Covered: 0.28 + 0.2 + 0.07 of 1.2 um.
    let all = 1.2 * UP * (0.55 / 1.2);
    close(to(&e, a, b), all * 0.28 / 0.55);
    close(to(&e, a, c), all * 0.2 / 0.55);
    close(to(&e, a, d), all * 0.07 / 0.55);
    close(ground(&e, a), 1.2 * (G_DOWN + G_UP));
    let asked = m.asked.lock().unwrap();
    let of_a: Vec<_> = asked.iter().filter(|q| q.0.metal == 1).collect();
    assert_eq!(of_a.len(), 1, "no cut at a crossing wire: {of_a:?}");
    let of_a = &of_a[0].1;
    close(of_a.length_um, 1.2);
    assert_eq!(of_a.next[0], []);
    let mut found: Vec<[f64; 4]> = of_a.next[1]
        .iter()
        .map(|n| {
            [
                n.shape.along[0],
                n.shape.along[1],
                n.shape.across[0],
                n.shape.across[1],
            ]
        })
        .collect();
    found.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let want = [
        [0.13, 0.27, -5.07, 5.07],
        [0.53, 0.67, -5.07, 5.07],
        [0.78, 0.98, -5.1, 5.1],
        [1.03, 1.17, -5.07, 0.0],
    ];
    assert_eq!(found.len(), want.len());
    let pairs = found.iter().flatten().zip(want.iter().flatten());
    pairs.for_each(|(a, b)| close(*a, *b));
}

/// A wire that covers half of the width counts half, and a crossing wire over the end of the
/// wire counts by the part that is over it.
#[test]
fn a_partly_covered_wire_counts_the_covered_area() {
    let mut w = World::new();
    let [a, along, end] = w.route(["a", "along", "end"], |t, [a, along, end]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        // Along the wire on m2 over its upper half, from 0 to 10 um.
        t.add_seg(wire(along, M2, pt(70, 70), pt(9_930, 70), 140))
            .unwrap();
        // Across a second wire of the same net far away, half over its end.
        t.add_seg(wire(a, M1, pt(20_070, 0), pt(21_130, 0), 140))
            .unwrap();
        t.add_seg(wire(end, M2, pt(21_200, -900), pt(21_200, 900), 200))
            .unwrap();
    });
    let e = go(&w, &Closed::default());
    close(to(&e, a, along), 1.2 * UP * 0.5);
    close(to(&e, a, end), UP * 0.1);
}

/// Breaks when metal of a size that the model does not have is not counted for the side that it is on, or told for each net
/// or layer alone.
#[test]
fn metal_of_another_size_is_counted_by_side_and_told_once() {
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M3, pt(70, 9_000), pt(2_130, 9_000), 140))
            .unwrap();
    });
    let m = Closed {
        nearest: [false, true],
        ..Closed::default()
    };
    let e = go(&w, &m);
    assert_eq!(codes(&e), ["EXT0135"]);
    assert!(
        e.diags[0].message.starts_with(
            "of 3.400 um of wire 0.000 um have metal on the next layer below, and 3.400 um above"
        ),
        "{}",
        e.diags[0].message
    );
    let lengths: Vec<[f64; 2]> = e.coverage.iter().map(|c| c.nearest_um).collect();
    assert_eq!(lengths, [[0.0, 1.2], [0.0, 2.2]]);
    assert_eq!(codes(&go(&w, &Closed::default())), [""; 0]);
}

/// A wire of the next layer that ends beside the wire or over it is in the question: what it does is for the
/// model to say. This one counts the covered part of the width.
#[test]
fn a_wire_that_ends_beside_is_not_across() {
    for (top, part) in [(-106, 0.0), (-70, 0.0), (-35, 0.25), (35, 0.75), (900, 1.0)] {
        let mut w = World::new();
        let [a, b] = w.route(["a", "b"], |t, [a, b]| {
            t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
                .unwrap();
            // Its metal goes half a width past the point.
            t.add_seg(wire(b, M2, pt(600, -5_000), pt(600, top - 70), 140))
                .unwrap();
        });
        let m = Closed::default();
        let e = go(&w, &m);
        close(to(&e, a, b), UP * 0.14 * part);
        let asked = m.asked.lock().unwrap();
        let next = &asked.iter().find(|q| q.0.metal == 1).unwrap().1.next[1];
        assert_eq!(next.len(), 1, "top {top}");
        close(next[0].shape.across[1], f64::from(top) / 1_000.0);
    }
}

/// Two routed shapes of a net that lie on each other cover once.
#[test]
fn shapes_on_each_other_cover_once() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        // From 0.43 to 0.57 um and from 0.47 to 0.61 um.
        for x in [500, 540] {
            t.add_seg(wire(b, M2, pt(x, -5_000), pt(x, 5_000), 140))
                .unwrap();
        }
    });
    let e = go(&w, &Closed::default());
    close(to(&e, a, b), UP * 0.18);
}

/// Breaks when a long wire is one question, or when its pieces do not add up to it.
#[test]
fn a_long_wire_is_pieces_of_the_same_length() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        // 13.6 um of metal: three pieces of at most 5.44 um.
        t.add_seg(wire(a, M1, pt(70, 0), pt(13_530, 0), 140))
            .unwrap();
        for k in 0..20 {
            let x = 170 + 340 * k;
            t.add_seg(wire(b, M2, pt(x, -5_000), pt(x, 5_000), 140))
                .unwrap();
        }
    });
    let m = Closed::default();
    let e = go(&w, &m);
    close(to(&e, a, b), UP * 20.0 * 0.14);
    close(ground(&e, a), 13.6 * (G_DOWN + G_UP));
    let asked = m.asked.lock().unwrap();
    let of_a = asked.iter().filter(|q| q.0.metal == 1);
    let lengths: Vec<f64> = of_a.map(|q| q.1.length_um).collect();
    assert_eq!(lengths.len(), 3, "{lengths:?}");
    for length in lengths {
        assert!((length - 13.6 / 3.0).abs() < 1e-3 + 1e-9, "{length}");
    }
}

/// Wires of one net beside and across each other: the question has them, the result does not.
#[test]
fn wires_of_the_same_net_have_no_coupling() {
    let mut w = World::new();
    let [a, far] = w.route(["a", "far"], |t, [a, far]| {
        for y in [0, 340] {
            t.add_seg(wire(a, M1, pt(70, y), pt(1_130, y), 140))
                .unwrap();
        }
        t.add_seg(wire(a, M2, pt(500, -2_000), pt(500, 2_000), 140))
            .unwrap();
        // Behind the second wire of `a`, so not the nearest of the first.
        t.add_seg(wire(far, M1, pt(70, 680), pt(1_130, 680), 140))
            .unwrap();
    });
    let m = Closed::default();
    let e = go(&w, &m);
    assert_eq!(to(&e, a, a), 0.0);
    // Only the second wire sees `far`, on its right; the vertical one crosses `far`.
    let vertical = {
        let asked = m.asked.lock().unwrap();
        let lines: Vec<&Line> = asked.iter().map(|q| &q.0).collect();
        assert!(
            lines
                .iter()
                .any(|l| l.metal == 1 && l.left.is_none() && l.right.is_some()),
            "{lines:?}"
        );
        to(&e, a, far) - 1.2 * 2.0 * SIDE / 0.2
    };
    // The vertical wire crosses three wires of 0.14 um, and one of them is `far`.
    close(vertical, DOWN * 0.14);
    let n = &e.nets[0];
    assert!(
        n.couplings.by_node().unwrap().iter().all(|c| c.net == far),
        "{:?}",
        n.couplings.by_node().unwrap()
    );
}

/// The masks of the DEF reach the question, a mask above 3 is not asked for.
#[test]
fn masks_are_part_of_the_question() {
    use std::num::NonZeroU8;
    let mut w = World::new();
    let masked = |mut s: craft_db::Seg, m| {
        s.mask = NonZeroU8::new(m);
        s
    };
    let [a, b, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(masked(wire(a, M1, pt(70, 0), pt(1_130, 0), 140), 1))
            .unwrap();
        // The neighbour changes its mask, not its place: a cut.
        t.add_seg(masked(wire(b, M1, pt(70, -340), pt(430, -340), 140), 2))
            .unwrap();
        t.add_seg(masked(wire(b, M1, pt(570, -340), pt(1_130, -340), 140), 3))
            .unwrap();
        for (x, width, m) in [(200, 100, 1), (600, 300, 2)] {
            let s = wire(c, M2, pt(x, -100), pt(x, 1_000), width);
            t.add_seg(masked(s, m)).unwrap();
        }
    });
    let m = Closed::default();
    let e = go(&w, &m);
    close(to(&e, a, b), 1.2 * SIDE / 0.2 + 0.5 * 2.0 + 0.7 * 3.0);
    let asked: Vec<(Line, Asked)> = m
        .asked
        .lock()
        .unwrap()
        .iter()
        .filter(|q| q.0.metal == 1 && q.0.left.is_some())
        .cloned()
        .collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0].0.mask, 1);
    let mut masks: Vec<u8> = asked[0].1.next[1].iter().map(|n| n.mask).collect();
    masks.sort_unstable();
    assert_eq!(masks, [1, 2]);

    let mut w = World::new();
    w.route(["a"], |t, [a]| {
        t.add_seg(masked(wire(a, M1, pt(70, 0), pt(1_130, 0), 140), 4))
            .unwrap();
    });
    let m = Closed::default();
    let e = go(&w, &m);
    assert!(m.asked.lock().unwrap().is_empty());
    assert_eq!(codes(&e), ["EXT0118", "EXT0119", "EXT0137", "EXT0121"]);
    assert!(
        e.diags[0].message.contains("m1: a mask number above 3"),
        "{:?}",
        e.diags[0]
    );
}

/// Coupling to a supply net stays a coupling to that net; the supply net has no network.
#[test]
fn a_supply_wire_is_a_neighbour_with_its_net() {
    let mut w = World::new();
    let [a, vdd] = w.route(["a", "vdd"], |t, [a, vdd]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        let mut s = wire(vdd, M1, pt(-5_000, -540), pt(5_000, -540), 540);
        s.kind = craft_db::RouteKind::Special;
        t.add_seg(s).unwrap();
    });
    let e = go(&w, &Closed::default());
    assert_eq!(e.nets.len(), 1);
    close(to(&e, a, vdd), 1.2 * SIDE / 0.2);
    let p = e.pairs().unwrap();
    assert_eq!((p.len(), p[0].from_b), (1, None));
    close(p[0].ff, 1.2 * SIDE / 0.2);
    // A supply net has no node, so the capacitor form has the coupling on ground.
    let c = e.coupled().unwrap();
    assert_eq!(c[0].1.couple, []);
    close(c[0].1.gnd.iter().sum(), 1.2 * (G_DOWN + G_UP + SIDE / 0.2));
}

/// A piece without an answer is reported with net, layer, reason and length, and counted.
#[test]
fn a_piece_without_an_answer_is_reported_and_counted() {
    let mut w = World::new();
    let [_, b, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(5_860, 0), 140)).unwrap();
        t.add_seg(wire(b, M1, pt(0, 9_000), pt(1_720, 9_000), 280))
            .unwrap();
        t.add_seg(wire(c, M1, pt(0, 20_000), pt(1_720, 20_000), 280))
            .unwrap();
    });
    let m = Closed {
        refuse_um: Some(0.28),
        ..Closed::default()
    };
    let e = go(&w, &m);
    assert_eq!(codes(&e), ["EXT0118", "EXT0119", "EXT0137", "EXT0121"]);
    let text = &e.diags[0].message;
    for part in [
        "net b and 1 more",
        "layer m1: the width is not in the model",
        "4 um of wire get no capacitance",
        "a width of 0.28 um, no neighbour on the left",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(
        e.diags[3].message.contains("of 10 um of wire"),
        "{:?}",
        e.diags[3]
    );
    assert!(
        e.diags[3].message.contains("4 um (40.00 %)"),
        "{:?}",
        e.diags[3]
    );
    assert_eq!(e.coverage.len(), 1);
    let c = e.coverage[0];
    assert_eq!(c.layer, M1);
    assert_eq!((c.length_um, c.no_cap_um, c.no_res_um), (10.0, 4.0, 4.0));
    assert_eq!(ground(&e, b), 0.0);
    // The resistance of the library (0.125 kOhm/um at 0.14 um) stands in, half at 0.28 um.
    close(e.nets[1].rc.res[0].2, 2.0 * 0.125 / 2.0);
}

/// The wire of a layer that the map leaves out has no capacitance and is counted. Breaks when its loss is not
/// said, or a share of it is no number.
#[test]
fn wire_on_a_layer_that_the_map_leaves_out_is_counted() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M2, pt(9_000, 70), pt(9_000, 1_130), 140))
            .unwrap();
    });
    let m = Closed::default();
    let without = |l: LayerId| metal_of(l).filter(|_| l != M1);
    let e = extract_model(
        &w.db.snapshot(),
        &sc_extract::ModelOf::new(&m, 25.0),
        &without,
        &|_| None,
        sc_extract::Keep::Nodes,
        &Job::new(None),
    )
    .unwrap();
    assert_eq!(codes(&e), ["EXT0118", "EXT0119", "EXT0137", "EXT0121"]);
    for part in ["net a", "layer m1", "no metal number", "1.2 um of wire get"] {
        assert!(e.diags[0].message.contains(part), "{:?}", e.diags[0]);
    }
    let share = &e.diags[3].message;
    for part in ["of 1.2 um of wire", "capacitance for 1.2 um (100.00 %)"] {
        assert!(share.contains(part), "{share}");
    }
    assert_eq!(e.too_small, 1);
    let told = &e.diags[2].message;
    for part in [
        "of 1 of 2 extracted nets is too small",
        "the first is a: ",
        "counts as 0",
    ] {
        assert!(told.contains(part), "{told}");
    }
    let c = e.coverage.iter().find(|c| c.layer == M1).unwrap();
    assert_eq!((c.length_um, c.no_cap_um), (1.2, 1.2));
    assert_eq!(ground(&e, a), 0.0);
    assert!(ground(&e, b) > 0.0);
    // Nobody asked about a metal without a number.
    assert!(m.asked.lock().unwrap().iter().all(|q| q.0.metal != 0));
}

/// What the model lacks comes from the library of the corner. Breaks when it is that of the design.
#[test]
fn the_library_of_the_corner_stands_in() {
    let mut w = World::new();
    w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(1_720, 0), 280)).unwrap();
    });
    let snap = w.db.snapshot();
    let mut of_corner = (**snap.design.libs.as_ref().unwrap()).clone();
    let mut lib = (*of_corner.libs[0].library).clone();
    for l in &mut lib.layers {
        l.r_kohm_per_um = l.r_kohm_per_um.map(|r| 3.0 * r);
    }
    of_corner.libs[0].library = std::sync::Arc::new(lib);
    let m = Closed {
        refuse_um: Some(0.28),
        ..Closed::default()
    };
    let res = |libs| {
        let of = sc_extract::ModelOf {
            libs,
            ..sc_extract::ModelOf::new(&m, 25.0)
        };
        let keep = sc_extract::Keep::Nodes;
        let e = extract_model(&snap, &of, &metal_of, &|_| None, keep, &Job::new(None)).unwrap();
        assert!(codes(&e).contains(&"EXT0119"), "{:?}", codes(&e));
        e.nets[0].rc.res[0].2
    };
    assert!(res(None) > 0.0);
    close(res(Some(&of_corner)), 3.0 * res(None));
}

/// A value that is not a capacitance is no answer, and a reach that is no length stops the run.
#[test]
fn values_that_are_not_usable_are_refused() {
    let mut w = World::new();
    let [a] = w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
    });
    for bad in [f64::NAN, -1.0, f64::INFINITY] {
        let m = Closed {
            bad: Some(bad),
            ..Closed::default()
        };
        let e = go(&w, &m);
        assert_eq!(codes(&e), ["EXT0118", "EXT0137", "EXT0121"], "{bad}");
        assert!(
            e.diags[0]
                .message
                .contains("not a finite number of at least 0")
        );
        assert_eq!(e.nets[0].rc.gnd, [0.0, 0.0]);
    }
    // A value for a neighbour that is not there goes to ground.
    let m = Closed {
        bad: Some(0.5),
        ..Closed::default()
    };
    let e = go(&w, &m);
    close(ground(&e, a), 1.2 * (0.5 + G_DOWN + G_UP));

    let m = Closed {
        reach_um: Some(f64::NAN),
        ..Closed::default()
    };
    let snap = w.db.snapshot();
    let e = extract_model(
        &snap,
        &sc_extract::ModelOf::new(&m, 25.0),
        &metal_of,
        &|_| None,
        sc_extract::Keep::Nodes,
        &Job::new(None),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "EXT0003");
    assert!(e.message.contains("metal 1 (layer m1)"), "{}", e.message);
}

/// The resistance of a via is that of the model; the library stands in, with a warning.
#[test]
fn a_via_has_the_resistance_of_the_model() {
    let mut w = World::new();
    w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(1_000, 0), 140)).unwrap();
        t.add_via(via_at(a, pt(1_000, 0))).unwrap();
    });
    let e = go(&w, &Closed::default());
    let r = &e.nets[0].rc.res;
    assert_eq!(r.len(), 2);
    close(r[1].2, 0.75);
    // m1 as metal 2: the model has no cut from it.
    let shifted = |l: LayerId| metal_of(l).map(|m| m + 1);
    let snap = w.db.snapshot();
    let e = extract_model(
        &snap,
        &sc_extract::ModelOf::new(&Closed::default(), 25.0),
        &shifted,
        &|_| None,
        sc_extract::Keep::Nodes,
        &Job::new(None),
    )
    .unwrap();
    close(e.nets[0].rc.res[1].2, 0.015);
    assert_eq!(codes(&e), ["EXT0120"]);
    assert!(
        e.diags[0].message.contains("via via1_lib: no such cut"),
        "{:?}",
        e.diags[0]
    );
}

/// The model is asked for one cut with the pads around it, and a via with two cuts has half.
#[test]
fn the_cuts_of_a_via_are_parallel() {
    let mut w = World::new();
    w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(1_000, 0), 140)).unwrap();
        let cut = |x| {
            let r = craft_core::geom::Rect::new(pt(x, -100), pt(x + 100, 100));
            craft_db::library::Shape::unmasked(V1, r)
        };
        let pad = |layer, half: i32| {
            let r = craft_core::geom::Rect::new(pt(-half, -half), pt(half, half));
            craft_db::library::Shape::unmasked(layer, r)
        };
        let def = t
            .add_via_def(
                "two",
                M1,
                V1,
                M2,
                vec![cut(-200), cut(100), pad(M1, 300), pad(M2, 400)],
                None,
            )
            .unwrap();
        let mut v = via_at(a, pt(1_000, 0));
        v.via = craft_db::ViaRef::Design(def);
        t.add_via(v).unwrap();
    });
    let e = go(&w, &Closed::default());
    // 0.001 / (0.1 * 0.1) + 0.2 for one cut of 0.1 um by 0.2 um. Its centre is 0.15 um left of the
    // via, so the pad of m1 ends 0.45 um right of it and that of m2 0.4 um below it. Two cuts.
    close(e.nets[0].rc.res[1].2, 0.5 * (0.3 + 4.5 + 40.0));
}

/// The capacitor form has the value of the pair in both networks, and keeps the sum per node.
#[test]
fn coupled_networks_have_the_same_capacitors_on_both_sides() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        t.add_seg(wire(a, M1, pt(2_000, 0), pt(2_000, 3_000), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(0, -340), pt(10_000, -340), 140))
            .unwrap();
    });
    let e = go(&w, &Closed::default());
    let nets = e.coupled().unwrap();
    let (ra, rb) = (&nets[0].1, &nets[1].1);
    let pair = e.pairs().unwrap()[0];
    close(ra.couple.iter().map(|c| c.3).sum(), pair.ff);
    let mut back: Vec<_> = rb.couple.iter().map(|c| (c.2, c.0, c.3)).collect();
    back.sort_by_key(|c| (c.0, c.1));
    let there: Vec<_> = ra.couple.iter().map(|c| (c.0, c.2, c.3)).collect();
    assert_eq!(there, back);
    assert!(ra.couple.iter().all(|c| c.1 == b) && rb.couple.iter().all(|c| c.1 == a));
    // `a` has 2.07 um before its node at 2 um and 8.07 um after it, `b` one piece.
    let at = |rc: &craft_db::RcNet, x, y| u32::try_from(node_at(rc, M1, pt(x, y))).unwrap();
    let per_um = pair.ff / 10.14;
    let (a0, a1, a2) = (at(ra, 0, 0), at(ra, 2_000, 0), at(ra, 10_000, 0));
    let (b0, b2) = (at(rb, 0, -340), at(rb, 10_000, -340));
    let want = [
        (a0, b0, 1.035 * per_um),
        (a1, b0, 4.035 * per_um),
        (a1, b2, 1.035 * per_um),
        (a2, b2, 4.035 * per_um),
    ];
    assert_eq!(there.len(), want.len(), "{there:?}");
    for (got, want) in there.iter().zip(want) {
        assert_eq!((got.0, got.1), (want.0, want.1), "{there:?}");
        close(got.2, want.2);
    }
}

/// The same result at any thread count, on a grid of wires and a net that is several tasks.
#[test]
fn the_model_extraction_is_deterministic() {
    let mut w = World::new();
    let names: Vec<String> = (0..60).map(|i| format!("n{i}")).collect();
    let names: [&str; 60] = std::array::from_fn(|i| names[i].as_str());
    w.route(names, |t, nets| {
        for (i, net) in (0..).zip(nets) {
            let at = 340 * (i / 2);
            let (layer, p, q) = if i % 2 == 0 {
                (M1, pt(100 * i, at), pt(9_000 + 70 * i, at))
            } else {
                (M2, pt(at, 90 * i), pt(at, 8_000 + 50 * i))
            };
            t.add_seg(wire(net, layer, p, q, 140)).unwrap();
            padded(t, net, q, (90, 80), (60, 110));
        }
        // One net with more strips than one task has.
        for k in 1..200 {
            let (x, y) = (150 * (k % 7), -340 * k);
            t.add_seg(wire(nets[0], M1, pt(x, y), pt(9_000 + x, y), 140))
                .unwrap();
        }
        for (k, net) in (0..).zip(&nets[1..20]) {
            let x = 200 + 430 * k;
            t.add_seg(wire(*net, M2, pt(x, -70_000), pt(x, -500), 140))
                .unwrap();
        }
    });
    let snap = w.db.snapshot();
    determinism_check(|| {
        let e = extract_model(
            &snap,
            &sc_extract::ModelOf::new(&Closed::default(), 25.0),
            &metal_of,
            &|_| None,
            sc_extract::Keep::Nodes,
            &Job::new(None),
        )
        .unwrap();
        assert!(
            e.nets
                .iter()
                .map(|n| n.couplings.by_node().unwrap().len())
                .sum::<usize>()
                > 500
        );
        // The text of a float is exact.
        format!("{:?} {:?} {:?}", e.nets, e.coverage, e.coupled().unwrap())
    });
}

/// Breaks when a length keeps the unit of 1 nm: the same drawing in units of half a nm has the
/// same values, and the tables refuse it.
#[test]
fn another_database_unit_gives_the_same_values() {
    let made = |k: i32| {
        let dbu = 1000 * u32::try_from(k).unwrap();
        let mut w = World::with(pt(340 * k, 340 * k), dbu);
        w.route(["a", "b", "c"], |t, [a, b, c]| {
            let p = |x: i32, y: i32| pt(x * k, y * k);
            t.add_seg(wire(a, M1, p(0, 0), p(9_000, 0), 140 * k))
                .unwrap();
            t.add_seg(wire(b, M1, p(0, -340), p(4_000, -340), 140 * k))
                .unwrap();
            for x in [200, 900, 1_700, 7_000] {
                t.add_seg(wire(c, M2, p(x, -900), p(x, 900), 140 * k))
                    .unwrap();
            }
        });
        w
    };
    let (one, two) = (made(1), made(2));
    let (a, b) = (go(&one, &Closed::default()), go(&two, &Closed::default()));
    assert_eq!(a.coverage, b.coverage);
    for (x, y) in a.nets.iter().zip(&b.nets) {
        assert_eq!(
            x.couplings.by_node().unwrap().len(),
            y.couplings.by_node().unwrap().len()
        );
        for (c, d) in x
            .couplings
            .by_node()
            .unwrap()
            .iter()
            .zip(y.couplings.by_node().unwrap())
        {
            assert_eq!((c.node, c.net), (d.node, d.net));
            close(c.ff, d.ff);
        }
        x.rc.gnd
            .iter()
            .zip(&y.rc.gnd)
            .for_each(|(c, d)| close(*c, *d));
        x.rc.res
            .iter()
            .zip(&y.rc.res)
            .for_each(|(c, d)| close(c.2, d.2));
    }
    let snap = two.db.snapshot();
    let e = sc_extract::extract(&snap, &rules(), &metal_of, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "EXT0002");
}

/// Half the size of a rectangle around the via point, along x and y.
pub(crate) type Half = (i32, i32);

/// A via at `at` with a pad on m1 and one on m2, none for a size of 0.
pub(crate) fn padded(
    t: &mut craft_db::Txn<'_>,
    net: NetId,
    at: craft_core::geom::Point,
    m1: Half,
    m2: Half,
) {
    let shape = |layer, (x, y): Half| {
        let r = craft_core::geom::Rect::new(pt(-x, -y), pt(x, y));
        craft_db::library::Shape::unmasked(layer, r)
    };
    let shapes = [(M1, m1), (M2, m2)]
        .into_iter()
        .filter(|s| s.1.0 > 0)
        .map(|(l, half)| shape(l, half))
        .chain([shape(V1, (10, 10))])
        .collect();
    let name = format!("v{}_{}", at.x, at.y);
    let def = t.add_via_def(&name, M1, V1, M2, shapes, None).unwrap();
    let mut v = via_at(net, at);
    v.via = craft_db::ViaRef::Design(def);
    t.add_via(v).unwrap();
}

/// The length of metal of the extracted nets on m1 in um.
fn metal(e: &Extraction) -> f64 {
    let c = e.coverage.iter().find(|c| c.layer == M1);
    c.map_or(0.0, |c| c.length_um)
}

/// The width of each question about m1, in order.
fn widths(m: &Closed) -> Vec<f64> {
    let asked = m.asked.lock().unwrap();
    let of_m1 = asked.iter().filter(|q| q.0.metal == 1);
    let mut w: Vec<f64> = of_m1.map(|q| q.0.width_um).collect();
    w.sort_by(f64::total_cmp);
    w
}

/// Breaks when a pad that reaches past the end of its wire is left out, or counts where it lies
/// on the wire as well.
#[test]
fn a_pad_past_the_end_makes_the_wire_longer() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        // Metal from 0 to 1.2 um, and a pad as wide as the wire from 1.0 to 1.3 um.
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        padded(t, a, pt(1_150, 0), (150, 70), (0, 0));
        // 0.2 um beside all of it.
        t.add_seg(wire(b, M1, pt(-930, 340), pt(1_930, 340), 140))
            .unwrap();
    });
    let m = Closed::default();
    let e = go(&w, &m);
    close(metal(&e), 1.3 + 3.0);
    close(to(&e, a, b), 1.3 * 2.0 * SIDE / 0.2);
    // The other net sees the pad too.
    close(to(&e, b, a), 1.3 * SIDE / 0.2);
    close(ground(&e, a), 1.3 * (G_DOWN + G_UP));
}

/// Breaks when the wide part of a pad is lost, or the wire keeps its own width there.
#[test]
fn a_wide_pad_is_a_wide_stretch() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        // Metal from 0 to 1.2 um, 0.14 um wide, and a pad of 0.3 um from 0.4 to 0.6 um.
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        padded(t, a, pt(500, 0), (100, 150), (0, 0));
        // 0.4 um from the wire, so 0.32 um from the pad.
        t.add_seg(wire(b, M1, pt(70, 540), pt(1_130, 540), 140))
            .unwrap();
    });
    let m = Closed::default();
    let e = go(&w, &m);
    close(metal(&e), 1.2 + 1.2);
    let want = SIDE / 0.4 + 0.2 * SIDE / 0.32;
    close(to(&e, a, b), 2.0 * want);
    close(to(&e, b, a), want);
    let wide: Vec<f64> = widths(&m).into_iter().filter(|w| *w > 0.2).collect();
    assert_eq!(wide, [0.3], "one question about the pad");
}

/// Breaks when a pad inside its wire changes anything, for its net or for others.
#[test]
fn a_pad_inside_its_wire_changes_nothing() {
    let made = |half: Half| {
        let mut w = World::new();
        w.route(["a", "b"], |t, [a, b]| {
            t.add_seg(wire(a, M1, pt(0, 0), pt(9_000, 0), 140)).unwrap();
            for x in [0, 3_000, 9_000] {
                padded(t, a, pt(x, 0), half, (0, 0));
            }
            t.add_seg(wire(b, M1, pt(0, 340), pt(9_000, 340), 140))
                .unwrap();
        });
        let m = Closed::default();
        let e = go(&w, &m);
        // The resistance of the via follows its pads in the model of this file.
        let of = |n: &sc_extract::CoupledNet| {
            format!("{:?} {:?}", n.rc.gnd, n.couplings.by_node().unwrap())
        };
        let nets: Vec<String> = e.nets.iter().map(of).collect();
        (nets, e.coverage, widths(&m).len())
    };
    // None, as large as the end of the wire, and smaller.
    let none = made((0, 0));
    assert_eq!(made((70, 70)), none);
    assert_eq!(made((50, 60)), none);
    assert_ne!(made((71, 70)), none);
}

/// Breaks when the metal where segments of a net lie on each other counts twice.
#[test]
fn segments_that_lie_on_each_other_count_once() {
    // The length of the metal, and the part of it that runs beside the wire below.
    let check = |segs: &[[i32; 4]], length: f64, beside: f64| {
        let mut w = World::new();
        let [a, b] = w.route(["a", "b"], |t, [a, b]| {
            for &[x0, y0, x1, y1] in segs {
                t.add_seg(wire(a, M1, pt(x0, y0), pt(x1, y1), 140)).unwrap();
            }
            t.add_seg(wire(b, M1, pt(-930, -340), pt(3_930, -340), 140))
                .unwrap();
        });
        let e = go(&w, &Closed::default());
        close(metal(&e), length + 5.0);
        close(ground(&e, a), length * (G_DOWN + G_UP));
        close(to(&e, a, b), beside * SIDE / 0.2);
    };
    // One after the other: both ends reach 0.07 um past the point where they meet.
    check(&[[0, 0, 1_000, 0], [1_000, 0, 2_800, 0]], 2.94, 2.94);
    // One on a part of the other, 5 nm off its line.
    check(&[[0, 0, 2_800, 0], [1_000, 5, 2_000, 5]], 2.94, 2.94);
    // A corner: the longer arm has it.
    check(
        &[[0, 0, 2_000, 0], [2_000, 0, 2_000, 1_000]],
        2.14 + 1.0,
        2.14,
    );
    check(
        &[[0, 0, 1_000, 0], [1_000, 0, 1_000, 2_000]],
        1.0 + 2.14,
        1.0,
    );
    // A crossing: the shorter one is two parts, 0.1 and 1.0 um long.
    check(
        &[[0, 0, 2_800, 0], [1_500, -100, 1_500, 1_000]],
        2.94 + 1.1,
        2.94,
    );
}

/// Breaks when the pad of another net, beside a wire or across it, is not metal, or gives its net
/// more than the area that it adds.
#[test]
fn pads_of_other_nets_are_around_a_wire() {
    let mut w = World::new();
    let [a, b, c, d] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        // A via alone: 0.3 um of pad on m1, 0.2 um above `a`.
        // Another one far away has the first node of `b`.
        padded(t, b, pt(-9_000, 370), (150, 100), (0, 0));
        padded(t, b, pt(600, 370), (150, 100), (0, 0));
        // On m2 a wire of 0.14 um with a pad of 0.2 um over `a`, and one without a pad.
        t.add_seg(wire(c, M2, pt(300, -2_000), pt(300, 2_000), 140))
            .unwrap();
        padded(t, c, pt(300, 0), (0, 0), (100, 100));
        t.add_seg(wire(d, M2, pt(900, -2_000), pt(900, 2_000), 140))
            .unwrap();
    });
    let e = go(&w, &Closed::default());
    close(to(&e, a, b), 0.3 * 2.0 * SIDE / 0.2);
    close(to(&e, a, c), UP * 0.2);
    close(to(&e, a, d), UP * 0.14);
    // The pad alone is a wire along its long side, with all of it on the node of the via.
    close(to(&e, b, a), 0.3 * SIDE / 0.2);
    let n = e.nets.iter().find(|n| n.net == b).unwrap();
    let node = u32::try_from(node_at(&n.rc, M1, pt(600, 370))).unwrap();
    assert!(
        n.couplings
            .by_node()
            .unwrap()
            .iter()
            .all(|c| c.node == node),
        "{:?}",
        n.couplings.by_node().unwrap()
    );
}

/// Breaks when a pad without a mask does not have that of its wire, for its net and for others, or
/// when the mask of the via is lost.
#[test]
fn a_pad_has_the_mask_of_its_wire_or_its_via() {
    use std::num::NonZeroU8;
    // The masks of `b` in the questions of `b` and of its neighbour `a`.
    let made = |mask: u32| {
        let mut w = World::new();
        w.route(["a", "b"], |t, [a, b]| {
            for (net, y, end, m) in [(a, 0, 1_930, 1), (b, 340, 1_130, 2)] {
                let mut s = wire(net, M1, pt(70, y), pt(end, y), 140);
                s.mask = NonZeroU8::new(m);
                t.add_seg(s).unwrap();
            }
            let r = craft_core::geom::Rect::new(pt(-100, -70), pt(100, 70));
            let shapes = vec![craft_db::library::Shape::unmasked(M1, r)];
            let def = t.add_via_def("v", M1, V1, M2, shapes, None).unwrap();
            let mut v = via_at(b, pt(1_200, 340));
            v.via = craft_db::ViaRef::Design(def);
            v.mask = craft_core::mask::ViaMask::from_bits(mask).unwrap();
            t.add_via(v).unwrap();
        });
        let m = Closed::default();
        go(&w, &m);
        let asked = m.asked.lock().unwrap();
        let own = asked
            .iter()
            .filter(|q| q.0.left.is_some())
            .map(|q| q.0.mask);
        let seen = asked.iter().filter_map(|q| q.0.right.map(|n| n.mask));
        let (mut own, mut seen): (Vec<u8>, Vec<u8>) = (own.collect(), seen.collect());
        for list in [&mut own, &mut seen] {
            list.sort_unstable();
        }
        (own, seen)
    };
    // With the mask of its wire the pad makes one strip and one neighbour with it.
    assert_eq!(made(0x000), (vec![2], vec![2]));
    assert_eq!(made(0x003), (vec![2, 3], vec![2, 3]));
}

/// Breaks when metal of the net that touches the side of its wire becomes a neighbour of it.
#[test]
fn metal_that_touches_its_net_is_no_neighbour() {
    let mut w = World::new();
    w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, -2_000), pt(0, 2_000), 140))
            .unwrap();
        // From 0.2 to 1.07 um, with a pad from 0.07 um on, which is the side of the first wire.
        t.add_seg(wire(a, M1, pt(270, 0), pt(1_000, 0), 140))
            .unwrap();
        padded(t, a, pt(270, 0), (200, 100), (0, 0));
    });
    let m = Closed::default();
    let e = go(&w, &m);
    close(metal(&e), 4.14 + 1.0);
    let asked = m.asked.lock().unwrap();
    assert!(
        asked
            .iter()
            .all(|q| q.0.left.is_none() && q.0.right.is_none()),
        "{asked:?}"
    );
}

/// The capacitance of an end in fF and its reach in um.
pub(crate) const END: f64 = 0.01;
const PAST: f64 = 0.1;

fn with_ends() -> Closed {
    Closed {
        end: Some(Ok((END, PAST))),
        ..Closed::default()
    }
}

/// Breaks when the capacitance of an end goes to another node than its own.
#[test]
fn an_end_belongs_to_its_node() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        // 3 um of metal with a node at 2 um, and a wire beside all of it.
        t.add_seg(wire(a, M1, pt(70, 0), pt(2_930, 0), 140))
            .unwrap();
        padded(t, a, pt(2_000, 0), (0, 0), (0, 0));
        t.add_seg(wire(b, M1, pt(-5_000, 340), pt(8_000, 340), 140))
            .unwrap();
    });
    let e = go(&w, &with_ends());
    let (side, down) = (2.0 * SIDE / 0.2, G_DOWN + G_UP);
    close(to(&e, a, b), 3.0 * side);
    let n = &e.nets[0];
    let at = |x| n.rc.gnd[node_at(&n.rc, M1, pt(x, 0))];
    close(at(70), 2.0 * down / 2.0 + END);
    close(at(2_000), 3.0 * down / 2.0);
    close(at(2_930), down / 2.0 + END);
}

/// Breaks when what an end has to a rectangle goes to another net, when a value below 0 is not taken from what the
/// wire has to that net, when the total does not stay, or when the metal is not longer.
#[test]
fn an_end_has_a_charge_to_each_rectangle() {
    let mut w = World::new();
    let [a, b, c] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        // 5 um of metal. `b` is over its end, `c` past it.
        t.add_seg(wire(a, M1, pt(70, 0), pt(4_930, 0), 140))
            .unwrap();
        for (net, x) in [(b, 4_800), (c, 5_300)] {
            t.add_seg(wire(net, M2, pt(x, -2_000), pt(x, 2_000), 140))
                .unwrap();
        }
    });
    let run = |takes: f64, longer_um: f64| {
        let m = Closed {
            takes,
            longer_um,
            ..with_ends()
        };
        go(&w, &m)
    };
    let (run_b, body) = (UP * 0.14, 5.0 * (G_DOWN + G_UP) + 2.0 * END);
    let e = run(0.001, 0.0);
    close(to(&e, a, b), run_b + 0.001);
    close(to(&e, a, c), 0.001);
    close(ground(&e, a), body);
    // `c` has nothing that could be taken from it.
    let e = run(-0.002, 0.0);
    close(to(&e, a, b), run_b - 0.002);
    close(to(&e, a, c), 0.0);
    close(ground(&e, a), body - 0.002);
    let note = e.diags.iter().find(|d| d.code().as_str() == "EXT0123");
    let text = &note.unwrap().message;
    for part in [
        "from 1 couplings",
        "0.002000 fF in all, 0.002000 fF at most, of net a",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // 0.1 um longer at both ends, with what is at the piece there: one piece.
    let e = run(0.0, 0.1);
    close(to(&e, a, b), run_b * 5.2 / 5.0);
    close(ground(&e, a), 5.2 * (G_DOWN + G_UP) + 2.0 * END);
}

/// Breaks when a neighbour ends where it is drawn and not where its metal does, or when an end with metal in front of
/// it moves as one without.
#[test]
fn a_neighbour_is_as_long_as_its_metal() {
    let mut w = World::new();
    let [a, b, c] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(-5_000, 0), pt(9_000, 0), 140))
            .unwrap();
        // 0.2 um beside `a`, 0.5 um from each other.
        for (net, from, to) in [(b, 1_070, 1_930), (c, 2_570, 3_430)] {
            t.add_seg(wire(net, M1, pt(from, -340), pt(to, -340), 140))
                .unwrap();
        }
    });
    let m = Closed {
        longer_um: 0.05,
        ..with_ends()
    };
    let e = go(&w, &m);
    let side = SIDE / 0.2;
    close(to(&e, a, b), (1.0 + 0.05 + 2.0 * PAST) * side);
    close(to(&e, a, c), (1.0 + 0.05 + 2.0 * PAST) * side);
}

/// Breaks when the metal in front of an end is not found, is not the nearest, or is metal beside the wire.
#[test]
fn an_end_knows_the_metal_in_front_of_it() {
    let mut w = World::new();
    w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_930, 0), 140))
            .unwrap();
        // In line 0.3 um away, a wider one 0.5 um away on the other side, and one that does not face it.
        t.add_seg(wire(b, M1, pt(2_370, 30), pt(3_000, 30), 140))
            .unwrap();
        t.add_seg(wire(c, M1, pt(-5_000, 0), pt(-600, 0), 200))
            .unwrap();
        t.add_seg(wire(d, M1, pt(2_170, 240), pt(3_000, 240), 140))
            .unwrap();
    });
    let m = with_ends();
    go(&w, &m);
    let tips = m.tips.lock().unwrap();
    let of_a: Vec<&Seen> = tips
        .iter()
        .filter(|t| (t.run_um - 2.0).abs() < 1e-9)
        .collect();
    assert_eq!(of_a.len(), 2, "{tips:?}");
    for t in of_a {
        let (gap, width) = if t.at_end { (0.3, 0.14) } else { (0.5, 0.2) };
        let ahead = t.ahead.unwrap();
        close(ahead.gap_um, gap);
        close(ahead.width_um, width);
    }
}

/// Breaks when a cut, a corner, a branch or the end of a wire in a pad counts as an end of the
/// metal, or a real end does not.
#[test]
fn only_the_ends_of_the_joined_metal_count() {
    // The segments with their widths, the pads, the length of the metal and the ends.
    type Seg = ([i32; 4], i32);
    let check = |segs: &[Seg], pads: &[([i32; 2], Half)], length: f64, ends: f64| {
        let mut w = World::new();
        let [a] = w.route(["a"], |t, [a]| {
            for &([x0, y0, x1, y1], width) in segs {
                t.add_seg(wire(a, M1, pt(x0, y0), pt(x1, y1), width))
                    .unwrap();
            }
            for &([x, y], half) in pads {
                padded(t, a, pt(x, y), half, (0, 0));
            }
        });
        let e = go(&w, &with_ends());
        close(metal(&e), length);
        close(ground(&e, a), length * (G_DOWN + G_UP) + ends * END);
    };
    let x = |a: i32, b: i32| ([a, 0, b, 0], 140);
    let y = |at: i32, a: i32, b: i32| ([at, a, at, b], 140);
    // One wire, two that go on, and one with a wide pad inside and a wide one at its end.
    check(&[x(0, 1_000)], &[], 1.14, 2.0);
    check(&[x(0, 1_000), x(1_000, 2_800)], &[], 2.94, 2.0);
    check(
        &[x(0, 3_000)],
        &[([1_500, 0], (100, 150)), ([3_000, 0], (150, 100))],
        3.22,
        2.0,
    );
    // A pad alone.
    check(&[], &[([0, 0], (150, 100))], 0.3, 2.0);
    // A corner of equal arms, and of a narrow and a wide one.
    check(&[x(0, 2_000), y(2_000, 0, 1_100)], &[], 3.24, 2.0);
    check(
        &[x(0, 2_000), ([2_000, 0, 2_000, 1_000], 200)],
        &[],
        2.14 + 1.06,
        2.0,
    );
    // A wire that reaches 0.06 um past the side of its branch is a corner, one of 0.1 um is not.
    check(&[x(0, 2_060), y(2_000, 0, 1_000)], &[], 2.2 + 1.0, 2.0);
    check(&[x(0, 2_100), y(2_000, 0, 1_000)], &[], 2.24 + 1.0, 3.0);
    // A branch and a crossing.
    check(&[x(0, 2_800), y(1_500, 0, 1_000)], &[], 2.94 + 1.0, 3.0);
    check(
        &[x(0, 2_800), y(1_500, -900, 1_000)],
        &[],
        2.94 + 0.9 + 1.0,
        4.0,
    );
}

/// Breaks when a patch of metal as a pad takes its end from the wire that it is on.
#[test]
fn a_pad_drawn_as_a_patch_has_the_end_of_its_wire() {
    let mut w = World::new();
    let [a] = w.route(["a"], |t, [a]| {
        // A short leg down from the start of a wire, with a pad wider than itself at its end.
        t.add_seg(wire(a, M1, pt(0, 0), pt(2_000, 0), 140)).unwrap();
        t.add_seg(wire(a, M1, pt(0, -340), pt(0, 0), 140)).unwrap();
        t.add_seg(Seg {
            form: craft_db::SegForm::Rect,
            ..wire(a, M1, pt(-145, -455), pt(145, -225), 0)
        })
        .unwrap();
    });
    let e = go(&w, &with_ends());
    let length = 2.14 + 0.23 + 0.155;
    close(metal(&e), length);
    close(ground(&e, a), length * (G_DOWN + G_UP) + 2.0 * END);
}

/// Breaks when the shape of an I/O pin is no metal of its net: for the net itself, its end, or for the
/// wires beside it.
#[test]
fn the_shape_of_an_io_pin_is_metal_of_its_net() {
    let mut w = World::new();
    let top = w.top;
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(2_000, 0), 140)).unwrap();
        // Beside the pin only.
        t.add_seg(wire(b, M1, pt(2_270, -340), pt(2_530, -340), 140))
            .unwrap();
        let port = t
            .add_port(top, "p", None, craft_db::PortDir::Output)
            .unwrap();
        t.connect_port(port, Some(a)).unwrap();
        let io = t.add_io_pin(port).unwrap();
        // 0.53 um of it are past the end of the wire.
        let shape = Rect {
            lo: pt(-400, -70),
            hi: pt(400, 70),
        };
        t.set_io_pin_shape(io, Some(M1), shape).unwrap();
        t.place_io_pin(io, pt(2_200, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
    });
    let e = go(&w, &Closed::default());
    close(to(&e, a, b), 0.4 * SIDE / 0.2);
    close(ground(&e, a), 2.67 * (G_DOWN + G_UP));
    let e = go(&w, &with_ends());
    let beside = (0.4 + PAST) * SIDE / 0.2;
    close(
        to(&e, a, b) + ground(&e, a),
        2.67 * (G_DOWN + G_UP) + beside + 2.0 * END,
    );
}

/// Breaks when the mean of the wires three metals away has shapes outside its window, or parts of
/// shapes, or when their coupling does not go to their nets by area.
#[test]
fn wires_three_metals_away_couple_by_their_mean() {
    let mut w = World::with_m4();
    let [a, b, c, d] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        // 1.2 um of metal: the window is 2 um wide and 3.2 um long.
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        for (net, x, width) in [(b, 500, 200), (c, 2_100, 400), (d, 3_000, 200)] {
            let (from, to) = (pt(x, -20_000), pt(x, 20_000));
            t.add_seg(wire(net, M4, from, to, width)).unwrap();
        }
    });
    let m = Closed {
        third_um: Some(1.0),
        ..Closed::default()
    };
    let run = |m: &Closed| {
        extract_model(
            &w.db.snapshot(),
            &sc_extract::ModelOf::new(m, 25.0),
            &metal_of_4,
            &|_| None,
            sc_extract::Keep::Nodes,
            &Job::new(None),
        )
        .unwrap()
    };
    let e = run(&m);
    // 0.2 um of `b` and 0.3 um of `c` are in it, over its whole width.
    let (width, space) = (0.25, (3.2 - 0.5) / 2.0);
    let all = 1.2 * THIRD * width / space;
    close(to(&e, a, b), all * 0.4);
    close(to(&e, a, c), all * 0.6);
    close(to(&e, a, d), 0.0);
    close(ground(&e, a), 1.2 * (G_DOWN + G_UP));
    // A model that does not ask has no such coupling.
    assert_eq!(to(&run(&Closed::default()), a, b), 0.0);
}

/// Breaks when a neighbour is not longer by the reach at its ends, is longer where its metal goes
/// on or across its direction, or when crossing wires or the resistance get the reach.
#[test]
fn a_neighbour_acts_past_the_end_of_its_metal() {
    let mut w = World::new();
    let [a, b, c, d, f] = w.route(["a", "b", "c", "d", "f"], |t, [a, b, c, d, f]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(8_930, 0), 140))
            .unwrap();
        // Beside from 1 to 2 um on the left, with a pad that reaches to 2.05 um.
        t.add_seg(wire(b, M1, pt(1_070, -340), pt(1_930, -340), 140))
            .unwrap();
        padded(t, b, pt(1_950, -340), (100, 70), (0, 0));
        // From 4 um on, where a corner with a shorter arm leads away.
        t.add_seg(wire(c, M1, pt(4_070, -340), pt(5_000, -340), 140))
            .unwrap();
        t.add_seg(wire(c, M1, pt(4_070, -340), pt(4_070, -1_000), 140))
            .unwrap();
        // The end of a wire that runs towards `a`: 0.14 um of it.
        t.add_seg(wire(d, M1, pt(7_000, -340), pt(7_000, -3_000), 140))
            .unwrap();
        // On m2, and 0.05 um short of `a`.
        t.add_seg(wire(f, M2, pt(3_000, 190), pt(3_000, 3_000), 140))
            .unwrap();
    });
    let e = go(&w, &with_ends());
    let side = SIDE / 0.2;
    let per = |length: f64| length * side;
    close(to(&e, a, b), per(1.05 + 2.0 * PAST));
    close(to(&e, a, c), per(1.07 + PAST));
    close(to(&e, a, d), per(0.14));
    close(to(&e, a, f), 0.0);
    // Twice the resistance beside a wire on the left, as drawn.
    let r = RHO / 0.14 * 1.25;
    close(e.nets[0].rc.res[0].2, (9.0 + 1.05 + 1.07 + 0.14) * r);
}

/// Breaks when two ends in line act on the same place, or a strip farther away wins over one that
/// acts past its end.
#[test]
fn ends_that_meet_share_the_space_and_the_nearest_counts() {
    let mut w = World::new();
    let [a, b, c, d] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(8_930, 0), 140))
            .unwrap();
        let mut beside = |net, from: i32, to: i32, y: i32| {
            t.add_seg(wire(net, M1, pt(from + 70, y), pt(to - 70, y), 140))
                .unwrap();
        };
        // 0.16 um between two nets, and between two wires of one net.
        beside(b, 1_000, 2_000, -340);
        beside(c, 2_160, 3_000, -340);
        beside(c, 3_160, 4_000, -340);
        // Farther away along all of it.
        beside(d, -1_000, 10_000, -640);
    });
    let m = with_ends();
    let e = go(&w, &m);
    let side = SIDE / 0.2;
    close(to(&e, a, b), (PAST + 1.0 + 0.08) * side);
    close(to(&e, a, c), (0.08 + 1.84 + PAST) * side);
    close(to(&e, a, d), (9.0 - 3.0 - 2.0 * PAST) * SIDE / 0.5);
}

/// Breaks when a layer without numbers for its ends is not reported, or changes the rest.
#[test]
fn ends_without_a_number_are_reported() {
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(1_000, 0), 140)).unwrap();
        for y in [-340, -9_000] {
            t.add_seg(wire(b, M1, pt(0, y), pt(500, y), 140)).unwrap();
        }
    });
    let made = |end| {
        go(
            &w,
            &Closed {
                end: Some(end),
                ..Closed::default()
            },
        )
    };
    let none = Ok((0.0, 0.0));
    let reason = "no such number";
    let wires = "; 6 ends of wires add no capacitance";
    let neighbours = "; 1 ends of neighbours act only as far as they are drawn";
    let no_value = "not a finite number";
    for (end, why, told) in [
        (Err(NoAnswer { reason }), reason, vec![wires, neighbours]),
        (Ok((f64::NAN, 0.0)), no_value, vec![wires]),
        (Ok((0.0, f64::NAN)), no_value, vec![neighbours]),
    ] {
        let e = made(end);
        // An end that adds nothing makes the total of its net too small. How far a neighbour acts only shifts it.
        assert_eq!(e.too_small > 0, told.contains(&wires));
        assert_eq!(codes(&e).contains(&"EXT0137"), told.contains(&wires));
        let ends = ["EXT0124", "EXT0138"];
        let got = e.diags.iter().filter(|d| ends.contains(&d.code().as_str()));
        let got: Vec<_> = got.map(|d| (d.code().as_str(), &d.message)).collect();
        assert_eq!(got.len(), told.len(), "{got:?}");
        for ((code, text), told) in got.into_iter().zip(told) {
            // One code for each of the two.
            let of_wires = told == wires;
            assert_eq!(code, if of_wires { "EXT0124" } else { "EXT0138" });
            assert!(
                text.contains("net a") && text.contains("layer m1: "),
                "{text}"
            );
            assert!(text.contains(why) && text.contains(told), "{text}");
        }
        assert_eq!(e.nets, made(none).nets);
    }
    for code in ["EXT0124", "EXT0138"] {
        assert!(!codes(&made(none)).contains(&code));
    }
}

/// Breaks when the resistance has the metal of a joint twice, or loses the free end of a wire.
#[test]
fn a_joint_has_its_resistance_once() {
    let r = RHO / 0.14 * 1.25;
    let check = |segs: &[[i32; 4]], lengths: &[f64]| {
        let mut w = World::new();
        w.route(["a"], |t, [a]| {
            for &[x0, y0, x1, y1] in segs {
                t.add_seg(wire(a, M1, pt(x0, y0), pt(x1, y1), 140)).unwrap();
            }
        });
        let e = go(&w, &Closed::default());
        let mut got: Vec<f64> = e.nets[0].rc.res.iter().map(|x| x.2 / r).collect();
        got.sort_by(f64::total_cmp);
        assert_eq!(got.len(), lengths.len(), "{got:?}");
        got.iter().zip(lengths).for_each(|(a, b)| close(*a, *b));
    };
    // The free ends have 0.07 um past their node.
    check(&[[0, 0, 1_000, 0]], &[1.14]);
    check(&[[0, 0, 1_000, 0], [1_000, 0, 3_000, 0]], &[1.07, 2.07]);
    // A corner, and a branch that begins on the middle of a wire.
    check(&[[0, 0, 1_000, 0], [1_000, 0, 1_000, 2_000]], &[1.07, 2.07]);
    check(
        &[[0, 0, 5_000, 0], [2_000, 0, 2_000, 1_000]],
        &[1.07, 2.07, 3.07],
    );
}

/// Breaks when a wire that ends before another one begins, nearly in line with it, is lost, is
/// closer than the least gap past its end or where it is drawn beside a wire, or when one is counted as the other.
#[test]
fn a_wire_nearly_in_line_acts_at_the_least_gap() {
    let mut w = World::new();
    let [a, b, c] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(8_930, 0), 140))
            .unwrap();
        // 0.04 um before `a` begins, and only 0.05 um off to its side.
        t.add_seg(wire(b, M1, pt(-5_000, 190), pt(-110, 190), 140))
            .unwrap();
        // Beside `a` from 5 to 6 um, as close as that.
        t.add_seg(wire(c, M1, pt(5_070, 190), pt(5_930, 190), 140))
            .unwrap();
    });
    let m = Closed {
        least_um: 0.2,
        end: Some(Ok((0.0, PAST))),
        ..Closed::default()
    };
    let e = go(&w, &m);
    // `a` and `b` past the end of each other, and both sides of `c`, but not where `c` is drawn.
    close(e.coverage[0].least_gap_um, 2.0 * 0.06 + 2.0 * PAST);
    let note = e.diags.iter().find(|d| d.code().as_str() == "EXT0125");
    let text = &note.unwrap().message;
    assert!(text.starts_with("layer m1: 0.32 um of "), "{text}");
    close(to(&e, a, b), 0.06 * 2.0 * SIDE / 0.2);
    close(to(&e, a, c), (1.0 + 2.0 * PAST) * 2.0 * SIDE / 0.2);
    let note = e.diags.iter().find(|d| d.code().as_str() == "EXT0126");
    let text = &note.unwrap().message;
    // `a` beside `c`, and `c`.
    assert!(text.starts_with("layer m1: 2 um of "), "{text}");
}

/// Breaks when a wire has no capacitance because metal is closer than the smallest spacing of the made-up model file,
/// 0.1 um, or nothing says so.
#[test]
fn metal_that_is_too_close_leaves_no_wire_without_an_answer() {
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(4_930, 0), 140))
            .unwrap();
        // 0.05 um beside `a`, from 2 to 3 um.
        t.add_seg(wire(b, M1, pt(2_070, 190), pt(2_930, 190), 140))
            .unwrap();
    });
    let names = ["m1", "m2", "m3"];
    let (m, _) = sc_extract::FileModel::new(sc_rckit::testing::corner(&names), &names).unwrap();
    let e = extract_model(
        &w.db.snapshot(),
        &sc_extract::ModelOf::new(&m, 25.0),
        &metal_of,
        &|_| None,
        sc_extract::Keep::Nodes,
        &Job::new(None),
    )
    .unwrap();
    assert_eq!(codes(&e), ["EXT0125", "EXT0126"]);
    let c = e.coverage[0];
    // The two parts past the ends of `b`.
    close(c.no_cap_um, 0.0);
    close(c.least_gap_um, 2.0 * sc_rckit::testing::END_REACH);
}

/// Breaks when what goes to metal of the net itself stays in the net, or when it goes to others.
#[test]
fn what_goes_to_the_own_net_is_gone() {
    let mut w = World::new();
    let [a] = w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        t.add_seg(wire(a, M2, pt(1_130, 0), pt(1_130, 1_000), 140))
            .unwrap();
    });
    let m = Closed {
        takes: 0.003,
        ..with_ends()
    };
    let e = go(&w, &m);
    assert!(
        e.nets
            .iter()
            .all(|n| n.couplings.by_node().unwrap().is_empty())
    );
    close(ground(&e, a), (1.2 + 1.14) * (G_DOWN + G_UP) + 4.0 * END);
    let asked = m.asked.lock().unwrap();
    assert!(
        asked.iter().any(|q| !q.1.next[1].is_empty()),
        "it is in the question"
    );
}

/// Breaks when metal past an end is beside the wire as well, when a rectangle there is moved or its charge goes to
/// another net, or when the end of a neighbour is seen wrong.
#[test]
fn metal_past_an_end_is_in_front_of_it() {
    let mut w = World::new();
    let [a, b, c, d] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        // From 0 to 2 um.
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_930, 0), 140))
            .unwrap();
        // In line 0.5 um past the high end, and one to its side that begins 0.05 um past it.
        t.add_seg(wire(b, M1, pt(2_570, 0), pt(5_000, 0), 140))
            .unwrap();
        t.add_seg(wire(c, M1, pt(2_120, 340), pt(5_000, 340), 140))
            .unwrap();
        // Beside the wire, past its low end and up to its high end.
        t.add_seg(wire(d, M1, pt(-3_000, -340), pt(1_930, -340), 140))
            .unwrap();
    });
    let m = Closed {
        front: 0.002,
        least_um: 0.1,
        ..with_ends()
    };
    let e = go(&w, &m);
    close(to(&e, a, b), 0.002);
    // Without the rule for metal in front it would be a neighbour over the reach of its end.
    close(to(&e, a, c), 0.002);
    // Beside all of the wire, and in front of no end: it does not lie past the low one.
    close(to(&e, a, d), 2.0 * SIDE / 0.2);
    let tips = m.tips.lock().unwrap();
    let of_a: Vec<&Seen> = tips
        .iter()
        .filter(|t| (t.run_um - 2.0).abs() < 1e-9)
        .collect();
    assert_eq!(of_a.len(), 2);
    for t in of_a {
        if t.at_end {
            let mut from: Vec<f64> = t.front.iter().map(|n| n.shape.along[0]).collect();
            from.sort_by(f64::total_cmp);
            assert_eq!(from.len(), 2);
            close(from[0], 2.05);
            close(from[1], 2.5);
        } else {
            assert_eq!(t.front, []);
        }
    }
}

/// Breaks when a piece does not get all of the metal that lies within its own reach, or at another place, although the
/// pieces of a window share one search and one list.
#[test]
fn a_piece_has_the_metal_within_its_reach() {
    let mut w = World::new();
    // Wires of m2 over `a`, beside it and far from it, at places without a pattern.
    let over: Vec<[i32; 3]> = (0..60)
        .map(|k| {
            let (x, y) = (-3_000 + 331 * k, (k * k * 97) % 9_000 - 4_500);
            [x, y, 400 + (k * 173) % 2_500]
        })
        .collect();
    w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(11_930, 0), 140))
            .unwrap();
        // Neighbours that cut it into pieces.
        for x in [900, 2_400, 3_100, 7_000, 9_500] {
            t.add_seg(wire(c, M1, pt(x, -340), pt(x + 400, -340), 140))
                .unwrap();
        }
        for &[x, y, long] in &over {
            t.add_seg(wire(b, M2, pt(x, y), pt(x, y + long), 140))
                .unwrap();
        }
    });
    let m = Closed::default();
    go(&w, &m);
    let asked = m.asked.lock().unwrap();
    let of_a: Vec<&Asked> = asked
        .iter()
        .filter(|q| q.0.metal == 1 && (q.0.left.is_some() || q.1.length_um > 0.6))
        .map(|q| &q.1)
        .collect();
    assert!(of_a.len() > 8);
    // The first wire of b tells where a piece begins: its place along the piece is known.
    let um = |v: i32| f64::from(v) / 1_000.0;
    let mut checked = 0;
    for q in of_a {
        let found = &q.next[1];
        let Some(one) = found.first() else { continue };
        let starts = over.iter().map(|r| um(r[0] - 70) - one.shape.along[0]);
        let inside = |from: f64| {
            let near = over.iter().filter(|r| {
                let (x, y, long) = (um(r[0]), um(r[1]), um(r[2]));
                x + 0.07 >= from - 1.0
                    && x - 0.07 <= from + q.length_um + 1.0
                    && y - 0.07 <= 2.0
                    && y + long + 0.07 >= -2.0
            });
            let mut want: Vec<i64> = near.map(|r| i64::from(r[0])).collect();
            want.sort_unstable();
            want
        };
        #[allow(clippy::cast_possible_truncation, reason = "a place in nm")]
        let have = |from: f64| {
            let there = |n: &&sc_extract::Near| {
                let (x, y) = (n.shape.along, n.shape.across);
                x[1] >= -1.0 && x[0] <= q.length_um + 1.0 && y[0] <= 2.0 && y[1] >= -2.0
            };
            let all = found
                .iter()
                .filter(there)
                .map(|n| (1_000.0 * (from + n.shape.along[0])).round() as i64 + 70);
            let mut all: Vec<i64> = all.collect();
            all.sort_unstable();
            all
        };
        assert!(
            starts.into_iter().any(|from| inside(from) == have(from)),
            "{q:?}"
        );
        checked += 1;
    }
    assert!(checked > 8, "{checked}");
}

/// Breaks when a value depends on what the result keeps of the couplings, or when what was not kept is given as
/// nothing.
#[test]
fn couplings_as_sums_give_the_same_values() {
    let mut w = World::new();
    w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(9_000, 0), 140)).unwrap();
        padded(t, a, pt(3_100, 0), (0, 0), (0, 0));
        t.add_seg(wire(b, M1, pt(0, -340), pt(4_000, -340), 140))
            .unwrap();
        for x in [200, 900, 1_700, 7_000] {
            t.add_seg(wire(c, M2, pt(x, -900), pt(x, 900), 140))
                .unwrap();
        }
    });
    let snap = w.db.snapshot();
    let run = |keep| {
        let m = with_ends();
        extract_model(
            &snap,
            &sc_extract::ModelOf::new(&m, 25.0),
            &metal_of,
            &|_| None,
            keep,
            &Job::new(None),
        )
        .unwrap()
    };
    let (nodes, nets) = (run(sc_extract::Keep::Nodes), run(sc_extract::Keep::Nets));
    assert_eq!(nodes.pairs().unwrap(), nets.pairs().unwrap());
    for (x, y) in nodes.nets.iter().zip(&nets.nets) {
        assert_eq!(x.couplings.by_net(), y.couplings.by_net());
        assert_ne!(x.couplings.by_net(), []);
        let e = y.couplings.by_node().unwrap_err();
        assert_eq!(e.code().as_str(), "EXT0132");
        assert!(e.message.contains("`spef`"), "{}", e.message);
    }
    assert!(nodes.coupled().is_ok());
    assert_eq!(nets.coupled().unwrap_err().code().as_str(), "EXT0132");
    assert_eq!(nodes.folded(), nets.folded());
}

/// Breaks when a question has the width of one shape of a neighbour where others of its net touch it, or where they do not.
#[test]
fn a_neighbour_is_as_wide_as_its_metal_there() {
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(20_000, 30_000), pt(28_000, 30_000), 140))
            .unwrap();
        // 0.2 um from it, and a second one that touches it on the far side from 22 to 25 um.
        t.add_seg(wire(b, M1, pt(18_000, 30_340), pt(30_000, 30_340), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(22_070, 30_510), pt(24_930, 30_510), 200))
            .unwrap();
    });
    let m = Closed::default();
    go(&w, &m);
    let asked = m.asked.lock().unwrap();
    let mut wide = Vec::new();
    for (line, _) in asked.iter().filter(|q| q.0.metal == 1) {
        for n in [line.left, line.right].into_iter().flatten() {
            if (n.gap_um - 0.2).abs() < 1e-9 {
                wide.push(format!("{:.3}", n.width_um));
            }
        }
    }
    wide.sort();
    wide.dedup();
    assert_eq!(wide, ["0.140", "0.340"]);
}
