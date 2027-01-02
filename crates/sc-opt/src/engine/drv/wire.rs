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
//!
//! Differences in the model from the published code, which the design page states:
//! - one resistance and capacitance per unit of length (`Env::wire`), as the buffer search has
//!   it, where the published code reads the horizontal and the vertical layer of the wire;
//! - double precision where the published code has single precision, so a split that falls
//!   exactly on an integer can differ by one unit;
//! - the cut for the capacitance limit is made at the larger of the limit of the walk (`Env::max_cap`:
//!   the capacitance limit of the driver, or the load its slew allows when a resize leaves the slew
//!   over) and the limit of the repeaters (`Env::rep_max_cap`), where the published code keeps that
//!   limit for every repeater of the net, so a weak driver (a macro output) gets a repeater at the
//!   spacing that a buffer allows, not at the short one that its own limit gives;
//! - the bisection of the load at a slew (`elmore::load_at_slew`) stops after 200 steps.

#![allow(
    clippy::many_single_char_names,
    reason = "the names and the nesting of the published source"
)]

use craft_core::geom::Point;

use super::super::buftree::{Bn, Item, Kind, dist};
use super::super::elmore::{margined, wire_slew};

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
    /// The wire in kOhm and fF per database unit of length.
    pub wire: (f64, f64),
    /// The capacitance limit of the walk in fF. When the driver still violates its slew after
    /// the resize, it is the load that slew allows (`elmore::load_at_slew`); when the driver
    /// violates its capacitance, the library limit less the capacitance margin replaces it; it
    /// is infinite when only a load slew or the length is violated.
    pub max_cap: f64,
    /// The capacitance limit of the repeaters in fF: the least of the limits of the buffer
    /// cells, 0 for none known. A repeater drives its own segment, so the cut for the
    /// capacitance limit is made at the larger of this and `max_cap` (the limit of the driver,
    /// or the load its slew allows): that alone would cut a wire from a weak driver (a macro
    /// output) into segments that a repeater drives at a fraction of its own limit.
    pub rep_max_cap: f64,
    /// The longest wire from a driver or repeater to a load, in database units; 0 is off.
    pub max_length: i64,
    /// The margin of the slew limits in percent.
    pub slew_margin_pct: f64,
    /// The test faults of the walk, read once by the caller (a fault belongs to the thread that
    /// armed it, and the walk runs on pool threads).
    pub faults: Faults,
}

/// The test faults of the walk (`hooks::Fault`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    /// A junction puts the repeater in front of the other branch.
    pub junction_other: bool,
    /// A split wire has no margin for the offset of the pin and the legaliser.
    pub no_length_margin: bool,
    /// The cut for the capacitance limit is at the limit of the driver, whatever the repeaters
    /// allow.
    pub driver_cap_for_repeaters: bool,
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
    /// The wire length since the last repeater, in database units.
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
    /// The load the cell is first chosen for (`findTargetCell` of the lowest-drive buffer): for a
    /// wire, the load of the whole segment, wire and load below, as it stands when the repeater
    /// is made; for a junction, the joined capacitance of both branches, whichever one gets
    /// the repeater. In fF.
    pub target_load: f64,
    /// The load the cell is then sized for (`load_cap_hint` of `resizeToTargetSlew`): for a wire,
    /// the wire between the repeater and the load plus the load; for a junction, the capacitance
    /// of its branch. It applies only under global-route parasitics; under placement parasitics
    /// the sizing reads the load of the new net. In fF.
    pub hint: f64,
    /// The slew the repeater may give at its own output pin on the load `hint`, in ps: the
    /// margined limit of what it drives less the slew of the wire between it and that. The walk
    /// judges a driver of resistance `r` by `r * hint * shape` against it.
    pub slew_room: f64,
    /// What it drives: loads and earlier repeaters (`Item::Buffer(j)` is `reps[j]`).
    pub items: Vec<Item>,
}

/// The cell side of a repeater: sizes it and reports its pin.
pub trait Maker {
    /// The report of the repeater, or none when it cannot be made.
    fn make(&mut self, rep: &Rep) -> Option<Rpt>;
}

/// A segment the walk gave up: a repeater at the same place twice did not shrink the load.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stall {
    /// The driver resistance times the capacitance of the repeater pin, in ps.
    pub drive_slew: f64,
    /// The slew budget of the segment: the margined limit over the shape factor, in ps.
    pub budget: f64,
}

/// The tree has a buffer node. A net tree is made of loads, junctions and wires; the published
/// code stops on any other node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferInTree;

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
///
/// # Errors
///
/// [`BufferInTree`] when the tree has a buffer node.
pub fn repair(env: &Env, root: &Bn, maker: &mut dyn Maker) -> Result<Walked, BufferInTree> {
    let mut w = Walk {
        env,
        maker,
        reps: Vec::new(),
        stalls: Vec::new(),
    };
    let mut top = Vec::new();
    let up = w.node(root, &mut top)?;
    Ok(Walked {
        up,
        top,
        reps: w.reps,
        stalls: w.stalls,
    })
}

struct Walk<'a> {
    env: &'a Env,
    maker: &'a mut dyn Maker,
    reps: Vec<Rep>,
    stalls: Vec<Stall>,
}

/// The capacitance a cut of a wire is made at: the larger of the limit of the walk and that of the
/// repeaters (the limit of the walk alone under the test fault).
fn cap_cut(env: &Env) -> f64 {
    if env.faults.driver_cap_for_repeaters {
        env.max_cap
    } else {
        env.max_cap.max(env.rep_max_cap)
    }
}

/// The share of a split wire the repeater distance keeps (no margin under the test fault).
fn length_keep(env: &Env) -> f64 {
    if env.faults.no_length_margin {
        1.0
    } else {
        1.0 - LENGTH_MARGIN
    }
}

/// `c`, or its opposite under the test fault `flip`.
fn pick(c: bool, flip: bool) -> bool {
    if flip { !c } else { c }
}

/// A length from a float, cut at the unit as `metersToDbu` does; saturating, 0 for no number.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a length, cut as the source does"
)]
fn to_len(x: f64) -> i64 {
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
        margined(x, self.env.slew_margin_pct)
    }

    /// Makes a repeater in front of `items`; they become its input. On success the report.
    fn repeater(
        &mut self,
        reason: Reason,
        at: Point,
        loads: (f64, f64, f64),
        items: &mut Vec<Item>,
    ) -> Option<Rpt> {
        let rep = Rep {
            reason,
            at,
            target_load: loads.0,
            hint: loads.1,
            slew_room: loads.2,
            items: items.clone(),
        };
        let r = self.maker.make(&rep)?;
        items.clear();
        items.push(Item::Buffer(self.reps.len()));
        self.reps.push(rep);
        Some(r)
    }

    fn node(&mut self, n: &Bn, items: &mut Vec<Item>) -> Result<Up, BufferInTree> {
        match &n.kind {
            Kind::Load(k) => {
                items.push(Item::Load(*k));
                Ok(Up {
                    cap: n.cap,
                    fanout: n.fanout,
                    max_slew: n.max_load_slew,
                    wire_len: 0,
                })
            }
            Kind::Wire(below) => self.wire(n, below, items),
            Kind::Junction(a, b) => self.junction(n, a, b, items),
            Kind::Buffer(..) => Err(BufferInTree),
        }
    }

    /// `repairNetWire`: back up from the load to the driver, a repeater wherever the wire so
    /// far breaks the slew, capacitance or length limit.
    fn wire(&mut self, n: &Bn, below: &Bn, items: &mut Vec<Item>) -> Result<Up, BufferInTree> {
        let env = *self.env;
        let k = env.shape;
        let (rw, cw) = env.wire;
        let r_drvr = env.r_drvr.max(env.r_strongest);
        let r = self.node(below, items)?;
        let (mut max_slew, mut ref_cap, mut fanout) = (r.max_slew, r.cap, r.fanout);
        let mut ref_len = r.wire_len;
        let mut length = dist(n.at, below.at);
        let mut wire_len = ref_len + length;
        let mut to = below.at;
        let mut limit = self.margined(max_slew);
        // The load seen at the driver end of the wire, its Elmore slew, and the wire itself.
        let figures = |length: i64, ref_cap: f64| {
            #[allow(clippy::cast_precision_loss, reason = "a length")]
            let l = length as f64;
            let (r_w, c_w) = (l * rw, l * cw);
            let slew = r_drvr * (c_w + ref_cap) * k + wire_slew(r_w, c_w, ref_cap, k);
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
            if cw > 0.0 && env.max_cap > 0.0 && load_cap > env.max_cap {
                split = split.min(to_len((cap_cut(&env) - ref_cap) / cw).max(0));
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
                split as f64 * length_keep(&env)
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
                x: (f64::from(to.x) + d * (f64::from(n.at.x) - f64::from(to.x))) as i32,
                y: (f64::from(to.y) + d * (f64::from(n.at.y) - f64::from(to.y))) as i32,
            };
            let hint = buf_dist * cw + ref_cap;
            let room = limit - wire_slew(buf_dist * rw, buf_dist * cw, ref_cap, k);
            let Some(rpt) = self.repeater(Reason::Wire, at, (load_cap, hint, room), items) else {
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
        Ok(Up {
            cap: load_cap,
            fanout,
            max_slew: max_slew - wire_slew(r_w, c_w, ref_cap, k),
            wire_len,
        })
    }

    /// `repairNetJunc`: the joined branches against the slew, capacitance and length limits; a
    /// repeater goes in front of one branch. A branch whose repeater cannot be made keeps its
    /// loads but starts its wire length again, as in the published code.
    fn junction(
        &mut self,
        n: &Bn,
        a: &Bn,
        b: &Bn,
        items: &mut Vec<Item>,
    ) -> Result<Up, BufferInTree> {
        let env = *self.env;
        let (mut items_l, mut items_r) = (Vec::new(), Vec::new());
        let mut l = self.node(a, &mut items_l)?;
        let mut r = self.node(b, &mut items_r)?;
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
            if pick(slack_l < slack_r, env.faults.junction_other) {
                rep_l = true;
            } else {
                rep_r = true;
            }
            reason = Reason::LoadSlew;
        }
        if l.cap + r.cap > env.max_cap {
            // The branch with more capacitance.
            if pick(l.cap > r.cap, env.faults.junction_other) {
                rep_l = true;
            } else {
                rep_r = true;
            }
            reason = Reason::MaxCap;
        }
        if env.max_length > 0 && l.wire_len + r.wire_len > env.max_length {
            // The longer branch.
            if pick(l.wire_len > r.wire_len, env.faults.junction_other) {
                rep_l = true;
            } else {
                rep_r = true;
            }
            reason = Reason::MaxLength;
        }
        for (flag, up, its) in [(rep_l, &mut l, &mut items_l), (rep_r, &mut r, &mut items_r)] {
            if !flag {
                continue;
            }
            let room = self.margined(up.max_slew);
            let made = self.repeater(reason, n.at, (load_cap, up.cap, room), its);
            *up = match made {
                Some(x) => Up {
                    cap: x.cap,
                    fanout: x.fanout,
                    max_slew: x.max_slew,
                    wire_len: 0,
                },
                None => Up { wire_len: 0, ..*up },
            };
        }
        items.append(&mut items_l);
        items.append(&mut items_r);
        Ok(Up {
            cap: l.cap + r.cap,
            fanout: l.fanout + r.fanout,
            max_slew: l.max_slew.min(r.max_slew),
            wire_len: l.wire_len.max(r.wire_len),
        })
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
            rep_max_cap: 0.0,
            max_length: 0,
            slew_margin_pct: 0.0,
            faults: Faults::default(),
        }
    }

    fn run(env: &Env, root: &Bn) -> Walked {
        repair(env, root, &mut Fixed(PIN)).unwrap()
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
    fn the_slew_split_of_a_uniform_wire_is_the_root_of_the_quadratic_cut_at_the_unit() {
        // Limit 100.8 ps. a = 0.01 * 0.1 / 2 = 5e-4, b = 2 * 0.1 + 0.01 * 10 = 0.3,
        // c = 2 * 10 - 100.8 = -80.8: l = (-0.3 + sqrt(0.09 + 0.1616)) / 1e-3 = 201.6, cut to
        // 201 (not rounded to 202). The repeater is at 95 % of it from the load: 190.95 of 300,
        // so at x = 109.05 cut to 109, sized for 190.95 * 0.1 + 10 = 29.095 fF; the cell is first
        // chosen for the load of the whole segment, 10 + 30 = 40 fF.
        let t = wire(pt(0, 0), load(0, pt(300, 0), 10.0, 100.8));
        let w = run(&env(), &t);
        assert_eq!(w.reps.len(), 1);
        assert_eq!(w.reps[0].at, pt(109, 0));
        assert!((w.reps[0].hint - 29.095).abs() < 1e-9);
        assert!((w.reps[0].target_load - 40.0).abs() < 1e-9);
        assert_eq!(w.reps[0].reason, Reason::Wire);
        assert_eq!(w.reps[0].items, vec![Item::Load(0)]);
        assert_eq!(w.top, vec![Item::Buffer(0)]);
        // 109 left (300 - 190.95 cut), pin 1 fF: r_w 1.09, c_w 10.9. Reported cap 11.9; limit
        // 100 - 1.09 * (5.45 + 1).
        assert!((w.up.cap - 11.9).abs() < 1e-9);
        assert!((w.up.max_slew - (100.0 - 1.09 * 6.45)).abs() < 1e-9);
        assert_eq!(w.up.wire_len, 109);
    }

    #[test]
    fn the_shape_factor_is_on_the_wire_terms_of_the_split() {
        // k = 2: a = 1e-3, b = 0.2 + 0.01 * 10 * 2 = 0.4, c = -80: disc = 0.16 + 0.32 = 0.48.
        let mut e = env();
        e.shape = 2.0;
        let t = wire(pt(0, 0), load(0, pt(1000, 0), 10.0, 100.0));
        let w = run(&e, &t);
        // l = (-0.4 + sqrt(0.48)) / 2e-3 = 146.4, cut to 146; 95 % is 138.7 from the load.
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
    fn the_cap_split_of_a_weak_driver_keeps_the_limit_of_the_repeaters() {
        // A driver with a limit of 30 fF and repeaters with a limit of 100 fF, 0.125 fF per unit,
        // a 10 fF load 4000 units away. The first repeater drives (100 - 10) / 0.125 = 720 units
        // cut to 95 %, 684, so it sits at 3316; each next one drives (100 - 1) / 0.125 = 792,
        // cut to 752.4. The driver sees 304 units and one pin, 39 fF, over its 30: the last
        // repeater goes to the driver. With the limit of the driver for the repeaters as well
        // the first cut is 20 / 0.125 = 160 units and the wire gets 18 repeaters.
        let mut e = env();
        e.max_cap = 30.0;
        e.rep_max_cap = 100.0;
        e.r_drvr = 0.0;
        e.wire = (0.01, 0.125);
        let t = wire(pt(0, 0), load(0, pt(4000, 0), 10.0, 1e6));
        let pin = Rpt {
            cap: 1.0,
            fanout: 1.0,
            max_slew: 1e6,
        };
        let w = repair(&e, &t, &mut Fixed(pin)).unwrap();
        let xs: Vec<i32> = w.reps.iter().map(|r| r.at.x).collect();
        assert_eq!(xs, vec![3316, 2563, 1810, 1057, 304, 0]);
        assert!(w.reps.iter().all(|r| r.reason == Reason::Wire));
        assert_eq!(w.top, vec![Item::Buffer(5)]);
        // A repeater limit below the driver's changes nothing.
        e.rep_max_cap = 10.0;
        let w = repair(&e, &t, &mut Fixed(pin)).unwrap();
        assert_eq!(w.reps.len(), 18);
        assert_eq!(w.reps[0].at.x, 3848);
        // The fault cuts at the limit of the driver whatever the repeaters allow.
        e.rep_max_cap = 100.0;
        e.faults.driver_cap_for_repeaters = true;
        let w = repair(&e, &t, &mut Fixed(pin)).unwrap();
        assert_eq!(w.reps.len(), 18);
        assert_eq!(w.reps[0].at.x, 3848);
    }

    #[test]
    fn no_capacitance_limit_on_a_wire_means_no_capacitance_cut() {
        // A walk limit of 0 is no rule (the ports used up the limit): a wire that breaks its slew
        // is cut by the slew alone, whatever limit the repeaters have.
        let t = wire(pt(0, 0), load(0, pt(1000, 0), 10.0, 100.0));
        let mut e = env();
        e.max_cap = 0.0;
        e.rep_max_cap = 0.0;
        let none = run(&e, &t);
        assert!(none.reps.len() > 1);
        e.rep_max_cap = 100.0;
        let with = run(&e, &t);
        let xs = |w: &Walked| w.reps.iter().map(|r| r.at.x).collect::<Vec<_>>();
        assert_eq!(xs(&with), xs(&none));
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
        let w = repair(&env(), &t, &mut m).unwrap();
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
        let w = repair(&env(), &t, &mut No).unwrap();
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

    /// A repeater that cannot be made.
    struct Never;

    impl Maker for Never {
        fn make(&mut self, _: &Rep) -> Option<Rpt> {
            None
        }
    }

    #[test]
    fn a_cap_split_is_cut_at_the_unit() {
        // (30.45 - 10) / 0.125 = 163.6, cut to 163 (not 164): 95 % is 154.85 from the load, at
        // x = 200 - 154.85 = 45.15 cut to 45, sized for 154.85 * 0.125 + 10 fF.
        let mut e = env();
        e.max_cap = 30.45;
        e.r_drvr = 0.0;
        e.wire = (0.01, 0.125);
        let t = wire(pt(0, 0), load(0, pt(200, 0), 10.0, 1e6));
        let w = run(&e, &t);
        assert_eq!(w.reps[0].at, pt(45, 0));
        assert!((w.reps[0].hint - (154.85 * 0.125 + 10.0)).abs() < 1e-9);
    }

    #[test]
    fn the_cap_and_slew_splits_together_take_the_shorter() {
        // Wire 300 at 0.125 fF per unit, load 10 fF: 47.5 fF. The slew allows 174 units
        // (a = 6.25e-4, b = 0.35, c = -80), the cap 120 at 25 fF and 240 at 40 fF.
        let mut e = env();
        e.wire = (0.01, 0.125);
        e.max_cap = 25.0;
        let t = wire(pt(0, 0), load(0, pt(300, 0), 10.0, 100.0));
        let w = run(&e, &t);
        // 120 * 0.95 = 114 from the load.
        assert_eq!(w.reps[0].at, pt(186, 0));
        assert!((w.reps[0].hint - 24.25).abs() < 1e-9);
        e.max_cap = 40.0;
        let w = run(&e, &t);
        // 174 * 0.95 = 165.3 from the load: x = 134.7 cut to 134.
        assert_eq!(w.reps[0].at, pt(134, 0));
    }

    #[test]
    fn no_wire_capacitance_skips_the_cap_split() {
        // The limit is below the load, but a wire with no capacitance is never split for it.
        let mut e = env();
        e.wire = (0.01, 0.0);
        e.max_cap = 5.0;
        e.r_drvr = 0.5;
        let t = wire(pt(0, 0), load(0, pt(300, 0), 10.0, 100.0));
        assert_eq!(run(&e, &t).reps.len(), 0);
    }

    #[test]
    fn a_junction_slews_with_the_driver_resistance_alone() {
        // Driver of resistance 0: the junction sees no slew, whatever the strongest buffer is (only
        // a wire clips the resistance up to it).
        let mut e = quiet();
        e.r_drvr = 0.0;
        e.r_strongest = 100.0;
        let t = junction(load(0, pt(0, 0), 10.0, 50.0), load(1, pt(0, 0), 12.0, 20.0));
        assert_eq!(run(&e, &t).reps.len(), 0);
        // With a driver of resistance 1 the same junction needs one.
        e.r_drvr = 1.0;
        assert_eq!(run(&e, &t).reps.len(), 1);
    }

    #[test]
    fn the_slew_picks_one_branch_and_the_cap_the_other() {
        // Caps 6 and 10, limits 12 and 100: the slew (16 ps > 12) isolates the left branch, the
        // cap (16 fF > 15) the right one. The reason is the last rule's.
        let mut e = quiet();
        e.max_cap = 15.0;
        let t = two(6.0, 12.0, 10.0, 100.0, 0, 0);
        let w = run(&e, &t);
        assert_eq!(w.reps.len(), 2);
        assert_eq!(w.reps[0].items, vec![Item::Load(0)]);
        assert_eq!(w.reps[1].items, vec![Item::Load(1)]);
        assert!(w.reps.iter().all(|r| r.reason == Reason::MaxCap));
        assert_eq!(w.top, vec![Item::Buffer(0), Item::Buffer(1)]);
        // The cell is first chosen for the joined capacitance; the sizing is for the branch.
        assert!((w.reps[0].target_load - 16.0).abs() < 1e-9);
        assert!((w.reps[0].hint - 6.0).abs() < 1e-9);
        assert!((w.reps[1].hint - 10.0).abs() < 1e-9);
    }

    #[test]
    fn equal_branches_give_the_right_one_the_repeater() {
        // Equal slack: caps 10 and 10, limits 12 and 12 (slack 2 and 2, joined 20 > 12).
        let t = two(10.0, 12.0, 10.0, 12.0, 0, 0);
        let w = run(&quiet(), &t);
        assert_eq!(w.reps.len(), 1);
        assert_eq!(w.reps[0].items, vec![Item::Load(1)]);
        // Equal caps against the cap limit.
        let mut e = quiet();
        e.max_cap = 15.0;
        let t = two(10.0, 1e6, 10.0, 1e6, 0, 0);
        assert_eq!(run(&e, &t).reps[0].items, vec![Item::Load(1)]);
        // Equal lengths against the length limit.
        let mut e = quiet();
        e.max_length = 50;
        let t = two(1.0, 1e6, 1.0, 1e6, 30, 30);
        assert_eq!(run(&e, &t).reps[0].items, vec![Item::Load(1)]);
    }

    #[test]
    fn a_junction_repeater_that_cannot_be_made_still_starts_the_length_again() {
        let mut e = quiet();
        e.max_length = 60;
        let t = two(1.0, 1e6, 1.0, 1e6, 50, 30);
        let w = repair(&e, &t, &mut Never).unwrap();
        assert_eq!(w.reps.len(), 0);
        assert_eq!(w.top, vec![Item::Load(0), Item::Load(1)]);
        // The longer branch counts as 0 now; the other one stays 30. Caps are as they were.
        assert_eq!(w.up.wire_len, 30);
        assert!((w.up.cap - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_buffer_node_is_an_error() {
        let below = load(0, pt(10, 0), 1.0, 100.0);
        let t = node(Kind::Buffer(0, below), pt(0, 0), 0.0, 0.0);
        assert_eq!(repair(&env(), &t, &mut Fixed(PIN)), Err(BufferInTree));
        // Also below a wire.
        let below = load(0, pt(10, 0), 1.0, 100.0);
        let t = wire(pt(0, 0), node(Kind::Buffer(0, below), pt(10, 0), 0.0, 0.0));
        assert_eq!(repair(&env(), &t, &mut Fixed(PIN)), Err(BufferInTree));
    }
}
