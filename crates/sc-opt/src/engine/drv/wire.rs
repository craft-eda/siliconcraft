//! The walk over the buffered net of a driver (`RepairDesign::repairNet`, `repairNetWire`,
//! `repairNetJunc`, `repairNetLoad` \[@openroad-rsz-design-code\]).
//!
//! The tree is a [`Bn`] of loads, junctions and wires. The walk goes bottom up and keeps, per
//! node, what the driver sees of it ([`Up`]): the capacitance, the fanout load, the slew limit of
//! the loads less the slew the wires add, and the wire length left since the last repeater. A
//! repeater is asked for through [`Maker`], which knows the cells; the walk only decides where.
//!
//! The slew of a wire is the Elmore slew \[@elmore48\] of an RC stage times the shape factor `k`
//! (`elmore::shape_factor`, \[@bakoglu90\]), for a driver of resistance `r_d`, a wire of resistance
//! `r_w` and capacitance `c_w` and a load `C`: `k (r_d (c_w + C) + r_w C + r_w c_w / 2)`. The
//! slew at the end of a wire is a quadratic polynomial of its length \[@rph83\]; the split of a
//! wire solves it for the longest length that meets the limit. Serial, one net per call; the cost
//! is the nodes of the net and the repeaters it gets.

#![allow(
    clippy::many_single_char_names,
    reason = "the names and the nesting of the published source"
)]

use sc_core::geom::Point;

use super::super::buftree::{Bn, Item, Kind, dist};

/// The share of a split wire left out of the repeater distance, for the offset from the cell
/// origin to its pin and the movement of the legaliser.
pub const LENGTH_MARGIN: f64 = 0.05;

/// The repeaters in a row at a place that makes no progress before the walk gives the segment up.
pub const STALL_LIMIT: u32 = 2;

/// The inputs of the walk.
#[derive(Clone, Copy, Debug)]
pub struct Env {
    /// The drive resistance of the driver in kOhm.
    pub r_drvr: f64,
    /// The drive resistance of the strongest buffer in kOhm. A wire is walked with a driver of
    /// at least this, so a port without a driving cell does not hide the insertion point.
    pub r_strongest: f64,
    /// The shape factor of a slew (`elmore::shape_factor`).
    pub shape: f64,
    /// The wire in kOhm and fF per unit of length.
    pub wire: (f64, f64),
    /// The capacitance limit of the driver in fF, infinite when none.
    pub max_cap: f64,
    /// The longest wire from a driver or repeater to a load, in units of length; 0 is off.
    pub max_length: i64,
    /// The margin of the slew limits in percent.
    pub slew_margin_pct: f64,
}

/// What a node reports upward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Up {
    /// The capacitance in fF.
    pub cap: f64,
    /// The fanout load.
    pub fanout: f64,
    /// The smallest slew limit of the loads below, less the slew the wires add, in ps.
    pub max_slew: f64,
    /// The wire length since the last repeater, in units of length.
    pub wire_len: i64,
}

/// What a repeater reports upward: the input pin capacitance, the fanout load of the input pin
/// and the maximum input slew of the repeater cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rpt {
    /// The input pin capacitance in fF.
    pub cap: f64,
    /// The fanout load of the input pin.
    pub fanout: f64,
    /// The maximum input slew in ps.
    pub max_slew: f64,
}

/// Why a repeater is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A wire is too long for the slew, the capacitance or the length.
    Wire,
    /// The slew of the joined branches of a junction.
    LoadSlew,
    /// The capacitance of the joined branches.
    MaxCap,
    /// The length of the joined branches.
    MaxLength,
}

/// A repeater the walk asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Rep {
    /// Why.
    pub reason: Reason,
    /// Where.
    pub at: Point,
    /// The load the repeater is sized for (`load_cap_hint`), in fF.
    pub hint: f64,
    /// What it drives: loads and earlier repeaters (`Item::Buffer(j)` is `reps[j]`).
    pub items: Vec<Item>,
}

/// The cell side of a repeater: sizes it for its hint and reports its pin.
pub trait Maker {
    /// The report of the repeater, or none when it cannot be made.
    fn make(&mut self, rep: &Rep) -> Option<Rpt>;
}

/// A segment the walk gave up: a repeater at the same place twice did not shrink the load.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stall {
    /// The driver resistance times the capacitance of the repeater pin, in ps.
    pub drive_slew: f64,
    /// The slew budget of the segment (limit over the shape factor), in ps.
    pub budget: f64,
}

/// The result of a walk.
#[derive(Clone, Debug, PartialEq)]
pub struct Walked {
    /// What the driver sees of the root.
    pub up: Up,
    /// What the driver drives: loads and repeaters.
    pub top: Vec<Item>,
    /// The repeaters in creation order.
    pub reps: Vec<Rep>,
    /// The segments given up.
    pub stalls: Vec<Stall>,
}

/// Walks the tree `root` of a driver.
pub fn repair(env: &Env, root: &Bn, maker: &mut dyn Maker) -> Walked {
    let mut w = Walk {
        env,
        maker,
        reps: Vec::new(),
        stalls: Vec::new(),
    };
    let mut top = Vec::new();
    let up = w.node(root, &mut top);
    Walked {
        up,
        top,
        reps: w.reps,
        stalls: w.stalls,
    }
}

struct Walk<'a> {
    env: &'a Env,
    maker: &'a mut dyn Maker,
    reps: Vec<Rep>,
    stalls: Vec<Stall>,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a length in dbu, rounded and saturating"
)]
fn to_len(x: f64) -> i64 {
    let x = x.round();
    x as i64
}

/// The longest wire that meets the slew `limit` in front of a load `ref_cap`: the root of the
/// quadratic polynomial of the slew in the length. The factor `k` is on the wire terms only, as
/// the published code has it. No root or a negative one gives 0.
fn slew_split(env: &Env, ref_cap: f64, limit: f64) -> i64 {
    let (rw, cw) = env.wire;
    let k = env.shape;
    let r_drvr = env.r_drvr.max(env.r_strongest);
    let a = rw * cw * k / 2.0;
    let b = r_drvr * cw + rw * ref_cap * k;
    let c = r_drvr * ref_cap - limit;
    let mut l = 0.0;
    if a > 1e-12 {
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            l = (-b + disc.sqrt()) / (2.0 * a);
        }
    } else if b > 1e-12 {
        l = -c / b;
    }
    if l >= 0.0 { to_len(l) } else { 0 }
}

impl Walk<'_> {
    fn margined(&self, x: f64) -> f64 {
        x * (1.0 - self.env.slew_margin_pct / 100.0)
    }

    /// Makes a repeater in front of `items`; they become its input. On success the report.
    fn repeater(
        &mut self,
        reason: Reason,
        at: Point,
        hint: f64,
        items: &mut Vec<Item>,
    ) -> Option<Rpt> {
        let rep = Rep {
            reason,
            at,
            hint,
            items: items.clone(),
        };
        let r = self.maker.make(&rep)?;
        items.clear();
        items.push(Item::Buffer(self.reps.len()));
        self.reps.push(rep);
        Some(r)
    }

    fn node(&mut self, n: &Bn, items: &mut Vec<Item>) -> Up {
        match &n.kind {
            Kind::Load(k) => {
                items.push(Item::Load(*k));
                Up {
                    cap: n.cap,
                    fanout: n.fanout,
                    max_slew: n.max_load_slew,
                    wire_len: 0,
                }
            }
            Kind::Wire(below) => self.wire(n, below, items),
            Kind::Junction(a, b) => self.junction(n, a, b, items),
            // A net tree has no buffer; one is walked as its input.
            Kind::Buffer(_, below) => self.node(below, items),
        }
    }

    /// `repairNetWire`: back up from the load to the driver, a repeater wherever the wire so
    /// far breaks the slew, capacitance or length limit.
    fn wire(&mut self, n: &Bn, below: &Bn, items: &mut Vec<Item>) -> Up {
        let env = *self.env;
        let k = env.shape;
        let (rw, cw) = env.wire;
        let r_drvr = env.r_drvr.max(env.r_strongest);
        let r = self.node(below, items);
        let (mut max_slew, mut ref_cap, mut fanout) = (r.max_slew, r.cap, r.fanout);
        let mut ref_len = r.wire_len;
        let mut length = dist(n.at, below.at);
        let mut wire_len = ref_len + length;
        let mut to = below.at;
        let from = n.at;
        let mut limit = self.margined(max_slew);
        // The load seen at the driver end of the wire and its Elmore slew.
        let figures = |length: i64, ref_cap: f64| {
            #[allow(clippy::cast_precision_loss, reason = "a length")]
            let l = length as f64;
            let (r_w, c_w) = (l * rw, l * cw);
            let slew = (r_drvr * (c_w + ref_cap) + r_w * ref_cap + r_w * c_w / 2.0) * k;
            (c_w + ref_cap, slew, r_w, c_w)
        };
        let (mut load_cap, mut load_slew, mut r_w, mut c_w) = figures(length, ref_cap);
        let mut stall = 0;
        while (env.max_length > 0 && wire_len > env.max_length)
            || (cw > 0.0 && env.max_cap > 0.0 && load_cap > env.max_cap)
            || load_slew > limit
        {
            let mut split = i64::MAX;
            let mut cut = false;
            if env.max_length > 0 && wire_len > env.max_length {
                split = (env.max_length - ref_len).max(0).min(length / 2);
                cut = true;
            }
            if cw > 0.0 && load_cap > env.max_cap {
                split = split.min(to_len((env.max_cap - ref_cap) / cw).max(0));
                cut = true;
            }
            if load_slew > limit {
                split = split.min(slew_split(&env, ref_cap, limit));
                cut = true;
            }
            if !cut {
                break;
            }
            #[allow(clippy::cast_precision_loss, reason = "a length")]
            let buf_dist = if split >= length {
                length as f64
            } else {
                split as f64 * (1.0 - LENGTH_MARGIN)
            };
            let prev_cap = ref_cap;
            let zero_advance = buf_dist < 1.0;
            #[allow(clippy::cast_precision_loss, reason = "a length")]
            let d = if length == 0 {
                0.0
            } else {
                buf_dist / length as f64
            };
            #[allow(clippy::cast_possible_truncation, reason = "a coordinate, truncated")]
            let at = Point {
                x: (f64::from(to.x) + d * f64::from(from.x - to.x)) as i32,
                y: (f64::from(to.y) + d * f64::from(from.y - to.y)) as i32,
            };
            let hint = buf_dist * cw + ref_cap;
            let Some(rpt) = self.repeater(Reason::Wire, at, hint, items) else {
                break;
            };
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                reason = "a length, truncated as the published code does"
            )]
            {
                length = (length as f64 - buf_dist) as i64;
            }
            wire_len = length;
            ref_len = 0;
            to = at;
            ref_cap = rpt.cap;
            fanout = rpt.fanout;
            max_slew = rpt.max_slew;
            limit = self.margined(max_slew);
            (load_cap, load_slew, r_w, c_w) = figures(length, ref_cap);
            if zero_advance && ref_cap >= prev_cap {
                stall += 1;
                if stall >= STALL_LIMIT {
                    self.stalls.push(Stall {
                        drive_slew: r_drvr * ref_cap,
                        budget: limit / k,
                    });
                    break;
                }
            } else {
                stall = 0;
            }
        }
        Up {
            cap: load_cap,
            fanout,
            max_slew: max_slew - r_w * (c_w / 2.0 + ref_cap) * k,
            wire_len,
        }
    }

    /// `repairNetJunc`: the joined branches against the slew, capacitance and length limits; a
    /// repeater goes in front of one branch.
    fn junction(&mut self, n: &Bn, a: &Bn, b: &Bn, items: &mut Vec<Item>) -> Up {
        let env = *self.env;
        let (mut items_l, mut items_r) = (Vec::new(), Vec::new());
        let mut l = self.node(a, &mut items_l);
        let mut r = self.node(b, &mut items_r);
        let load_cap = l.cap + r.cap;
        let max_slew = l.max_slew.min(r.max_slew);
        let limit = self.margined(max_slew);
        let (mut rep_l, mut rep_r) = (false, false);
        let mut reason = Reason::Wire;
        let k = env.shape;
        if env.r_drvr * load_cap * k > limit {
            let slack_l = self.margined(l.max_slew) - env.r_drvr * l.cap * k;
            let slack_r = self.margined(r.max_slew) - env.r_drvr * r.cap * k;
            // The branch with the smaller slack.
            if slack_l < slack_r {
                rep_l = true;
            } else {
                rep_r = true;
            }
            reason = Reason::LoadSlew;
        }
        if l.cap + r.cap > env.max_cap {
            // The branch with more capacitance.
            if l.cap > r.cap {
                rep_l = true;
            } else {
                rep_r = true;
            }
            reason = Reason::MaxCap;
        }
        if env.max_length > 0 && l.wire_len + r.wire_len > env.max_length {
            // The longer branch.
            if l.wire_len > r.wire_len {
                rep_l = true;
            } else {
                rep_r = true;
            }
            reason = Reason::MaxLength;
        }
        if rep_l && let Some(x) = self.repeater(reason, n.at, l.cap, &mut items_l) {
            l = Up {
                cap: x.cap,
                fanout: x.fanout,
                max_slew: x.max_slew,
                wire_len: 0,
            };
        }
        if rep_r && let Some(x) = self.repeater(reason, n.at, r.cap, &mut items_r) {
            r = Up {
                cap: x.cap,
                fanout: x.fanout,
                max_slew: x.max_slew,
                wire_len: 0,
            };
        }
        items.append(&mut items_l);
        items.append(&mut items_r);
        Up {
            cap: l.cap + r.cap,
            fanout: l.fanout + r.fanout,
            max_slew: l.max_slew.min(r.max_slew),
            wire_len: l.wire_len.max(r.wire_len),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::super::super::buftree::{INF, Rfs};
    use super::*;

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn node(kind: Kind, at: Point, cap: f64, max_slew: f64) -> Rc<Bn> {
        Rc::new(Bn {
            kind,
            at,
            cap,
            fanout: 1.0,
            max_load_slew: max_slew,
            area: 0.0,
            slack: INF,
            rfs: Rfs::None,
            delay: 0,
            arrival: Cell::new(0),
            buffers: 0,
        })
    }

    fn load(k: usize, at: Point, cap: f64, max_slew: f64) -> Rc<Bn> {
        node(Kind::Load(k), at, cap, max_slew)
    }

    fn wire(from: Point, below: Rc<Bn>) -> Rc<Bn> {
        node(Kind::Wire(below), from, 0.0, 0.0)
    }

    fn junction(a: Rc<Bn>, b: Rc<Bn>) -> Rc<Bn> {
        let at = a.at;
        node(Kind::Junction(a, b), at, 0.0, 0.0)
    }

    /// A repeater with a fixed pin.
    struct Fixed(Rpt);

    impl Maker for Fixed {
        fn make(&mut self, _: &Rep) -> Option<Rpt> {
            Some(self.0)
        }
    }

    const PIN: Rpt = Rpt {
        cap: 1.0,
        fanout: 1.0,
        max_slew: 100.0,
    };

    /// 0.01 kOhm and 0.1 fF per unit; slew limit 100 ps; no other limit; `k` is 1.
    fn env() -> Env {
        Env {
            r_drvr: 2.0,
            r_strongest: 0.0,
            shape: 1.0,
            wire: (0.01, 0.1),
            max_cap: f64::INFINITY,
            max_length: 0,
            slew_margin_pct: 0.0,
        }
    }

    fn run(env: &Env, root: &Bn) -> Walked {
        repair(env, root, &mut Fixed(PIN))
    }

    #[test]
    fn a_wire_within_every_limit_gets_no_repeater() {
        // Length 100: r_w 1, c_w 10, C 10: slew 2 * 20 + 10 + 5 = 55 ps.
        let t = wire(pt(0, 0), load(0, pt(100, 0), 10.0, 100.0));
        let w = run(&env(), &t);
        assert_eq!(w.reps.len(), 0);
        assert_eq!(w.top, vec![Item::Load(0)]);
        assert!((w.up.cap - 20.0).abs() < 1e-9);
        assert_eq!(w.up.wire_len, 100);
    }

    #[test]
    fn the_slew_split_of_a_uniform_wire_is_the_root_of_the_quadratic() {
        // a = 0.01 * 0.1 / 2 = 5e-4, b = 2 * 0.1 + 0.01 * 10 = 0.3, c = 2 * 10 - 100 = -80:
        // l = (-0.3 + sqrt(0.09 + 0.16)) / 1e-3 = 200. The repeater is at 95 % of it from the
        // load: 190 of 300, so at x = 110, sized for 190 * 0.1 + 10 = 29 fF.
        let t = wire(pt(0, 0), load(0, pt(300, 0), 10.0, 100.0));
        let w = run(&env(), &t);
        assert_eq!(w.reps.len(), 1);
        assert_eq!(w.reps[0].at, pt(110, 0));
        assert!((w.reps[0].hint - 29.0).abs() < 1e-9);
        assert_eq!(w.reps[0].reason, Reason::Wire);
        assert_eq!(w.reps[0].items, vec![Item::Load(0)]);
        assert_eq!(w.top, vec![Item::Buffer(0)]);
        // 110 left, pin 1 fF: r_w 1.1, c_w 11. Reported cap 12; limit 100 - 1.1 * (5.5 + 1).
        assert!((w.up.cap - 12.0).abs() < 1e-9);
        assert!((w.up.max_slew - (100.0 - 1.1 * 6.5)).abs() < 1e-9);
        assert_eq!(w.up.wire_len, 110);
    }

    #[test]
    fn the_shape_factor_is_on_the_wire_terms_of_the_split() {
        // k = 2: a = 1e-3, b = 0.2 + 0.01 * 10 * 2 = 0.4, c = -80: disc = 0.16 + 0.32 = 0.48.
        let mut e = env();
        e.shape = 2.0;
        let t = wire(pt(0, 0), load(0, pt(1000, 0), 10.0, 100.0));
        let w = run(&e, &t);
        // l = (-0.4 + sqrt(0.48)) / 2e-3 = 146.4, rounded to 146; 95 % is 138.7 from the load.
        assert_eq!(w.reps[0].at, pt(861, 0));
    }

    #[test]
    fn the_cap_split_is_linear() {
        let mut e = env();
        e.max_cap = 30.0;
        e.r_drvr = 0.0;
        e.wire = (0.01, 0.125);
        // 20 fF of wire at 0.125 fF per unit: 160 units; the wire of 200 has 35 fF.
        let t = wire(pt(0, 0), load(0, pt(200, 0), 10.0, 1e6));
        let w = run(&e, &t);
        assert_eq!(w.reps[0].at, pt(48, 0));
        assert!((w.reps[0].hint - 29.0).abs() < 1e-9);
    }

    #[test]
    fn the_length_split_is_the_remaining_length_or_half() {
        // Limit 400, nothing below: min(400, 1000 / 2) = 400, at 95 % = 380 from the load.
        let mut e = env();
        e.max_length = 400;
        e.r_drvr = 0.0;
        let t = wire(pt(0, 0), load(0, pt(1000, 0), 1.0, 1e6));
        let w = run(&e, &t);
        assert_eq!(w.reps[0].at, pt(620, 0));
        // A limit above half the wire: min(900, 500) = 500, so 475 from the load.
        e.max_length = 900;
        let w = run(&e, &t);
        assert_eq!(w.reps[0].at, pt(525, 0));
    }

    #[test]
    fn a_split_beyond_the_wire_puts_the_repeater_at_the_driver() {
        // k = 2, length 100: the slew is 2 * (2 * 20 + 10 + 5) = 110 > 100, but the quadratic,
        // with k on the wire terms only, is 10 + 40 + 20 - 100 < 0 at 100: its root is beyond the
        // wire, so the repeater goes at the driver, sized for 100 * 0.1 + 10 = 20 fF.
        let mut e = env();
        e.shape = 2.0;
        let t = wire(pt(0, 0), load(0, pt(100, 0), 10.0, 100.0));
        let w = run(&e, &t);
        assert_eq!(w.reps.len(), 1);
        assert_eq!(w.reps[0].at, pt(0, 0));
        assert!((w.reps[0].hint - 20.0).abs() < 1e-9);
    }

    #[test]
    fn a_wire_that_cannot_advance_stops_after_two_repeaters() {
        // The first split is at 190 from the load. The repeater pin alone then breaks the limit
        // (r_d * C = 2 * 60 = 120 > 100): the root of the quadratic is negative, the split is 0
        // and the pin cap does not shrink.
        let t = wire(pt(0, 0), load(0, pt(300, 0), 10.0, 100.0));
        let mut m = Fixed(Rpt {
            cap: 60.0,
            fanout: 1.0,
            max_slew: 100.0,
        });
        let w = repair(&env(), &t, &mut m);
        // One real split, then two at the same place.
        assert_eq!(w.reps.len(), 3);
        assert_eq!(w.stalls.len(), 1);
        assert!((w.stalls[0].drive_slew - 120.0).abs() < 1e-9);
        assert!((w.stalls[0].budget - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_repeater_that_cannot_be_made_ends_the_wire() {
        struct No;
        impl Maker for No {
            fn make(&mut self, _: &Rep) -> Option<Rpt> {
                None
            }
        }
        let t = wire(pt(0, 0), load(0, pt(300, 0), 10.0, 100.0));
        let w = repair(&env(), &t, &mut No);
        assert_eq!(w.reps.len(), 0);
        assert_eq!(w.top, vec![Item::Load(0)]);
    }

    fn two(cap_a: f64, lim_a: f64, cap_b: f64, lim_b: f64, len_a: i32, len_b: i32) -> Rc<Bn> {
        junction(
            wire(pt(0, 0), load(0, pt(len_a, 0), cap_a, lim_a)),
            wire(pt(0, 0), load(1, pt(0, len_b), cap_b, lim_b)),
        )
    }

    fn quiet() -> Env {
        let mut e = env();
        e.wire = (0.0, 0.0);
        e.r_drvr = 1.0;
        e
    }

    #[test]
    fn a_slew_junction_buffers_the_branch_with_the_smaller_slack() {
        // Caps 10 and 12, limits 50 and 20: slacks 40 and 8; the sum 22 ps > 20.
        let t = two(10.0, 50.0, 12.0, 20.0, 0, 0);
        let w = run(&quiet(), &t);
        assert_eq!(w.reps.len(), 1);
        assert_eq!(w.reps[0].items, vec![Item::Load(1)]);
        assert_eq!(w.reps[0].reason, Reason::LoadSlew);
        assert_eq!(w.top, vec![Item::Load(0), Item::Buffer(0)]);
        // Mirrored: the left branch has the smaller slack.
        let t = two(12.0, 20.0, 10.0, 50.0, 0, 0);
        let w = run(&quiet(), &t);
        assert_eq!(w.reps[0].items, vec![Item::Load(0)]);
        assert_eq!(w.top, vec![Item::Buffer(0), Item::Load(1)]);
    }

    #[test]
    fn a_cap_junction_buffers_the_branch_with_more_cap() {
        let mut e = quiet();
        e.max_cap = 15.0;
        let t = two(10.0, 1e6, 6.0, 1e6, 0, 0);
        let w = run(&e, &t);
        assert_eq!(w.reps[0].items, vec![Item::Load(0)]);
        assert_eq!(w.reps[0].reason, Reason::MaxCap);
        let t = two(6.0, 1e6, 10.0, 1e6, 0, 0);
        let w = run(&e, &t);
        assert_eq!(w.reps[0].items, vec![Item::Load(1)]);
        // The repeater pin (1 fF) replaces the branch: the junction reports 6 + 1.
        assert!((w.up.cap - 7.0).abs() < 1e-9);
    }

    #[test]
    fn a_length_junction_buffers_the_longer_branch() {
        let mut e = quiet();
        e.max_length = 60;
        let t = two(1.0, 1e6, 1.0, 1e6, 50, 30);
        let w = run(&e, &t);
        assert_eq!(w.reps.len(), 1);
        assert_eq!(w.reps[0].items, vec![Item::Load(0)]);
        assert_eq!(w.reps[0].reason, Reason::MaxLength);
        // The repeated branch starts again from zero.
        assert_eq!(w.up.wire_len, 30);
        let t = two(1.0, 1e6, 1.0, 1e6, 30, 50);
        let w = run(&e, &t);
        assert_eq!(w.reps[0].items, vec![Item::Load(1)]);
    }

    #[test]
    fn a_junction_reports_the_sum_of_its_branches() {
        let t = two(3.0, 80.0, 4.0, 60.0, 0, 0);
        let w = run(&quiet(), &t);
        assert_eq!(w.reps.len(), 0);
        assert!((w.up.cap - 7.0).abs() < 1e-9);
        assert!((w.up.fanout - 2.0).abs() < 1e-9);
        assert!((w.up.max_slew - 60.0).abs() < 1e-9);
    }

    #[test]
    fn the_driver_resistance_is_at_least_the_strongest_buffers_on_a_wire() {
        // A port with no driving cell: with r_d = 0 the wire of 300 would not split at all.
        let mut e = env();
        e.r_drvr = 0.0;
        let t = wire(pt(0, 0), load(0, pt(300, 0), 10.0, 100.0));
        assert_eq!(run(&e, &t).reps.len(), 0);
        e.r_strongest = 2.0;
        assert_eq!(run(&e, &t).reps.len(), 1);
    }
}
