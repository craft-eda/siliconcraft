//! The buffering of one net of the published resizer \[@openroad-rsz-setup-code\]
//! (`Rebuffer::rebufferPin`, `Rebuffer.cc`, `BufferedNet.cc`), on plain data.
//!
//! A [`Bn`] is a node of the buffered net: a load, a junction, a wire or a buffer, with the
//! capacitance, the slack, the area and the transition limit of the tree below it. The steps of
//! [`Net::rebuffer`], as in `rebufferPin`:
//!
//! 1. the tree of the net: a Prim-Dijkstra tree of weight 0.3 (a tree that has two edges with
//!    crossing boxes is replaced by a FLUTE tree of accuracy 3), made a net by [`from_tree`];
//! 2. three passes of the timing search ([`Net::timing_pass`]): bottom up, each node keeps a
//!    list of options ordered by capacitance with rising slack; a wire node adds the wire, steps
//!    buffers along a long wire at the spacing of the buffer size, and offers each buffer size at
//!    the node (`insertBufferOptions`); a junction joins the lists of its two branches and may
//!    rewrite the topology (`attemptTopologyRewrite`); the option with the best slack at the driver
//!    pin wins;
//! 3. five passes of the area recovery ([`Net::recover`]): the same tree walked bottom up with the
//!    options ordered by area, the slack of a node kept above a threshold that goes from the
//!    slack of the node to the target of the tree as the pass number grows.
//!
//! Delays are fixed point in fs ([`Fd`], as `FixedDelay`), the wire delay is the Elmore delay of
//! the wire, the delay of a buffer is its gate delay at the target slew and the lumped load, and
//! the delay of the driver is read through [`Env::drvr`], the arc of the path pin at the load of
//! the option. Serial, one net per call: the work is the options of the net, the memory the
//! options alive in one pass.

#![allow(
    clippy::many_single_char_names,
    clippy::items_after_statements,
    reason = "the names and the nesting of the published source"
)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use sc_core::geom::Point;

use super::elmore::{wire_rc, wire_slew};

/// A delay in fs.
pub type Fd = i64;

/// 100 s in fs (`FixedDelay::INF`).
pub const INF: Fd = 100_000_000_000_000_000;

/// The slew margin and the capacitance margin of the buffer limits (`slew_margin_`,
/// `cap_margin_`) in percent.
pub const MARGIN_PCT: f64 = 20.0;

/// The share of the delay of the driver and of the critical path that the area recovery may give
/// back (`relaxation_factor_`).
pub const RELAXATION: f64 = 0.01;

/// A delay in ps as fixed point, truncated as `FixedDelay` does.
#[must_use]
pub fn fd(ps: f64) -> Fd {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "fixed point, as the source"
    )]
    let v = (ps * 1000.0) as i64;
    v.clamp(-INF, INF)
}

/// A fixed point delay in ps.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "a delay in fs")]
pub fn ps(f: Fd) -> f64 {
    f as f64 / 1000.0
}

/// `a` and `b` are equal within a relative 1e-6 (`fuzzyEqual`).
#[must_use]
pub fn fuzzy_eq(a: f64, b: f64) -> bool {
    if a == b {
        return true;
    }
    if a == 0.0 || b == 0.0 {
        return (a - b).abs() < 1e-15;
    }
    (a - b).abs() < 1e-6 * a.abs().max(b.abs())
}

/// `fuzzyLess`.
#[must_use]
pub fn fuzzy_less(a: f64, b: f64) -> bool {
    a < b && !fuzzy_eq(a, b)
}

/// `fuzzyLessEqual`.
#[must_use]
pub fn fuzzy_le(a: f64, b: f64) -> bool {
    a < b || fuzzy_eq(a, b)
}

/// `fuzzyGreaterEqual`.
#[must_use]
pub fn fuzzy_ge(a: f64, b: f64) -> bool {
    a > b || fuzzy_eq(a, b)
}

/// The edges a slack belongs to (`RiseFallBoth`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rfs {
    /// No constraint: the slack is [`INF`].
    None,
    /// The rising edge.
    Rise,
    /// The falling edge.
    Fall,
    /// Both.
    Both,
}

impl Rfs {
    /// The set of two sets (`combinedTransition`).
    #[must_use]
    pub fn join(a: Rfs, b: Rfs) -> Rfs {
        if a == b {
            a
        } else if a == Rfs::None {
            b
        } else if b == Rfs::None {
            a
        } else {
            Rfs::Both
        }
    }

    /// The edges of the set (0 rise, 1 fall).
    #[must_use]
    pub fn edges(self) -> &'static [usize] {
        match self {
            Rfs::None => &[],
            Rfs::Rise => &[0],
            Rfs::Fall => &[1],
            Rfs::Both => &[0, 1],
        }
    }
}

/// What a node is.
#[derive(Clone, Debug)]
pub enum Kind {
    /// The load `k` of the net.
    Load(usize),
    /// Two branches.
    Junction(Rc<Bn>, Rc<Bn>),
    /// A wire from the place of the node to the place of the node below.
    Wire(Rc<Bn>),
    /// The buffer `size` (an index of [`Env::sizes`]) driving the node below.
    Buffer(usize, Rc<Bn>),
}

/// A node of a buffered net.
#[derive(Debug)]
pub struct Bn {
    /// The kind.
    pub kind: Kind,
    /// The place.
    pub at: Point,
    /// The capacitance seen from above in fF.
    pub cap: f64,
    /// The fanout load below.
    pub fanout: f64,
    /// The smallest slew limit of the loads below, less the slew the wires add, in ps.
    pub max_load_slew: f64,
    /// The area of the buffers below in um2.
    pub area: f64,
    /// The slack in fs: the required time of the loads less the arrival at the driver, less the
    /// delay of the tree below.
    pub slack: Fd,
    /// The edges of the worst load below.
    pub rfs: Rfs,
    /// The delay of the wire or buffer of the node.
    pub delay: Fd,
    /// The delay from the driver to the node, set by the area recovery.
    pub arrival: Cell<Fd>,
    /// The number of buffers below, and in the node.
    pub buffers: u32,
}

/// What a node reads of the node below.
pub(super) fn dist(a: Point, b: Point) -> i64 {
    (i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()
}

impl Bn {
    /// The metrics of the node (`BufferedNet::Metrics`).
    fn fits(&self, m: &Metrics) -> bool {
        self.slack >= m.slack
            && fuzzy_le(self.cap, m.cap)
            && fuzzy_ge(self.max_load_slew, m.max_load_slew)
            && fuzzy_le(self.fanout, m.fanout)
    }

    fn metrics(&self) -> Metrics {
        Metrics {
            slack: self.slack,
            cap: self.cap,
            max_load_slew: self.max_load_slew,
            fanout: self.fanout,
        }
    }

    /// The length of a wire node.
    fn len(&self) -> i64 {
        match &self.kind {
            Kind::Wire(r) => dist(self.at, r.at),
            _ => 0,
        }
    }

    /// The buffers of the tree below and in the node, in the order of the export: a buffer
    /// after the buffers below it, the first branch before the second.
    pub fn collect(&self, out: &mut Vec<BufferOut>, loads: &mut Vec<Item>) {
        match &self.kind {
            Kind::Load(k) => loads.push(Item::Load(*k)),
            Kind::Wire(r) => r.collect(out, loads),
            Kind::Junction(a, b) => {
                a.collect(out, loads);
                b.collect(out, loads);
            }
            Kind::Buffer(size, r) => {
                let mut below = Vec::new();
                r.collect(out, &mut below);
                if below.is_empty() {
                    return;
                }
                let j = out.len();
                out.push(BufferOut {
                    size: *size,
                    at: self.at,
                    items: below,
                });
                loads.push(Item::Buffer(j));
            }
        }
    }
}

/// What a buffer of the export drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// The load `k`.
    Load(usize),
    /// The input of the buffer `j` of the export.
    Buffer(usize),
}

/// A buffer of the result: its size, its place and what it drives.
#[derive(Clone, Debug)]
pub struct BufferOut {
    /// The index in [`Env::sizes`].
    pub size: usize,
    /// The place.
    pub at: Point,
    /// What it drives.
    pub items: Vec<Item>,
}

/// The figures a node must keep for an option to stand for another (`BufferedNet::Metrics`).
#[derive(Clone, Copy, Debug)]
struct Metrics {
    slack: Fd,
    cap: f64,
    max_load_slew: f64,
    fanout: f64,
}

/// A load of the net.
#[derive(Clone, Copy, Debug)]
pub struct LoadIn {
    /// Where the pin is.
    pub at: Point,
    /// The input capacitance in fF.
    pub cap: f64,
    /// The `fanout_load`.
    pub fanout: f64,
    /// The transition limit of the pin in ps.
    pub max_slew: f64,
    /// The slack in ps at the driver pin (the required time of the load less the arrival at the
    /// driver output pin) with its edge; `None` for no constraint.
    pub slack: Option<(f64, usize)>,
}

/// A buffer size (`Rebuffer::BufferSize`).
#[derive(Clone, Debug)]
pub struct Size {
    /// An id the caller maps back to its cell.
    pub id: usize,
    /// The input capacitance in fF.
    pub cap: f64,
    /// The `fanout_load` of the input pin.
    pub fanout: f64,
    /// The transition limit of the input pin in ps.
    pub max_slew: f64,
    /// The area in um2.
    pub area: f64,
    /// The intrinsic delay of the output.
    pub intrinsic: Fd,
    /// The capacitance limit less the margin, and the load the output slew limit implies.
    pub max_cap: f64,
    /// The drive resistance in kOhm.
    pub drive_res: f64,
    /// The long-wire asymptotics.
    pub asym: Asym,
}

/// The asymptotics of a buffer on a long wire (`Asymptotics`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Asym {
    /// The distance between buffers in dbu.
    pub spacing: f64,
    /// The delay per dbu in ps.
    pub delay_per_dbu: f64,
    /// The delay per fF of load in ps.
    pub delay_per_ff: f64,
    /// The input capacitance in fF.
    pub input_cap: f64,
}

/// The delay of the arc of the path pin of the driver at the lumped load `cap` for the edge `rf`:
/// the delay, the correction in ps (the delay the timer has at the net now less the delay at the
/// load) and the slew.
#[derive(Clone, Copy, Debug)]
pub struct Drv {
    /// The delay of the driver at the load in ps.
    pub delay: f64,
    /// The correction in ps.
    pub correction: f64,
    /// The slew at the driver output in ps.
    pub slew: f64,
}

/// What the search reads outside the tree.
pub struct Env<'a> {
    /// The buffer sizes, by input capacitance and then by id.
    pub sizes: Vec<Size>,
    /// The wire resistance in kOhm and the capacitance in fF per dbu.
    pub wire: (f64, f64),
    /// The shape factor of the slew of a wire (`slew_shape_factor_`).
    pub shape: f64,
    /// The fanout limit of the driver.
    pub fanout_limit: f64,
    /// The slew limit of the driver pin less the margin, in ps.
    pub drvr_slew_limit: f64,
    /// The drive resistance of the driver in kOhm.
    pub drvr_res: f64,
    /// The topology rewrite is allowed (the parasitics are those of the placement).
    pub rewrite: bool,
    /// The gate delay of the size at the lumped load, per output edge, in ps.
    pub buf_delay: &'a dyn Fn(usize, usize, f64) -> f64,
    /// The driver, per output edge, at the lumped load.
    pub drvr: &'a dyn Fn(usize, f64) -> Drv,
}

/// A failure of the search: the area recovery could not keep an option that meets its envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreproducible;

type Opts = Vec<Rc<Bn>>;

/// The state of one search (`setPin`): the high water mark of the load the driver slew was met
/// at, and the memos of the gate delays.
pub struct Net<'a> {
    env: &'a Env<'a>,
    water: Cell<f64>,
    bd: RefCell<BTreeMap<(usize, usize, u64), Fd>>,
    dr: RefCell<BTreeMap<(usize, u64), Drv>>,
}

fn strip_wire(mut p: Rc<Bn>) -> Rc<Bn> {
    while let Kind::Wire(r) = &p.kind {
        let r = Rc::clone(r);
        p = r;
    }
    p
}

fn strip_wire_buf(mut p: Rc<Bn>) -> Rc<Bn> {
    loop {
        let next = match &p.kind {
            Kind::Wire(r) | Kind::Buffer(_, r) => Rc::clone(r),
            _ => return p,
        };
        p = next;
    }
}

fn middle(a: i64, b: i64, c: i64) -> i64 {
    let (a, b) = if b < a { (b, a) } else { (a, b) };
    if c > b {
        b
    } else if c > a {
        c
    } else {
        a
    }
}

impl<'a> Net<'a> {
    /// A search over `env`.
    #[must_use]
    pub fn new(env: &'a Env<'a>) -> Self {
        Net {
            env,
            water: Cell::new(0.0),
            bd: RefCell::new(BTreeMap::new()),
            dr: RefCell::new(BTreeMap::new()),
        }
    }

    fn margined(x: f64) -> f64 {
        super::elmore::margined(x, MARGIN_PCT)
    }

    fn drv(&self, rf: usize, cap: f64) -> Drv {
        *self
            .dr
            .borrow_mut()
            .entry((rf, cap.to_bits()))
            .or_insert_with(|| (self.env.drvr)(rf, cap))
    }

    /// The delay of the driver, its correction and its slew for the edges `rfs` at the load of
    /// `n` (`drvrPinTiming`).
    fn drvr_timing(&self, n: &Bn) -> (f64, Fd, f64) {
        if n.rfs == Rfs::None {
            return (0.0, 0, 0.0);
        }
        let (mut delay, mut corr, mut slew) = (0.0_f64, f64::INFINITY, 0.0_f64);
        for &rf in n.rfs.edges() {
            let d = self.drv(rf, n.cap);
            delay = delay.max(d.delay);
            corr = corr.min(d.correction);
            slew = slew.max(d.slew);
        }
        (delay, fd(corr), slew)
    }

    /// The slack at the driver pin of the tree (`slackAtDriverPin`).
    fn slack_at_driver(&self, n: &Bn) -> Fd {
        n.slack + self.drvr_timing(n).1
    }

    fn buffer_delay(&self, size: usize, rfs: Rfs, load: f64) -> Fd {
        let mut d: Fd = 0;
        for &rf in rfs.edges() {
            let v = *self
                .bd
                .borrow_mut()
                .entry((size, rf, load.to_bits()))
                .or_insert_with(|| fd((self.env.buf_delay)(size, rf, load)));
            d = d.max(v);
        }
        d
    }

    fn can_drive(&self, size: usize, n: &Bn, extra: i64) -> bool {
        let (r, c) = self.env.wire;
        #[allow(clippy::cast_precision_loss, reason = "a length in dbu")]
        let l = extra as f64;
        let seg_cap = l * c;
        let seg_res = l * r;
        let s = &self.env.sizes[size];
        let slew = s.drive_res * (n.cap + seg_cap) + seg_cap * seg_res * self.env.shape / 2.0;
        slew <= Self::margined(n.max_load_slew) && n.cap + seg_cap <= s.max_cap
    }

    fn load_slew_ok(&self, n: &Bn) -> bool {
        self.env.drvr_res * n.cap <= Self::margined(n.max_load_slew)
    }

    fn wire(&self, p: &Rc<Bn>, end: Point) -> Rc<Bn> {
        let (r, c) = self.env.wire;
        let len = dist(end, p.at);
        #[allow(clippy::cast_precision_loss, reason = "a length in dbu")]
        let l = len as f64;
        let wcap = l * c;
        let wres = l * r;
        let delay = fd(wire_rc(wres, wcap, p.cap));
        Rc::new(Bn {
            kind: Kind::Wire(Rc::clone(p)),
            at: end,
            cap: p.cap + wcap,
            fanout: p.fanout,
            max_load_slew: p.max_load_slew - wire_slew(wres, wcap, p.cap, self.env.shape),
            area: p.area,
            slack: p.slack - delay,
            rfs: p.rfs,
            delay,
            arrival: Cell::new(0),
            buffers: p.buffers,
        })
    }

    fn junction(a: &Rc<Bn>, b: &Rc<Bn>, at: Point) -> Rc<Bn> {
        Rc::new(Bn {
            kind: Kind::Junction(Rc::clone(a), Rc::clone(b)),
            at,
            cap: a.cap + b.cap,
            fanout: a.fanout + b.fanout,
            max_load_slew: a.max_load_slew.min(b.max_load_slew),
            area: a.area + b.area,
            slack: a.slack.min(b.slack),
            rfs: Rfs::join(a.rfs, b.rfs),
            delay: 0,
            arrival: Cell::new(0),
            buffers: a.buffers + b.buffers,
        })
    }

    fn buffer(&self, size: usize, below: &Rc<Bn>, at: Point, slack: Fd, delay: Fd) -> Rc<Bn> {
        let s = &self.env.sizes[size];
        Rc::new(Bn {
            kind: Kind::Buffer(size, Rc::clone(below)),
            at,
            cap: s.cap,
            fanout: s.fanout,
            max_load_slew: s.max_slew,
            area: below.area + s.area,
            slack,
            rfs: below.rfs,
            delay,
            arrival: Cell::new(0),
            buffers: below.buffers + 1,
        })
    }

    /// The slack of an option at the driver pin, or none when it breaks the slew limits of the
    /// driver (`evaluateOption`).
    fn evaluate(&self, o: &Bn) -> Option<Fd> {
        let (_, corr, slew) = self.drvr_timing(o);
        let slack = o.slack + corr;
        if !self.load_slew_ok(o) {
            return None;
        }
        if slew > self.env.drvr_slew_limit && o.cap > self.water.get() {
            return None;
        }
        self.water.set(self.water.get().max(o.cap));
        Some(slack)
    }

    /// The options of a node with a buffer of each size at its place (`insertBufferOptions`).
    /// With `area` the options are kept by area under the slack `thr`, and `exemplar` is the node
    /// of the tree that is recovered. `Ok(false)` when no option meets the envelope and the
    /// search is not strict.
    fn insert_options(
        &self,
        opts: &mut Opts,
        next_wl: i64,
        area: Option<(Fd, &Bn)>,
        strict: bool,
    ) -> Result<bool, Unreproducible> {
        if opts.is_empty() {
            return Ok(true);
        }
        let strong = self.env.sizes.len() - 1;
        let env_m = area.map(|(thr, ex)| {
            let mut m = ex.metrics();
            m.slack = thr;
            m
        });
        let thr = area.map_or(0, |a| a.0);
        let mut satisfied = area.is_none();
        let (mut best_area, mut best_slack) = (f64::INFINITY, -INF);
        let mut out: Opts = Vec::with_capacity(opts.len() * 2);
        let mut i = 0;
        let pass = |i: &mut usize,
                    th: f64,
                    out: &mut Opts,
                    best_area: &mut f64,
                    best_slack: &mut Fd,
                    satisfied: &mut bool| {
            while *i < opts.len() && opts[*i].cap <= th {
                let o = &opts[*i];
                let mut keep = if area.is_some() {
                    fuzzy_less(o.area, *best_area) && o.slack >= thr
                } else {
                    o.slack > *best_slack
                };
                if !self.can_drive(strong, o, next_wl) {
                    keep = false;
                }
                if keep {
                    out.push(Rc::clone(o));
                    if !*satisfied && env_m.as_ref().is_some_and(|m| o.fits(m)) {
                        *satisfied = true;
                    }
                    *best_slack = o.slack;
                    *best_area = o.area;
                }
                *i += 1;
            }
        };
        for (si, s) in self.env.sizes.iter().enumerate() {
            pass(
                &mut i,
                s.cap,
                &mut out,
                &mut best_area,
                &mut best_slack,
                &mut satisfied,
            );
            let mut pick: Option<(Rc<Bn>, Fd)> = None;
            let start = if out.is_empty() && i == opts.len() && i > 0 {
                i - 1
            } else {
                i
            };
            for o in &opts[start..] {
                let first = if area.is_some() {
                    o.slack - s.intrinsic >= thr && fuzzy_less(o.area + s.area, best_area)
                } else {
                    o.slack - s.intrinsic > best_slack
                };
                if first && self.can_drive(si, o, 0) {
                    let bd = self.buffer_delay(si, o.rfs, o.cap);
                    let slack = o.slack - bd;
                    if if area.is_some() {
                        slack >= thr
                    } else {
                        slack > best_slack
                    } {
                        pick = Some((Rc::clone(o), bd));
                        best_slack = slack;
                        best_area = o.area + s.area;
                    }
                }
            }
            if let Some((o, bd)) = pick {
                let z = self.buffer(si, &o, o.at, best_slack, bd);
                if !satisfied && env_m.as_ref().is_some_and(|m| z.fits(m)) {
                    satisfied = true;
                }
                out.push(z);
            }
        }
        pass(
            &mut i,
            f64::INFINITY,
            &mut out,
            &mut best_area,
            &mut best_slack,
            &mut satisfied,
        );
        if !satisfied && !self.assure(opts, &mut out, area, env_m, strict)? {
            return Ok(false);
        }
        *opts = out;
        Ok(true)
    }

    /// The fixup of the area recovery when no option kept met the envelope (the end of
    /// `insertBufferOptions`): the least-area buffer of the cell the node has, else the first
    /// option below that fits. `Ok(false)` when none does and the search is not strict.
    fn assure(
        &self,
        opts: &mut Opts,
        out: &mut Opts,
        area: Option<(Fd, &Bn)>,
        env_m: Option<Metrics>,
        strict: bool,
    ) -> Result<bool, Unreproducible> {
        let thr = area.map_or(0, |a| a.0);
        let mut satisfied = false;
        let (m, ex) = (
            env_m.unwrap_or(Metrics {
                slack: 0,
                cap: 0.0,
                max_load_slew: 0.0,
                fanout: 0.0,
            }),
            area.map(|a| a.1),
        );
        if let Some(Kind::Buffer(size, _)) = ex.map(|e| &e.kind) {
            let size = *size;
            let mut best_a = f64::INFINITY;
            let mut best: Option<Rc<Bn>> = None;
            for o in opts.iter() {
                if o.area >= best_a {
                    continue;
                }
                let bd = self.buffer_delay(size, o.rfs, o.cap);
                if self.can_drive(size, o, 0) && o.slack - bd >= thr {
                    let z = self.buffer(size, o, o.at, o.slack - bd, bd);
                    if z.fits(&m) {
                        best_a = o.area;
                        best = Some(z);
                    }
                }
            }
            if let Some(z) = best {
                insert_by_cap(out, z);
                satisfied = true;
            }
        } else {
            for o in opts.iter() {
                if o.fits(&m) {
                    insert_by_cap(out, Rc::clone(o));
                    satisfied = true;
                    break;
                }
            }
        }
        if !satisfied {
            if !strict {
                opts.clear();
                return Ok(false);
            }
            return Err(Unreproducible);
        }
        Ok(true)
    }

    /// The topology rewrite at a junction (`attemptTopologyRewrite`): when the critical branch is
    /// itself a junction and a buffer sits on another branch, the two side branches move behind
    /// one buffer of the smallest size that keeps the critical branch critical.
    fn rewrite(&self, node: &Bn, left: &Rc<Bn>, right: &Rc<Bn>, best_cap: f64) -> Option<Rc<Bn>> {
        let junc_slack = left.slack.min(right.slack);
        let (crit1, aux1) = if left.slack < right.slack {
            (strip_wire(Rc::clone(left)), strip_wire(Rc::clone(right)))
        } else {
            (strip_wire(Rc::clone(right)), strip_wire(Rc::clone(left)))
        };
        let Kind::Junction(c2, a2) = &crit1.kind else {
            return None;
        };
        let (mut crit2, mut aux2) = (Rc::clone(c2), Rc::clone(a2));
        if crit2.slack > aux2.slack {
            std::mem::swap(&mut crit2, &mut aux2);
        }
        let aux2 = strip_wire(aux2);
        let is_buf = |n: &Rc<Bn>| matches!(n.kind, Kind::Buffer(..));
        if !(is_buf(&aux1) || is_buf(&aux2)) {
            return None;
        }
        let aux1 = strip_wire_buf(aux1);
        let aux2 = strip_wire_buf(aux2);
        let crit2 = strip_wire_buf(crit2);
        let jp = Point {
            x: i32::try_from(middle(
                i64::from(aux1.at.x),
                i64::from(aux2.at.x),
                i64::from(crit2.at.x),
            ))
            .unwrap_or(0),
            y: i32::try_from(middle(
                i64::from(aux1.at.y),
                i64::from(aux2.at.y),
                i64::from(crit2.at.y),
            ))
            .unwrap_or(0),
        };
        let in1 = self.wire(&aux1, jp);
        let in2 = self.wire(&aux2, jp);
        let j = Self::junction(&in1, &in2, jp);
        let junc1 = self.wire(&j, node.at);
        let in3 = self.wire(&crit2, node.at);
        for (si, s) in self.env.sizes.iter().enumerate() {
            if fuzzy_ge(s.cap + in3.cap, best_cap)
                || fuzzy_ge(s.cap + in3.cap, left.cap + right.cap)
                || junc1.slack - s.intrinsic < junc_slack
            {
                break;
            }
            let bd = self.buffer_delay(si, junc1.rfs, junc1.cap);
            let bs = junc1.slack - bd;
            if bs >= junc_slack && self.can_drive(si, &junc1, 0) {
                let b = self.buffer(si, &junc1, node.at, bs, bd);
                return Some(Self::junction(&b, &in3, node.at));
            }
        }
        None
    }

    /// The options of the timing search below `node` (`bufferForTimingTopK`).
    fn timing_opts(&self, node: &Rc<Bn>) -> Opts {
        match &node.kind {
            Kind::Load(_) => vec![Rc::clone(node)],
            Kind::Wire(below) | Kind::Buffer(_, below) => self.wire_options(node, below),
            Kind::Junction(a, b) => self.junction_options(node, a, b),
        }
    }

    /// The options at a wire or a buffer of the tree: the options below with the wire added, the
    /// buffers stepped along a long wire, and a buffer of each size at the node.
    fn wire_options(&self, node: &Rc<Bn>, below: &Rc<Bn>) -> Opts {
        let env = self.env;
        let c = env.wire.1;
        let strong = env.sizes.len() - 1;
        let below = strip_wire_buf(Rc::clone(below));
        let target = node.at;
        let opts = self.timing_opts(&below);
        let seg = dist(target, below.at);
        let mut wired: Opts = Vec::with_capacity(opts.len());
        for o in &opts {
            if self.can_drive(strong, o, seg) {
                wired.push(self.wire(o, target));
            }
        }
        for (si, s) in env.sizes.iter().enumerate() {
            let a = s.asym;
            let target_load = a.input_cap + a.spacing * c;
            let mut best = f64::NEG_INFINITY;
            let mut head: Option<Rc<Bn>> = None;
            for o in &opts {
                let appraisal = ps(o.slack) - a.delay_per_ff * o.cap;
                if appraisal > best && o.cap < target_load {
                    head = Some(Rc::clone(o));
                    best = appraisal;
                }
            }
            let Some(head) = head else { continue };
            if c <= 0.0 {
                continue;
            }
            if let Some(h) = self.step_buffers(si, head, target, target_load) {
                let pos = wired.iter().position(|o| o.cap >= h.cap);
                match pos {
                    Some(p) => wired.insert(p, h),
                    None => wired.push(h),
                }
            }
        }
        let _ = self.insert_options(&mut wired, 0, None, true);
        wired
    }

    /// Steps buffers of size `si` from `head` towards `target`, one every `target_load` of
    /// capacitance of wire, and the wire from the last one to `target`; none when no buffer was
    /// put or the last wire is too long for the strongest size.
    fn step_buffers(
        &self,
        si: usize,
        mut head: Rc<Bn>,
        target: Point,
        target_load: f64,
    ) -> Option<Rc<Bn>> {
        let c = self.env.wire.1;
        let strong = self.env.sizes.len() - 1;
        let mut inserted = false;
        loop {
            let remaining = dist(target, head.at);
            #[allow(clippy::cast_possible_truncation, reason = "dbu")]
            let step = ((target_load - head.cap) / c).round() as i64;
            if step >= remaining {
                break;
            }
            let mut dx = i64::from(target.x) - i64::from(head.at.x);
            let mut dy = i64::from(target.y) - i64::from(head.at.y);
            if dx.abs() + dy.abs() >= step {
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    reason = "dbu"
                )]
                let ratio = dx.abs() as f32 / (dx.abs() + dy.abs()) as f32;
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let dxa = ((ratio * step as f32) as i64).min(step);
                let dya = step - dxa;
                dx = if dx > 0 { dxa } else { -dxa };
                dy = if dy > 0 { dya } else { -dya };
            }
            let next = Point {
                x: i32::try_from(i64::from(head.at.x) + dx).unwrap_or(head.at.x),
                y: i32::try_from(i64::from(head.at.y) + dy).unwrap_or(head.at.y),
            };
            let wh = self.wire(&head, next);
            let bd = self.buffer_delay(si, wh.rfs, wh.cap);
            if !self.can_drive(si, &wh, 0) {
                inserted = false;
                break;
            }
            let b = self.buffer(si, &wh, next, wh.slack - bd, bd);
            head = b;
            inserted = true;
        }
        if inserted && self.can_drive(strong, &head, dist(target, head.at)) {
            return Some(self.wire(&head, target));
        }
        None
    }

    /// The options at a junction: the two lists joined from the largest capacitance down, with the
    /// topology rewrite where it applies.
    fn junction_options(&self, node: &Rc<Bn>, a: &Rc<Bn>, b: &Rc<Bn>) -> Opts {
        let env = self.env;
        let l: Opts = self.timing_opts(a).into_iter().rev().collect();
        let rr: Opts = self.timing_opts(b).into_iter().rev().collect();
        let mut opts: Opts = Vec::new();
        let mut best_cap = f64::INFINITY;
        let (mut li, mut ri) = (0_usize, 0_usize);
        while li < l.len() && ri < rr.len() {
            while li + 1 < l.len() && l[li + 1].slack >= rr[ri].slack {
                li += 1;
            }
            while ri + 1 < rr.len() && rr[ri + 1].slack >= l[li].slack {
                ri += 1;
            }
            let junc = if env.rewrite {
                self.rewrite(node, &l[li], &rr[ri], best_cap)
            } else {
                None
            }
            .unwrap_or_else(|| Self::junction(&l[li], &rr[ri], node.at));
            if junc.fanout <= env.fanout_limit {
                best_cap = junc.cap;
                opts.push(junc);
            }
            loop {
                let nl = if li + 1 < l.len() {
                    l[li + 1].slack
                } else {
                    -INF
                };
                let nr = if ri + 1 < rr.len() {
                    rr[ri + 1].slack
                } else {
                    -INF
                };
                if nl > nr {
                    li += 1;
                } else {
                    ri += 1;
                }
                if li == l.len() || ri == rr.len() || l[li].cap + rr[ri].cap < best_cap {
                    break;
                }
            }
        }
        opts.reverse();
        opts
    }

    /// The best option of a timing pass over `tree` by its slack at the driver pin
    /// (`bufferForTiming`, `selectTimingOptions` for one plan).
    #[must_use]
    pub fn timing_pass(&self, tree: &Rc<Bn>) -> Option<Rc<Bn>> {
        let opts = self.timing_opts(tree);
        let mut best: Option<(Rc<Bn>, Fd)> = None;
        for p in &opts {
            let Some(s) = self.evaluate(p) else { continue };
            let take = match &best {
                None => true,
                Some((_, bs)) => p.rfs == Rfs::None || s > *bs,
            };
            if take {
                best = Some((Rc::clone(p), s));
            }
        }
        best.map(|b| b.0)
    }

    /// The delay from the worst load below `n` to the node (`criticalPathDelay`).
    fn critical_delay(n: &Rc<Bn>) -> Fd {
        fn worst(n: &Bn, w: &mut Fd) {
            match &n.kind {
                Kind::Load(_) => *w = (*w).min(n.slack),
                Kind::Wire(r) | Kind::Buffer(_, r) => worst(r, w),
                Kind::Junction(a, b) => {
                    worst(a, w);
                    worst(b, w);
                }
            }
        }
        let mut w = INF;
        worst(n, &mut w);
        w - n.slack
    }

    /// The slack the recovery must keep at the driver pin (`areaRecoveryTarget`).
    #[must_use]
    pub fn recovery_target(&self, tree: &Rc<Bn>) -> Fd {
        let (gd, _, _) = self.drvr_timing(tree);
        let relax = (gd.max(0.0) + ps(Self::critical_delay(tree))) * RELAXATION;
        self.slack_at_driver(tree) - fd(relax)
    }

    fn arrivals(&self, root: &Rc<Bn>, target: Fd) -> Fd {
        let (_, corr, _) = self.drvr_timing(root);
        let (corr, target) = if root.rfs == Rfs::None {
            (0, -INF)
        } else {
            (corr, target)
        };
        fn go(n: &Bn, a: Fd) {
            n.arrival.set(a);
            match &n.kind {
                Kind::Load(_) => {}
                Kind::Wire(r) | Kind::Buffer(_, r) => go(r, a + n.delay),
                Kind::Junction(x, y) => {
                    go(x, a);
                    go(y, a);
                }
            }
        }
        go(root, -corr);
        target
    }

    fn lerp(a: Fd, b: Fd, t: f64) -> Fd {
        if (t - 1.0).abs() < f64::EPSILON {
            return b;
        }
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let d = ((b - a) as f64 * t) as i64;
        a + d
    }

    /// The options of the area recovery below `node` (`areaRecoveryOptions`).
    fn recover_opts(
        &self,
        node: &Rc<Bn>,
        up_wl: i64,
        target: Fd,
        alpha: f64,
    ) -> Result<Opts, Unreproducible> {
        match &node.kind {
            Kind::Load(_) => Ok(vec![Rc::clone(node)]),
            Kind::Wire(_) | Kind::Buffer(..) => {
                let inner: Rc<Bn> = match &node.kind {
                    Kind::Buffer(_, r) => Rc::clone(r),
                    _ => Rc::clone(node),
                };
                let mut opts = if let Kind::Wire(below) = &inner.kind {
                    let o = self.recover_opts(below, inner.len(), target, alpha)?;
                    o.iter().map(|x| self.wire(x, inner.at)).collect()
                } else {
                    self.recover_opts(&inner, 0, target, alpha)?
                };
                let thr = Self::lerp(node.slack, target + node.arrival.get(), alpha);
                let ok = self.insert_options(&mut opts, up_wl, Some((thr, node)), true)?;
                if ok { Ok(opts) } else { Ok(Vec::new()) }
            }
            Kind::Junction(a, b) => {
                let lo = self.recover_opts(a, up_wl, target, alpha)?;
                let ro = self.recover_opts(b, up_wl, target, alpha)?;
                let thr = Self::lerp(node.slack, target + node.arrival.get(), alpha);
                let mut env_m = node.metrics();
                env_m.slack = thr;
                let mut fallback: Option<Rc<Bn>> = None;
                let mut opts: Opts = Vec::with_capacity(lo.len() * ro.len());
                for l in &lo {
                    for r in &ro {
                        let j = Self::junction(l, r, node.at);
                        if fallback.is_none() && j.fits(&env_m) {
                            fallback = Some(Rc::clone(&j));
                        }
                        if j.fanout <= self.env.fanout_limit {
                            opts.push(j);
                        }
                    }
                }
                prune_cap_area(&mut opts);
                let found = opts.iter().any(|o| o.fits(&env_m));
                if !found {
                    match fallback {
                        Some(f) => insert_by_cap(&mut opts, f),
                        None => return Err(Unreproducible),
                    }
                }
                Ok(opts)
            }
        }
    }

    /// One pass of the area recovery over `root` (`recoverArea`): the option with the least area
    /// that keeps `target` at the driver pin, else the one with the best slack.
    ///
    /// # Errors
    /// `Unreproducible` when a junction has no option that meets its envelope.
    pub fn recover(
        &self,
        root: &Rc<Bn>,
        target: Fd,
        alpha: f64,
    ) -> Result<Option<Rc<Bn>>, Unreproducible> {
        let target = self.arrivals(root, target);
        let opts = self.recover_opts(root, 0, target, alpha)?;
        let mut best_slack: Option<(Rc<Bn>, Fd)> = None;
        let mut best_area: Option<Rc<Bn>> = None;
        for p in &opts {
            let Some(s) = self.evaluate(p) else { continue };
            if best_slack
                .as_ref()
                .is_none_or(|(_, b)| p.rfs == Rfs::None || s > *b)
            {
                best_slack = Some((Rc::clone(p), s));
            }
            if (s >= target || p.rfs == Rfs::None)
                && best_area
                    .as_ref()
                    .is_none_or(|b| fuzzy_less(p.area, b.area))
            {
                best_area = Some(Rc::clone(p));
            }
        }
        Ok(best_area.or(best_slack.map(|b| b.0)))
    }

    /// The whole search of `rebufferPin` over the tree of the net: three timing passes, then
    /// five passes of the area recovery. `None` when a pass has no option.
    #[must_use]
    pub fn rebuffer(&self, tree: &Rc<Bn>) -> Option<Rc<Bn>> {
        self.water.set(0.0);
        let mut t = Rc::clone(tree);
        for _ in 0..3 {
            t = self.timing_pass(&t)?;
        }
        let target = self.recovery_target(&t);
        for i in 0..5 {
            #[allow(clippy::cast_precision_loss, reason = "a pass number")]
            let alpha = f64::from(1 + i) / 5.0;
            t = self.recover(&t, target, alpha).ok()??;
        }
        Some(t)
    }
}

fn insert_by_cap(opts: &mut Opts, z: Rc<Bn>) {
    let p = opts
        .iter()
        .position(|o| o.cap >= z.cap)
        .unwrap_or(opts.len());
    opts.insert(p, z);
}

/// The options with no other of less area and less capacitance, largest area first
/// (`pruneCapVsAreaOptions`).
fn prune_cap_area(opts: &mut Opts) {
    opts.sort_by(|a, b| a.area.total_cmp(&b.area).then(a.cap.total_cmp(&b.cap)));
    if opts.is_empty() {
        return;
    }
    let mut lowest = opts[0].cap;
    let mut si = 1;
    for pi in 1..opts.len() {
        let cap = opts[pi].cap;
        if fuzzy_less(cap, lowest) {
            opts[si] = Rc::clone(&opts[pi]);
            si += 1;
            lowest = cap;
        }
    }
    opts.truncate(si);
    opts.reverse();
}

/// The tree of a net as the net of the search (`makeBufferedNetFromTree`): the driver is node 0
/// of `tree`, the loads are nodes `1..=loads.len()` in the order of `loads`.
#[must_use]
pub fn from_tree(
    tree: &sc_steiner::Tree,
    loads: &[LoadIn],
    wire: (f64, f64),
    shape: f64,
) -> Option<Rc<Bn>> {
    let n = tree.nodes.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(a, b) in &tree.edges {
        adj[a as usize].push(b as usize);
        adj[b as usize].push(a as usize);
    }
    let _ = shape;
    fn build(
        t: &sc_steiner::Tree,
        adj: &[Vec<usize>],
        loads: &[LoadIn],
        wire: (f64, f64),
        from: Option<usize>,
        to: usize,
    ) -> Option<Rc<Bn>> {
        let at = t.nodes[to];
        let mut b: Option<Rc<Bn>> = None;
        if to >= 1 && to <= loads.len() {
            let l = &loads[to - 1];
            let (slack, rfs) = match l.slack {
                Some((s, rf)) if s.is_finite() => {
                    (fd(s), if rf == 0 { Rfs::Rise } else { Rfs::Fall })
                }
                _ => (INF, Rfs::None),
            };
            b = Some(Rc::new(Bn {
                kind: Kind::Load(to - 1),
                at,
                cap: l.cap,
                fanout: l.fanout,
                max_load_slew: l.max_slew,
                area: 0.0,
                slack,
                rfs,
                delay: 0,
                arrival: Cell::new(0),
                buffers: 0,
            }));
        }
        for &c in &adj[to] {
            if Some(c) == from {
                continue;
            }
            if let Some(b1) = build(t, adj, loads, wire, Some(to), c) {
                b = Some(match b {
                    Some(x) => Net::junction(&x, &b1, at),
                    None => b1,
                });
            }
        }
        let below = b?;
        let Some(p) = from else {
            return Some(below);
        };
        let pa = t.nodes[p];
        if pa == at {
            return Some(below);
        }
        let len = dist(pa, at);
        #[allow(clippy::cast_precision_loss, reason = "dbu")]
        let wcap = len as f64 * wire.1;
        Some(Rc::new(Bn {
            kind: Kind::Wire(Rc::clone(&below)),
            at: pa,
            cap: below.cap + wcap,
            fanout: below.fanout,
            max_load_slew: below.max_load_slew,
            area: below.area,
            slack: 0,
            rfs: Rfs::None,
            delay: 0,
            arrival: Cell::new(0),
            buffers: 0,
        }))
    }
    build(tree, &adj, loads, wire, None, 0)
}

/// Whether the tree has two edges with crossing boxes that do not share a corner
/// (`SteinerTreeBuilder::checkTree`): the tree of a net above 100 pins is accepted.
#[must_use]
pub fn check_tree(tree: &sc_steiner::Tree) -> bool {
    if tree.nodes.len() > 100 {
        return true;
    }
    type R = (i64, i64, i64, i64);
    let rects: Vec<R> = tree
        .edges
        .iter()
        .map(|&(a, b)| {
            let (p, q) = (tree.nodes[a as usize], tree.nodes[b as usize]);
            let (x1, y1, x2, y2) = (
                i64::from(p.x),
                i64::from(p.y),
                i64::from(q.x),
                i64::from(q.y),
            );
            (x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2))
        })
        .collect();
    let zero = |r: &R| r.0 == r.2 && r.1 == r.3;
    let corner = |r: &R, x: i64, y: i64| (r.0 == x || r.2 == x) && (r.1 == y || r.3 == y);
    let share = |a: &R, b: &R| {
        corner(a, b.0, b.1) || corner(a, b.0, b.3) || corner(a, b.2, b.1) || corner(a, b.2, b.3)
    };
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            let (a, b) = (&rects[i], &rects[j]);
            let meet = a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3;
            if !zero(a) && !zero(b) && meet && !share(a, b) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIRE: (f64, f64) = (0.001, 0.1);

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn size() -> Size {
        Size {
            id: 0,
            cap: 1.0,
            fanout: 1.0,
            max_slew: f64::INFINITY,
            area: 1.0,
            intrinsic: fd(10.0),
            max_cap: 1000.0,
            drive_res: 0.5,
            asym: Asym::default(),
        }
    }

    /// A weak driver (2 kOhm, 20 ps) and one buffer of 10 ps and 0.5 kOhm.
    fn search<T>(f: impl FnOnce(&Net<'_>) -> T) -> T {
        let bd = |_: usize, _: usize, load: f64| 10.0 + 0.5 * load;
        let dr = |_: usize, cap: f64| Drv {
            delay: 20.0 + 2.0 * cap,
            correction: 100.0 - (20.0 + 2.0 * cap),
            slew: 0.0,
        };
        let env = Env {
            sizes: vec![size()],
            wire: WIRE,
            shape: 1.5,
            fanout_limit: f64::INFINITY,
            drvr_slew_limit: f64::INFINITY,
            drvr_res: 2.0,
            rewrite: true,
            buf_delay: &bd,
            drvr: &dr,
        };
        f(&Net::new(&env))
    }

    fn load(x: i32, y: i32, cap: f64, slack: f64) -> LoadIn {
        LoadIn {
            at: pt(x, y),
            cap,
            fanout: 1.0,
            max_slew: f64::INFINITY,
            slack: Some((slack, 0)),
        }
    }

    /// A driver and 24 loads on seven places: the Prim-Dijkstra tree fails the check, so the
    /// tree of the net is the FLUTE tree, whose net breaking meets pins of both sub-nets on the
    /// place of a bridge point. The tree reaches every pin and the net of the search holds
    /// every load.
    #[test]
    fn the_flute_tree_of_loads_on_shared_places_holds_every_load() {
        let at = [
            (50, 20),
            (30, 0),
            (50, 10),
            (10, 30),
            (50, 10),
            (30, 0),
            (50, 10),
            (10, 30),
            (10, 30),
            (30, 0),
            (30, 0),
            (30, 0),
            (20, 50),
            (20, 0),
            (50, 10),
            (30, 0),
            (20, 0),
            (20, 0),
            (20, 0),
            (30, 0),
            (50, 30),
            (10, 30),
            (20, 0),
            (10, 30),
        ];
        let loads: Vec<LoadIn> = at.iter().map(|&(x, y)| load(x, y, 1.0, 100.0)).collect();
        let driver = pt(20, 50);
        let mut pins = vec![(driver, 0_u32)];
        for (i, l) in loads.iter().enumerate() {
            pins.push((l.at, u32::try_from(i + 1).unwrap()));
        }
        let lut = sc_steiner::Lut::load().unwrap();
        let pd = sc_steiner::steiner(&pins, &sc_steiner::SteinerKnobs::new(1, 0.3), lut);
        assert!(!check_tree(&pd), "the case needs the FLUTE tree");
        let t = super::super::rebuf::tree_of(driver, &loads).unwrap();
        assert_eq!(t.edges.len() + 1, t.nodes.len(), "edges {:?}", t.edges);
        let root = from_tree(&t, &loads, WIRE, 1.5).unwrap();
        let (mut b, mut l) = (Vec::new(), Vec::new());
        root.collect(&mut b, &mut l);
        let mut held: Vec<usize> = l
            .iter()
            .map(|i| match i {
                Item::Load(k) => *k,
                Item::Buffer(_) => usize::MAX,
            })
            .collect();
        held.sort_unstable();
        assert_eq!(held, (0..loads.len()).collect::<Vec<_>>());
    }

    fn star(loads: &[LoadIn]) -> Rc<Bn> {
        let mut pins = vec![(pt(0, 0), 0_u32)];
        for (i, l) in loads.iter().enumerate() {
            pins.push((l.at, u32::try_from(i + 1).unwrap()));
        }
        let lut = sc_steiner::Lut::load().unwrap();
        let t = sc_steiner::steiner(&pins, &sc_steiner::SteinerKnobs::new(1, 0.3), lut);
        from_tree(&t, loads, WIRE, 1.5).unwrap()
    }

    fn outcome(loads: &[LoadIn]) -> Vec<BufferOut> {
        let root = star(loads);
        let best = search(|n| n.rebuffer(&root)).unwrap();
        let (mut b, mut l) = (Vec::new(), Vec::new());
        best.collect(&mut b, &mut l);
        b
    }

    /// One critical load and eight loads with slack to spare, all at one place: the eight go
    /// behind the buffer, the critical one stays on the driver.
    #[test]
    fn a_buffer_shields_the_critical_load_from_the_slack_rich_ones() {
        let mut loads = vec![load(10, 0, 1.0, 0.0)];
        for i in 0..8 {
            loads.push(load(0, 10 + i, 10.0, 500.0));
        }
        let b = outcome(&loads);
        assert_eq!(b.len(), 1, "one buffer: {b:?}");
        let mut got: Vec<Item> = b[0].items.clone();
        got.sort_by_key(|i| match i {
            Item::Load(k) => *k,
            Item::Buffer(k) => *k + 100,
        });
        // The critical load (0) stays on the driver; the others are behind the buffer.
        assert!(!got.contains(&Item::Load(0)), "{got:?}");
        assert_eq!(got, (1..9).map(Item::Load).collect::<Vec<_>>());
    }

    /// Loads too small to pay for a buffer: the search keeps the net as it is.
    #[test]
    fn no_buffer_is_kept_when_the_loads_are_too_small_to_pay_for_it() {
        let mut loads = vec![load(10, 0, 1.0, 0.0)];
        for i in 0..8 {
            loads.push(load(0, 10 + i, 0.1, 0.0));
        }
        assert!(outcome(&loads).is_empty());
    }

    /// A buffer that cannot drive the net (its cap limit) is never inserted.
    #[test]
    fn a_buffer_over_its_capacitance_limit_is_not_used() {
        let mut loads = vec![load(10, 0, 2.0, 0.0)];
        for i in 0..8 {
            loads.push(load(0, 10 + i, 10.0, 500.0));
        }
        let root = star(&loads);
        let bd = |_: usize, _: usize, load: f64| 10.0 + 0.5 * load;
        let dr = |_: usize, cap: f64| Drv {
            delay: 20.0 + 2.0 * cap,
            correction: 100.0 - (20.0 + 2.0 * cap),
            slew: 0.0,
        };
        let mut s = size();
        s.max_cap = 5.0;
        let env = Env {
            sizes: vec![s],
            wire: WIRE,
            shape: 1.5,
            fanout_limit: f64::INFINITY,
            drvr_slew_limit: f64::INFINITY,
            drvr_res: 2.0,
            rewrite: true,
            buf_delay: &bd,
            drvr: &dr,
        };
        // The net has no option the buffer can drive, or one without a buffer.
        let best = Net::new(&env).rebuffer(&root);
        assert!(best.is_none_or(|b| b.buffers == 0));
    }

    #[test]
    fn the_fixed_point_truncates_and_the_edge_sets_join() {
        assert_eq!(fd(1.2349), 1234);
        assert_eq!(fd(-1.2349), -1234);
        assert_eq!(Rfs::join(Rfs::Rise, Rfs::Rise), Rfs::Rise);
        assert_eq!(Rfs::join(Rfs::None, Rfs::Fall), Rfs::Fall);
        assert_eq!(Rfs::join(Rfs::Rise, Rfs::Fall), Rfs::Both);
        assert!(fuzzy_less(1.0, 1.001));
        assert!(!fuzzy_less(1.0, 1.0 + 1e-9));
    }

    #[test]
    fn two_edges_with_crossing_boxes_fail_the_check() {
        let t = |nodes: Vec<Point>, edges: Vec<(u32, u32)>| sc_steiner::Tree { nodes, edges };
        let crossing = t(
            vec![pt(0, 0), pt(10, 10), pt(2, 5), pt(8, 3)],
            vec![(0, 1), (2, 3)],
        );
        assert!(!check_tree(&crossing));
        let fine = t(vec![pt(0, 0), pt(10, 0), pt(10, 5)], vec![(0, 1), (1, 2)]);
        assert!(check_tree(&fine));
    }

    #[test]
    fn a_net_with_no_constraint_keeps_no_buffer() {
        let mut loads = vec![load(10, 0, 2.0, 0.0)];
        for l in &mut loads {
            l.slack = None;
        }
        loads.push(load(10, 0, 10.0, f64::INFINITY));
        loads[1].slack = None;
        assert!(outcome(&loads).is_empty());
    }
}
