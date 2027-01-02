//! Packing tree based relocation (Re2MaP section II-D, Algorithm 1): the macro groups move
//! from the ellipse into four corner packing trees ([`super::btree`]), bottom left, bottom
//! right, top left and top right.
//!
//! - The preference of group `i` for corner `j` is `a1 A_i - a2 U_j - a3 IO_j - a4 dist(i, j)`
//!   (Re2MaP Eq. 5): `A_i` the area of the group's macros over the core area, `U_j` the macro
//!   area already in the corner over the core area, `IO_j` the share of the I/O pins in the
//!   quarter of the core at the corner, `dist` from the centre of the group on the ellipse to
//!   the corner over the half perimeter of the core. The paper prints `+` before the last two
//!   terms; its text says a corner with many I/O pins is to be avoided and the candidates are
//!   chosen near the corners, so both are read as penalties here. The ban of a corner whose
//!   I/O area exceeds half its area is not done (the model has I/O pins, not I/O areas).
//! - The most preferred pair is tried ([`Ctx::try_assignment`]): the group as a random subtree at
//!   each empty place (slot) of the corner's tree, `evals_slot` mutation sequences per slot in
//!   parallel, each on its own random stream; the best feasible packing of each slot is kept.
//!   A pair without one is masked and the next is tried. A group that no corner takes is split
//!   into its macros (ours: the paper guarantees a place by the packing; with fixed obstacles
//!   and full corners it does not hold).
//! - The kept packings seed an evolutionary search ([`Ctx::search`]): `evals_total / population`
//!   generations of `population` children, each the mutation sequence of a parent chosen by a
//!   tournament of two, kept with their parents by cost (Re2MaP section II-D4).
//!
//! A packing is infeasible when a macro body leaves the core, the keep-out of a side with pins
//! leaves the core (so no pin side faces a core edge closer than half the channel, the rule of
//! the placer `hier`), a macro with its keep-outs meets
//! a macro of another corner, a body meets an obstacle, or a macro packed before moves. The
//! cost of a feasible one is Re2MaP Eq. 6 without the I/O and notch terms: displacement from
//! the ellipse, connections to the placed macros and the cell clusters (Eq. 7), distance to the
//! core boundary, the box of the group and the boxes of the four corners. The paper normalises
//! each term across slots; here lengths are over the half perimeter of the core and areas over
//! its area, so a cost does not depend on the other candidates (ours).
//!
//! Each block is a macro grown by its keep-outs in the orientation chosen for the corner: the
//! upright orientation that puts the fewest pins on the two sides facing the corner's edges.
//! Every size is rounded up to the manufacturing grid and the frame of a corner starts the
//! halo outside the core, on the grid, so every corner is on the grid and the keep-out of a
//! side without pins may lie outside the core, as the pusher of the reference implementation
//! leaves it.

use craft_api::diag::Diagnostic;
use craft_core::geom::Orient;
use craft_kernel::{Env, Rng, TaskKey};

use super::btree::{Slot, Tree};
use crate::problem::{BOTTOM, LEFT, Problem, RIGHT, TOP, side_in_north};

/// The task keys of the relocation start here; see [`key`].
const KEY: u64 = 1 << 60;

/// The task key of one search: round, assignment attempt and the task within it (a slot, or
/// with bit 31 set a generation shifted by 8 and a child below 255; child 255 is the draw of
/// the parents, which is why the population is at most 255).
#[must_use]
pub fn key(round: usize, attempt: usize, task: u64) -> TaskKey {
    let r = (round as u64) & 0x3ff;
    let a = (attempt as u64) & 0xfff;
    TaskKey(KEY | (r << 44) | (a << 32) | (task & 0xffff_ffff))
}

/// The corners: bottom left, bottom right, top left, top right.
pub const CORNERS: [&str; 4] = ["bottom left", "bottom right", "top left", "top right"];

/// A box `[x0, y0, x1, y1]`.
pub type Box4 = [i64; 4];

fn meets(a: &Box4, b: &Box4) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn ceil_to(v: i64, g: i64) -> i64 {
    v.div_euclid(g) * g + if v.rem_euclid(g) == 0 { 0 } else { g }
}

/// A macro as a block of one corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// The orientation.
    pub orient: Orient,
    /// The keep-outs, left, bottom, right, top, rounded up to the grid.
    pub keep: [i64; 4],
    /// The body size, rounded up to the grid.
    pub size: [i64; 2],
    /// The body size.
    pub body: [i64; 2],
    /// The sides with signal pins in the orientation: left, bottom, right, top.
    pub pins: [bool; 4],
}

impl Block {
    /// The block size with its keep-outs.
    #[must_use]
    pub fn outer(&self) -> [i64; 2] {
        [
            self.keep[0] + self.size[0] + self.keep[2],
            self.keep[1] + self.size[1] + self.keep[3],
        ]
    }
}

/// The settings of the relocation.
#[derive(Clone, Copy, Debug)]
pub struct Knobs {
    /// The probability of one more mutation.
    pub mutation_p: f64,
    /// Evaluations per slot.
    pub evals_slot: usize,
    /// Evaluations of the search.
    pub evals_total: usize,
    /// The population.
    pub population: usize,
    /// Preference weights: area, use, I/O, distance.
    pub pref: [f64; 4],
    /// Cost weights: displacement, connection, periphery, group box, corner boxes.
    pub cost: [f64; 5],
}

/// What stays the same in a round.
pub struct Ctx<'a> {
    /// The problem.
    pub p: &'a Problem,
    /// The core.
    pub core: Box4,
    /// The frame of the corners: the core grown by the halo, on the grid.
    pub frame: Box4,
    /// The block of every macro in every corner.
    pub block: Vec<[Block; 4]>,
    /// The normalised connections, macros by (macros + clusters).
    pub conn: &'a [f64],
    /// The centroids of the cell clusters, in DBU.
    pub clusters: &'a [[f64; 2]],
    /// The centre of every macro left on the ellipse, in DBU (the target of the displacement).
    pub ellipse: &'a [[f64; 2]],
    /// The I/O pin share of each corner's quarter.
    pub io: [f64; 4],
    /// The settings.
    pub k: Knobs,
}

/// The macros placed so far: the four trees and the body and outer box of every macro placed.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    /// The tree of each corner.
    pub trees: [Tree; 4],
    /// The corner of each macro, `u8::MAX` while it is not placed.
    pub corner: Vec<u8>,
    /// The outer box (with keep-outs) of each placed macro.
    pub outer: Vec<Box4>,
    /// The body of each placed macro.
    pub body: Vec<Box4>,
}

impl Layout {
    /// An empty layout of `n` macros.
    #[must_use]
    pub fn new(n: usize) -> Self {
        Layout {
            trees: [Tree::new(), Tree::new(), Tree::new(), Tree::new()],
            corner: vec![u8::MAX; n],
            outer: vec![[0; 4]; n],
            body: vec![[0; 4]; n],
        }
    }

    /// True when macro `m` is placed.
    #[must_use]
    pub fn placed(&self, m: usize) -> bool {
        self.corner[m] != u8::MAX
    }
}

/// The blocks of every macro of `p` in the four corners, and the frame.
#[must_use]
pub fn blocks(p: &Problem) -> (Box4, Box4, Vec<[Block; 4]>) {
    let g = i64::from(p.grid.max(1));
    let o = p.outline;
    let core = [
        i64::from(o.lo.x),
        i64::from(o.lo.y),
        i64::from(o.hi.x),
        i64::from(o.hi.y),
    ];
    let halo = ceil_to(i64::from(p.halo), g);
    let frame = [
        ceil_to(core[0], g) - halo,
        ceil_to(core[1], g) - halo,
        core[2].div_euclid(g) * g + halo,
        core[3].div_euclid(g) * g + halo,
    ];
    let edges = [[LEFT, BOTTOM], [RIGHT, BOTTOM], [LEFT, TOP], [RIGHT, TOP]];
    let block = p
        .macros
        .iter()
        .map(|mac| {
            let ms = &p.masters[mac.master as usize];
            std::array::from_fn(|c| {
                let mut best = (u32::MAX, Orient::N);
                for &or in &ms.orients {
                    let n: u32 = edges[c]
                        .iter()
                        .map(|&s| ms.pins[side_in_north(or, s)])
                        .sum();
                    if n < best.0 {
                        best = (n, or);
                    }
                }
                let or = best.1;
                let k = p.keepout(mac.master, or);
                let s = p.size(mac.master, or);
                Block {
                    orient: or,
                    keep: [
                        ceil_to(i64::from(k[LEFT]), g),
                        ceil_to(i64::from(k[BOTTOM]), g),
                        ceil_to(i64::from(k[RIGHT]), g),
                        ceil_to(i64::from(k[TOP]), g),
                    ],
                    size: [ceil_to(i64::from(s.x), g), ceil_to(i64::from(s.y), g)],
                    body: [i64::from(s.x), i64::from(s.y)],
                    pins: std::array::from_fn(|side| ms.has_pins(or, side)),
                }
            })
        })
        .collect();
    (core, frame, block)
}

/// One candidate: a slot of the corner tree and the subtree of the group.
#[derive(Clone, Debug)]
pub struct Cand {
    /// The index of the slot in the corner tree's [`Tree::slots`].
    pub slot: usize,
    /// The subtree.
    pub sub: Tree,
    /// Its cost.
    pub cost: f64,
}

impl Ctx<'_> {
    /// The outer box of a block of corner `c` packed at `at` in the corner frame.
    fn outer(&self, c: usize, at: (i64, i64), size: [i64; 2]) -> Box4 {
        let f = &self.frame;
        let x = if c == 0 || c == 2 {
            f[0] + at.0
        } else {
            f[2] - at.0 - size[0]
        };
        let y = if c < 2 {
            f[1] + at.1
        } else {
            f[3] - at.1 - size[1]
        };
        [x, y, x + size[0], y + size[1]]
    }

    /// The packing of `group` in corner `c` at `slot` with the subtree `sub`: the outer box and
    /// body of each macro of the group, or `None` when it is infeasible.
    #[must_use]
    pub fn pack(
        &self,
        lay: &Layout,
        c: usize,
        slot: Slot,
        sub: &Tree,
    ) -> Option<Vec<(usize, Box4, Box4)>> {
        let mut t = lay.trees[c].clone();
        let old = t.nodes.len();
        t.attach(slot, sub);
        let at = t.pack();
        let mut out = Vec::with_capacity(t.nodes.len() - old);
        for (v, n) in t.nodes.iter().enumerate() {
            let m = n.item as usize;
            let b = &self.block[m][c];
            let ob = self.outer(c, at[v], b.outer());
            if v < old {
                if ob != lay.outer[m] {
                    return None;
                }
                continue;
            }
            let body = [
                ob[0] + b.keep[0],
                ob[1] + b.keep[1],
                ob[0] + b.keep[0] + b.body[0],
                ob[1] + b.keep[1] + b.body[1],
            ];
            let core = &self.core;
            if body[0] < core[0] || body[1] < core[1] || body[2] > core[2] || body[3] > core[3] {
                return None;
            }
            // The keep-out of a side with pins stays inside the core, so no pin side faces a
            // core edge closer than half the channel; another side's may reach the frame.
            let lim = |s: usize| if b.pins[s] { core[s] } else { self.frame[s] };
            if ob[0] < lim(0) || ob[1] < lim(1) || ob[2] > lim(2) || ob[3] > lim(3) {
                return None;
            }
            for r in &self.p.obstacles {
                let r = [
                    i64::from(r.lo.x),
                    i64::from(r.lo.y),
                    i64::from(r.hi.x),
                    i64::from(r.hi.y),
                ];
                if meets(&body, &r) {
                    return None;
                }
            }
            for (q, &qc) in lay.corner.iter().enumerate() {
                if qc != u8::MAX && usize::from(qc) != c && meets(&ob, &lay.outer[q]) {
                    return None;
                }
            }
            out.push((m, ob, body));
        }
        Some(out)
    }

    /// The cost of a packing of a group (Re2MaP Eq. 6 without I/O and notch).
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        reason = "lengths and areas as floats for a cost"
    )]
    pub fn cost(&self, lay: &Layout, c: usize, packed: &[(usize, Box4, Box4)]) -> f64 {
        let core = &self.core;
        let (cw, ch) = ((core[2] - core[0]) as f64, (core[3] - core[1]) as f64);
        let len = (cw + ch).max(1.0);
        let area = (cw * ch).max(1.0);
        let n = self.p.macros.len();
        let cols = n + self.clusters.len();
        let centre = |b: &Box4| [(b[0] + b[2]) as f64 / 2.0, (b[1] + b[3]) as f64 / 2.0];
        let span = |a: [f64; 2], b: [f64; 2]| libm::hypot(a[0] - b[0], a[1] - b[1]);
        let (mut disp, mut wire, mut peri) = (0.0, 0.0, 0.0);
        let mut gb = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
        for &(m, _, body) in packed {
            let cm = centre(&body);
            disp += span(cm, self.ellipse[m]);
            for (q, &qc) in lay.corner.iter().enumerate() {
                let a = self.conn[m * cols + q];
                if qc != u8::MAX && a != 0.0 {
                    wire += a * span(cm, centre(&lay.body[q]));
                }
            }
            for (k, cl) in self.clusters.iter().enumerate() {
                let a = self.conn[m * cols + n + k];
                if a != 0.0 {
                    wire += a * span(cm, *cl);
                }
            }
            let gap = (body[0] - core[0])
                .min(core[2] - body[2])
                .min(body[1] - core[1])
                .min(core[3] - body[3]);
            peri += gap.max(0) as f64;
            gb = [
                gb[0].min(body[0]),
                gb[1].min(body[1]),
                gb[2].max(body[2]),
                gb[3].max(body[3]),
            ];
        }
        let bb = |b: &Box4| ((b[2] - b[0]).max(0) as f64) * ((b[3] - b[1]).max(0) as f64);
        let group_bb = bb(&gb);
        let mut corner_bb = 0.0;
        for k in 0..4 {
            let mut b = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
            let mut any = false;
            let mut grow = |r: &Box4| {
                any = true;
                b = [
                    b[0].min(r[0]),
                    b[1].min(r[1]),
                    b[2].max(r[2]),
                    b[3].max(r[3]),
                ];
            };
            for (q, &qc) in lay.corner.iter().enumerate() {
                if usize::from(qc) == k {
                    grow(&lay.body[q]);
                }
            }
            if k == c {
                for (_, _, body) in packed {
                    grow(body);
                }
            }
            if any {
                corner_bb += bb(&b);
            }
        }
        let w = &self.k.cost;
        w[0] * disp / len
            + w[1] * wire / len
            + w[2] * peri / len
            + w[3] * group_bb / area
            + w[4] * corner_bb / area
    }

    /// The cost of `sub` at slot `s` of corner `c`, infinite when infeasible.
    fn eval(&self, lay: &Layout, c: usize, slots: &[Slot], s: usize, sub: &Tree) -> f64 {
        self.pack(lay, c, slots[s], sub)
            .map_or(f64::INFINITY, |pk| self.cost(lay, c, &pk))
    }

    /// The blocks of the group in corner `c`: (macro, outer width, outer height).
    fn group_blocks(&self, group: &[u32], c: usize) -> Vec<(u32, i64, i64)> {
        group
            .iter()
            .map(|&m| {
                let o = self.block[m as usize][c].outer();
                (m, o[0], o[1])
            })
            .collect()
    }

    /// The preference of `group` for each corner (Re2MaP Eq. 5, as read in the module docs).
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "areas and lengths as floats")]
    pub fn preference(&self, lay: &Layout, group: &[u32]) -> [f64; 4] {
        let core = &self.core;
        let (cw, ch) = ((core[2] - core[0]) as f64, (core[3] - core[1]) as f64);
        let area = (cw * ch).max(1.0);
        let len = (cw + ch).max(1.0);
        let body_area = |m: usize| {
            let b = &self.block[m][0].body;
            (b[0] * b[1]) as f64
        };
        let ag: f64 = group.iter().map(|&m| body_area(m as usize)).sum::<f64>() / area;
        let mut gc = [0.0, 0.0];
        for &m in group {
            gc[0] += self.ellipse[m as usize][0];
            gc[1] += self.ellipse[m as usize][1];
        }
        let k = group.len().max(1) as f64;
        gc = [gc[0] / k, gc[1] / k];
        let corners = [
            [core[0], core[1]],
            [core[2], core[1]],
            [core[0], core[3]],
            [core[2], core[3]],
        ];
        let a = &self.k.pref;
        std::array::from_fn(|j| {
            let used: f64 = lay
                .corner
                .iter()
                .enumerate()
                .filter(|&(_, &c)| usize::from(c) == j)
                .map(|(m, _)| body_area(m))
                .sum::<f64>()
                / area;
            let d = libm::hypot(gc[0] - corners[j][0] as f64, gc[1] - corners[j][1] as f64) / len;
            a[0] * ag - a[1] * used - a[2] * self.io[j] - a[3] * d
        })
    }

    /// TryAssignment: the best feasible packing of `group` at every slot of corner `c`, in slot
    /// order; empty when no slot has one.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    pub fn try_assignment(
        &self,
        lay: &Layout,
        group: &[u32],
        c: usize,
        (round, attempt): (usize, usize),
        env: &Env,
    ) -> Result<Vec<Cand>, Diagnostic> {
        let slots = lay.trees[c].slots();
        let nodes = (lay.trees[c].nodes.len() + group.len()) as u64;
        env.job
            .charge(slots.len() as u64 * self.k.evals_slot as u64 * nodes)?;
        let blocks = self.group_blocks(group, c);
        let idx: Vec<usize> = (0..slots.len()).collect();
        let best = craft_kernel::try_map(&idx, |_, &s| {
            env.job.check()?;
            let mut rng = env.rng(key(round, attempt, s as u64));
            let mut best: Option<Cand> = None;
            for _ in 0..self.k.evals_slot {
                let mut sub = Tree::random(&blocks, &mut rng);
                sub.mutate(self.k.mutation_p, &mut rng);
                let cost = self.eval(lay, c, &slots, s, &sub);
                if cost.is_finite() && best.as_ref().is_none_or(|b| cost < b.cost) {
                    best = Some(Cand { slot: s, sub, cost });
                }
            }
            Ok(best)
        })?;
        Ok(best.into_iter().flatten().collect())
    }

    /// The evolutionary search from the population `pop` (at least one candidate): the best
    /// candidate found.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    pub fn search(
        &self,
        lay: &Layout,
        group: &[u32],
        c: usize,
        mut pop: Vec<Cand>,
        (round, attempt): (usize, usize),
        env: &Env,
    ) -> Result<Cand, Diagnostic> {
        let slots = lay.trees[c].slots();
        let np = self.k.population;
        let gens = self.k.evals_total / np;
        let nodes = (lay.trees[c].nodes.len() + group.len()) as u64;
        sort(&mut pop);
        pop.truncate(np.max(1));
        for g in 0..gens {
            env.job.charge(np as u64 * nodes)?;
            let mut rng = env.rng(key(round, attempt, (1 << 31) | ((g as u64) << 8) | 0xff));
            let pick = |rng: &mut Rng| {
                let a = usize::try_from(rng.below(pop.len() as u64)).unwrap_or(0);
                let b = usize::try_from(rng.below(pop.len() as u64)).unwrap_or(0);
                a.min(b)
            };
            let parents: Vec<usize> = (0..np).map(|_| pick(&mut rng)).collect();
            let kids = craft_kernel::try_map(&parents, |k, &par| {
                env.job.check()?;
                let mut rng = env.rng(key(
                    round,
                    attempt,
                    (1 << 31) | ((g as u64) << 8) | k as u64,
                ));
                let mut sub = pop[par].sub.clone();
                sub.mutate(self.k.mutation_p, &mut rng);
                let cost = self.eval(lay, c, &slots, pop[par].slot, &sub);
                Ok(Cand {
                    slot: pop[par].slot,
                    sub,
                    cost,
                })
            })?;
            pop.extend(kids.into_iter().filter(|k| k.cost.is_finite()));
            sort(&mut pop);
            pop.truncate(np);
        }
        Ok(pop.swap_remove(0))
    }

    /// Puts the candidate into the layout.
    pub fn apply(&self, lay: &mut Layout, c: usize, cand: &Cand) {
        let slots = lay.trees[c].slots();
        if let Some(pk) = self.pack(lay, c, slots[cand.slot], &cand.sub) {
            for (m, ob, body) in pk {
                lay.corner[m] = u8::try_from(c).unwrap_or(u8::MAX);
                lay.outer[m] = ob;
                lay.body[m] = body;
            }
            lay.trees[c].attach(slots[cand.slot], &cand.sub);
        }
    }
}

/// Sorts candidates by cost, lower first; the sort is stable, so earlier ones win ties.
fn sort(pop: &mut [Cand]) {
    pop.sort_by(|a, b| a.cost.total_cmp(&b.cost));
}
