//! The evaluation of one net: table lookups and sums in sink order.
//!
//! - A sink's hop is the table's `D(L_i)` of the driver's class at its path length `L_i`
//!   \[@alpert06, p. 1143, eq. 8\], plus the last-stage term `(C_sink - C_ref) * slope`, plus
//!   (variant `isolate`) one isolation term per side branch on its path, plus the gain levels
//!   of the tree nodes on its path. Between two rows the values are interpolated linearly;
//!   beyond the table the tail slope continues it.
//! - The gain depth of a tree node is evaluated bottom up with its downstream capacitance:
//!   the sink pins and the wire below it up to the next repeater (an edge of at least one tail
//!   spacing holds one, so it contributes one spacing of wire and the repeater's input) or the
//!   next node with gain levels (the root buffer's input).
//! - The repeaters lie along every path at the first segment and then at the spacing of the
//!   net's longest path; an edge holds those whose path distance falls inside it, so a shared
//!   trunk counts them once. Decoupling buffers: one per side branch at each branch node beyond
//!   the first segment of a buffered net. Gain trees: [`super::gain_buffers`] at each node with
//!   levels.
//! - The driver sees, with repeaters, the wire within the first segment, one repeater input
//!   per tree edge that crosses it and the sinks within it; with a gain tree at the driver, the
//!   root buffer's input; else the whole net.
//! - Selection: the net is selected when the larger edge of driver stage plus worst hop is
//!   below that of the same net on its `k = 0` path (whole-net driver load, the table's `k = 0`
//!   entries), or when the `k = 0` path breaks a limit of the class cell that the buffered net
//!   meets. The driver stage is the class cell's linear fit in the load (ours: the model has
//!   no stage model at evaluation, so the fit of `stage_detail` at the reference load and four
//!   times it stands for the stage at the net's load). Beyond the table the `k = 0` path is
//!   continued with its last slope, a lower bound of its convex delay, and counts as breaking
//!   a limit, so a net longer than the table is selected when its buffered side meets the
//!   limits.
//! - The tangent in the driver slew is taken at the output slew of the class cell driven at
//!   its own steady slew (ours), the slew the timer's driver of that class gives.
//!
//! All of it is ours, except the per-sink rule. Arrays are sized by the net's tree.

#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "the letters of the model (b a cell, c a class, k repeaters, l a length, s a slew); \
              loops over the two edges index several arrays"
)]

use super::characterise::{Characterised, Class, Group, Vals, max2};
use super::{
    BufNetEst, BufNetIn, BufOut, BufWire, BufferedModel, NET_WIDE, SinkEst, Variant, gain_buffers,
    gain_levels,
};
use crate::buffered::Branch;
use sc_steiner::Tree;

/// A table read at one length.
#[derive(Clone, Copy, Debug)]
pub(super) struct Look {
    /// The repeater cell of the nearest row, an index into the group's chains.
    pub b: usize,
    /// The repeaters: the nearest row's, plus the tail spacings beyond the table.
    pub k: u32,
    /// The tail repeaters beyond the table (counted in `k`).
    pub extra: u32,
    /// The first segment in database units.
    pub a: f64,
    pub feasible: bool,
    pub k0_feasible: bool,
    pub v: Vals,
    pub k0: Vals,
    /// The slope of the hop at the characterised driver slew, ps per um.
    pub per_um: [f64; 2],
}

fn lerp(a: [f64; 2], b: [f64; 2], f: f64) -> [f64; 2] {
    [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]
}

fn lerp_vals(a: &Vals, b: &Vals, f: f64) -> Vals {
    Vals {
        delay0: lerp(a.delay0, b.delay0, f),
        per_slew: lerp(a.per_slew, b.per_slew, f),
        slew: lerp(a.slew, b.slew, f),
        last: lerp(a.last, b.last, f),
        drv: lerp(a.drv, b.drv, f),
    }
}

fn hop_ref(v: &Vals, e: usize) -> f64 {
    v.delay0[e] + v.per_slew[e] * v.drv[e]
}

/// The per-net arrays of a tree, sized by its nodes.
struct Shape {
    dist: Vec<f64>,
    len: Vec<f64>,
    children: Vec<u32>,
    /// The edge index into each node; `NET_WIDE` for the driver.
    edge_in: Vec<u32>,
}

/// The shape of `t` for `n` sinks, `None` for a tree that does not have the driver at node 0,
/// the sinks at `1..=n` and its edges in preorder.
fn shape(t: &Tree, n: usize) -> Option<Shape> {
    let m = t.nodes.len();
    if m < n + 1 {
        return None;
    }
    let mut s = Shape {
        dist: vec![f64::NAN; m],
        len: Vec::with_capacity(t.edges.len()),
        children: vec![0; m],
        edge_in: vec![NET_WIDE; m],
    };
    s.dist[0] = 0.0;
    for (i, &(p, c)) in t.edges.iter().enumerate() {
        let (p, c) = (p as usize, c as usize);
        if p >= m || c >= m || s.dist[p].is_nan() || !s.dist[c].is_nan() {
            return None;
        }
        let (a, b) = (t.nodes[p], t.nodes[c]);
        #[allow(clippy::cast_precision_loss, reason = "a Manhattan length below 2^33")]
        let l = ((i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs())
            as f64;
        s.len.push(l);
        s.dist[c] = s.dist[p] + l;
        s.children[p] += 1;
        s.edge_in[c] = u32::try_from(i).unwrap_or(NET_WIDE);
    }
    if s.dist[1..=n].iter().any(|d| d.is_nan()) {
        return None;
    }
    Some(s)
}

/// The hops of one sink, buffered and on the `k = 0` path, per edge.
#[derive(Clone, Copy, Debug)]
pub(super) struct Hop {
    pub est: [SinkEst; 2],
    /// The buffered tangent, `(delay0, per_slew)`.
    pub b: [(f64, f64); 2],
    /// The `k = 0` tangent.
    pub u: [(f64, f64); 2],
    pub feasible: bool,
    pub k0_feasible: bool,
}

/// What a net's sinks sit behind.
#[derive(Clone, Copy, Debug)]
struct Path {
    len_dbu: f64,
    /// Gain levels on the path.
    levels: f64,
    /// Whether the gain tree is at the driver (its slew is the driver's).
    gain_at_driver: bool,
    /// Side branches on the path.
    branches: f64,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a value of the model narrowed to its stored f32"
)]
fn f32_of(x: f64) -> f32 {
    x as f32
}

/// A stored sink estimate of the given values.
pub(super) fn est(delay0: f64, per_slew: f64, slew: f64, per_um: f64) -> SinkEst {
    SinkEst {
        delay0_ps: f32_of(delay0),
        per_slew: f32_of(per_slew),
        slew_ps: f32_of(slew),
        per_um: f32_of(per_um),
    }
}

impl Characterised {
    /// The table of `cl` at `l` database units.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "row indices are small; counts are clamped"
    )]
    pub(super) fn look(&self, gr: &Group, cl: &Class, l: f64) -> Look {
        let um = self.knobs.dbu_per_um;
        let n = cl.rows.len();
        let l = l.max(0.0);
        let lt = (n - 1) as f64 * gr.step;
        let tail = &gr.chains[gr.tail];
        if l >= lt || n == 1 {
            let r = &cl.rows[n - 1];
            let dl = (l - lt).max(0.0);
            let mut v = r.v;
            let mut k0 = r.k0;
            // The `k = 0` path beyond the table continues with its last slope: a lower bound
            // of the convex unbuffered delay.
            let k0_slope: [f64; 2] = if n >= 2 {
                let p = &cl.rows[n - 2];
                [
                    (hop_ref(&r.k0, 0) - hop_ref(&p.k0, 0)) / gr.step,
                    (hop_ref(&r.k0, 1) - hop_ref(&p.k0, 1)) / gr.step,
                ]
            } else {
                [0.0; 2]
            };
            for e in 0..2 {
                v.delay0[e] += tail.tau_ps_per_dbu[e] * dl;
                k0.delay0[e] += k0_slope[e] * dl;
            }
            #[allow(clippy::cast_precision_loss, reason = "x is at most 2^30")]
            let extra = (dl / tail.x_dbu as f64).floor().min(f64::from(u32::MAX)) as u32;
            return Look {
                b: r.b,
                k: r.k.saturating_add(extra),
                extra,
                a: r.a,
                feasible: r.feasible,
                k0_feasible: r.k0_feasible && dl == 0.0,
                v,
                k0,
                per_um: [tail.tau_ps_per_dbu[0] * um, tail.tau_ps_per_dbu[1] * um],
            };
        }
        let j = ((l / gr.step).floor() as usize).min(n - 2);
        let f = (l / gr.step - j as f64).clamp(0.0, 1.0);
        let (r0, r1) = (&cl.rows[j], &cl.rows[j + 1]);
        let near = if f < 0.5 { r0 } else { r1 };
        Look {
            b: near.b,
            k: near.k,
            extra: 0,
            a: near.a,
            // Feasibility from the longer row: a limit is broken no later in the length.
            feasible: r1.feasible,
            k0_feasible: r1.k0_feasible,
            v: lerp_vals(&r0.v, &r1.v, f),
            k0: lerp_vals(&r0.k0, &r1.k0, f),
            per_um: [
                (hop_ref(&r1.v, 0) - hop_ref(&r0.v, 0)) / gr.step * um,
                (hop_ref(&r1.v, 1) - hop_ref(&r0.v, 1)) / gr.step * um,
            ],
        }
    }

    /// The hop of one sink with input capacitance `cap` behind `p`.
    fn hop(&self, gr: &Group, cl: &Class, cap: [f64; 2], p: &Path) -> Hop {
        let lk = self.look(gr, cl, p.len_dbu);
        let v = self.knobs.variant;
        let branch = self.knobs.branch == Branch::Isolate
            && matches!(v, Variant::ChainBranch | Variant::All);
        let behind = p.levels > 0.0;
        let g = &gr.gain;
        let mut h = Hop {
            est: [SinkEst::default(); 2],
            b: [(0.0, 0.0); 2],
            u: [(0.0, 0.0); 2],
            feasible: lk.feasible,
            k0_feasible: lk.k0_feasible,
        };
        let s_g = gr.chains[g.chain].slew_ps;
        for e in 0..2 {
            // With the gain tree at the driver, the driver slew enters at its root: the chain
            // behind it is taken at its characterised slew (its tangent there), and the root
            // level's tangent is at the gain cell's own slew.
            let (mut d0, ps) = if p.gain_at_driver {
                (
                    hop_ref(&lk.v, e) + g.stage_ps[e] * p.levels - g.per_slew[e] * s_g[e],
                    g.per_slew[e],
                )
            } else {
                (lk.v.delay0[e] + g.stage_ps[e] * p.levels, lk.v.per_slew[e])
            };
            // The last stage drives the sink pin, or behind a gain tree its root (ours).
            let load = if behind { g.in_cap_ff } else { cap[e] };
            d0 += lk.v.last[e] * (load - gr.c_ref);
            if branch {
                d0 += gr.chains[lk.b].iso_ps[e] * p.branches;
            }
            let slew = if behind { g.slew_ps[e] } else { lk.v.slew[e] };
            h.b[e] = (d0, ps);
            h.u[e] = (
                lk.k0.delay0[e] + lk.k0.last[e] * (cap[e] - gr.c_ref),
                lk.k0.per_slew[e],
            );
            h.est[e] = SinkEst {
                delay0_ps: f32_of(d0),
                per_slew: f32_of(ps),
                slew_ps: f32_of(slew),
                per_um: f32_of(if p.gain_at_driver && p.len_dbu == 0.0 {
                    0.0
                } else {
                    lk.per_um[e]
                }),
            };
        }
        h
    }

    /// Whether the net is selected: see the module documentation.
    pub(super) fn select(
        &self,
        gr: &Group,
        drive: usize,
        hops: &[Hop],
        load_b: [f64; 2],
        load_u: [f64; 2],
    ) -> bool {
        let ch = &gr.chains[drive];
        let c = &self.cells[ch.idx];
        let share = self.knobs.share;
        let stage = |load: [f64; 2], buffered: bool| {
            let mut worst = [f64::NEG_INFINITY; 2];
            let mut slew = [0.0; 2];
            for e in 0..2 {
                let d = ch.drive0_ps[e] + ch.drive_ps_per_ff[e] * load[e];
                slew[e] = ch.dslew0_ps[e] + ch.dslew_ps_per_ff[e] * load[e];
                for h in hops {
                    let (d0, ps) = if buffered { h.b[e] } else { h.u[e] };
                    worst[e] = worst[e].max(d + d0 + ps * slew[e]);
                }
            }
            (worst, slew)
        };
        let (wb, sb) = stage(load_b, true);
        let (wu, su) = stage(load_u, false);
        let breaks = |load: [f64; 2], slew: [f64; 2]| {
            (0..2).any(|e| load[e] > share * c.out_max_cap || slew[e] > share * c.out_max_trans)
        };
        let u_breaks = breaks(load_u, su) || hops.iter().any(|h| !h.k0_feasible);
        let b_meets = !breaks(load_b, sb) && hops.iter().all(|h| h.feasible);
        max2(wb) < max2(wu) || (u_breaks && b_meets)
    }

    fn write(hops: &[Hop], out: &mut BufOut<'_>) {
        for (i, h) in hops.iter().enumerate() {
            out.sink[0][i] = h.est[0];
            out.sink[1][i] = h.est[1];
        }
    }

    fn gain_applies(&self) -> bool {
        matches!(
            self.knobs.variant,
            Variant::ChainGain | Variant::All | Variant::ClusterTree
        )
    }

    pub(super) fn levels(&self, gr: &Group, c: f64) -> f64 {
        gain_levels(c / gr.gain.in_cap_ff, self.knobs.gain, self.knobs.depth)
    }

    fn gain_count(&self, gr: &Group, c: f64) -> u32 {
        gain_buffers(c / gr.gain.in_cap_ff, self.knobs.gain)
    }

    /// The area of one repeater of a look: the row's cell, the tail cell beyond the table.
    fn rep_area(&self, gr: &Group, lk: &Look) -> f64 {
        let a_b = self.cells[gr.chains[lk.b].idx].area_um2;
        let a_t = self.cells[gr.chains[gr.tail].idx].area_um2;
        if lk.k == 0 {
            return 0.0;
        }
        (f64::from(lk.k - lk.extra) * a_b + f64::from(lk.extra) * a_t) / f64::from(lk.k)
    }

    /// A net on its Steiner tree.
    #[allow(clippy::too_many_lines, reason = "one pass of the rule, in order")]
    fn tree_net(
        &self,
        gr: &Group,
        drive: usize,
        q: &BufNetIn<'_>,
        t: &Tree,
        out: &mut BufOut<'_>,
    ) -> Option<BufNetEst> {
        let cl = &gr.classes[drive];
        let n = q.sinks.len();
        let s = shape(t, n)?;
        let m = s.dist.len();
        let cw = gr.wire_ff_per_dbu;
        let tail = &gr.chains[gr.tail];
        #[allow(clippy::cast_precision_loss, reason = "x is at most 2^30")]
        let xt = tail.x_dbu as f64;
        let cg = gr.gain.in_cap_ff;
        let is_sink = |v: usize| (1..=n).contains(&v);
        // The net's chain: the row of its longest path.
        let lmax = (1..=n).map(|v| s.dist[v]).fold(0.0_f64, f64::max);
        let lk = self.look(gr, cl, lmax);
        let chained = lk.k >= 1;
        // Gain levels bottom up. A repeater cuts the downstream capacitance only on a buffered
        // net.
        let gain = self.gain_applies();
        let mut cdown = vec![[0.0_f64; 2]; m];
        for (j, sk) in q.sinks.iter().enumerate() {
            cdown[j + 1] = sk.cap_ff;
        }
        let mut lv = vec![0.0_f64; m];
        for (i, &(p, c)) in t.edges.iter().enumerate().rev() {
            let (p, c) = (p as usize, c as usize);
            if gain {
                lv[c] = self.levels(gr, max2(cdown[c]));
            }
            let l = s.len[i];
            let cut = chained && l >= xt;
            for e in 0..2 {
                cdown[p][e] += if cut {
                    cw * xt + gr.c_ref
                } else if lv[c] > 0.0 {
                    cw * l + cg
                } else {
                    cw * l + cdown[c][e]
                };
            }
        }
        if gain {
            lv[0] = self.levels(gr, max2(cdown[0]));
        }
        // Side branches per node and the sums along each path, top down.
        let br = |v: usize| -> f64 {
            if s.children[v] == 0 {
                0.0
            } else {
                f64::from(s.children[v] - 1) + if is_sink(v) { 1.0 } else { 0.0 }
            }
        };
        let mut path_lv = vec![0.0_f64; m];
        let mut path_br = vec![0.0_f64; m];
        path_lv[0] = lv[0];
        for &(p, c) in &t.edges {
            let (p, c) = (p as usize, c as usize);
            path_lv[c] = path_lv[p] + lv[c];
            // A side branch costs where a decoupling buffer is counted: beyond the first
            // segment of a buffered net (inside it the branch is the driver's load).
            path_br[c] = path_br[p]
                + if chained && s.dist[p] > lk.a {
                    br(p)
                } else {
                    0.0
                };
        }
        let hops: Vec<Hop> = q
            .sinks
            .iter()
            .enumerate()
            .map(|(j, sk)| {
                let v = j + 1;
                self.hop(
                    gr,
                    cl,
                    sk.cap_ff,
                    &Path {
                        len_dbu: s.dist[v],
                        levels: path_lv[v],
                        gain_at_driver: lv[0] > 0.0,
                        branches: path_br[v],
                    },
                )
            })
            .collect();
        // Loads.
        let total: f64 = s.len.iter().sum();
        let mut load_u = [cw * total; 2];
        for sk in q.sinks {
            for e in 0..2 {
                load_u[e] += sk.cap_ff[e];
            }
        }
        let rep = self.cells[gr.chains[lk.b].idx].clone();
        let any_lv = lv.iter().any(|&x| x > 0.0);
        let load_b = if lv[0] > 0.0 {
            [cg; 2]
        } else if lk.k == 0 {
            if any_lv { cdown[0] } else { load_u }
        } else {
            let a = lk.a;
            let mut load = [0.0; 2];
            for &(p, c) in &t.edges {
                let (dp, dc) = (s.dist[p as usize], s.dist[c as usize]);
                if dp < a {
                    let w = dc.min(a) - dp;
                    let cross = if dc > a { rep.in_cap_ff } else { 0.0 };
                    for x in &mut load {
                        *x += cw * w + cross;
                    }
                }
            }
            for (j, sk) in q.sinks.iter().enumerate() {
                if s.dist[j + 1] <= a {
                    for e in 0..2 {
                        load[e] += sk.cap_ff[e];
                    }
                }
            }
            load
        };
        if !self.select(gr, drive, &hops, load_b, load_u) {
            return None;
        }
        Self::write(&hops, out);
        // Buffers and their area per tree edge.
        let mut area = vec![0.0_f64; t.edges.len() + 1];
        let at = |e: u32| {
            if e == NET_WIDE {
                t.edges.len()
            } else {
                e as usize
            }
        };
        let mut buffers = 0_u32;
        if lk.k >= 1 {
            let (a, sp) = (lk.a, (lmax - lk.a) / f64::from(lk.k));
            let a_rep = self.rep_area(gr, &lk);
            // The repeaters `j` in `0..k` at path distance `a + j * sp` with `lo < d <= hi`, so
            // one on a node counts on the edge into it. The quotient is rounded to a millionth
            // of a spacing first, so a position on a node is not lost to the division.
            let kf = f64::from(lk.k);
            let upto = |x: f64| -> f64 {
                if x < a {
                    return 0.0;
                }
                let qt = ((x - a) / sp * 1e6).round() / 1e6;
                (qt.floor() + 1.0).min(kf)
            };
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "counts of a net's repeaters, clamped"
            )]
            let count = |lo: f64, hi: f64| -> u32 {
                (upto(hi) - upto(lo)).max(0.0).min(f64::from(u32::MAX)) as u32
            };
            for (i, &(p, c)) in t.edges.iter().enumerate() {
                let r = count(s.dist[p as usize], s.dist[c as usize]);
                buffers = buffers.saturating_add(r);
                area[i] += f64::from(r) * a_rep;
            }
            for v in 1..m {
                if s.dist[v] > a && s.children[v] > 0 {
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a node's branches"
                    )]
                    let d = br(v) as u32;
                    buffers = buffers.saturating_add(d);
                    area[at(s.edge_in[v])] += f64::from(d) * rep.area_um2;
                }
            }
        }
        for v in 0..m {
            if lv[v] > 0.0 {
                let g = self.gain_count(gr, max2(cdown[v]));
                buffers = buffers.saturating_add(g);
                area[at(s.edge_in[v])] += f64::from(g) * gr.gain.area_um2;
            }
        }
        out.area_at.clear();
        for (i, &x) in area.iter().enumerate() {
            if x > 0.0 {
                let e = if i == t.edges.len() {
                    NET_WIDE
                } else {
                    u32::try_from(i).unwrap_or(NET_WIDE)
                };
                out.area_at.push((e, x));
            }
        }
        let area_um2 = area.iter().sum();
        Some(BufNetEst {
            driver_load_ff: load_b,
            buffers,
            area_um2,
        })
    }

    /// A net on the strip bound: every sink at the path bound, the gain levels at the path's
    /// end over the sinks and the wire beyond the path.
    fn bound_net(
        &self,
        gr: &Group,
        drive: usize,
        q: &BufNetIn<'_>,
        total_um: f64,
        path_um: f64,
        out: &mut BufOut<'_>,
    ) -> Option<BufNetEst> {
        let cl = &gr.classes[drive];
        let um = self.knobs.dbu_per_um;
        let (w, l) = (total_um * um, path_um * um);
        if !(w.is_finite() && l.is_finite()) {
            return None;
        }
        let cw = gr.wire_ff_per_dbu;
        let mut caps = [0.0; 2];
        for sk in q.sinks {
            for e in 0..2 {
                caps[e] += sk.cap_ff[e];
            }
        }
        let lv = self.levels(gr, max2(caps) + cw * (w - l).max(0.0));
        let p = Path {
            len_dbu: l,
            levels: lv,
            gain_at_driver: lv > 0.0 && l == 0.0,
            branches: 0.0,
        };
        let hops: Vec<Hop> = q
            .sinks
            .iter()
            .map(|sk| self.hop(gr, cl, sk.cap_ff, &p))
            .collect();
        let load_u = [cw * w + caps[0], cw * w + caps[1]];
        let lk = self.look(gr, cl, l);
        let load_b = if lk.k >= 1 {
            let c = cw * lk.a.min(w) + self.cells[gr.chains[lk.b].idx].in_cap_ff;
            [c; 2]
        } else if lv > 0.0 {
            [cw * l + gr.gain.in_cap_ff; 2]
        } else {
            load_u
        };
        if !self.select(gr, drive, &hops, load_b, load_u) {
            return None;
        }
        Self::write(&hops, out);
        let g = if lv > 0.0 {
            self.gain_count(gr, max2(caps) + cw * (w - l).max(0.0))
        } else {
            0
        };
        let area = f64::from(lk.k) * self.rep_area(gr, &lk) + f64::from(g) * gr.gain.area_um2;
        out.area_at.clear();
        if area > 0.0 {
            out.area_at.push((NET_WIDE, area));
        }
        Some(BufNetEst {
            driver_load_ff: load_b,
            buffers: lk.k.saturating_add(g),
            area_um2: area,
        })
    }

    /// A net without places: the gain levels at the driver only.
    pub(super) fn point_net(
        &self,
        gr: &Group,
        drive: usize,
        q: &BufNetIn<'_>,
        out: &mut BufOut<'_>,
    ) -> Option<BufNetEst> {
        let cl = &gr.classes[drive];
        let mut caps = [0.0; 2];
        for sk in q.sinks {
            for e in 0..2 {
                caps[e] += sk.cap_ff[e];
            }
        }
        let lv = self.levels(gr, max2(caps));
        if lv == 0.0 {
            return None;
        }
        let p = Path {
            len_dbu: 0.0,
            levels: lv,
            gain_at_driver: true,
            branches: 0.0,
        };
        let hops: Vec<Hop> = q
            .sinks
            .iter()
            .map(|sk| self.hop(gr, cl, sk.cap_ff, &p))
            .collect();
        let load_b = [gr.gain.in_cap_ff; 2];
        if !self.select(gr, drive, &hops, load_b, caps) {
            return None;
        }
        Self::write(&hops, out);
        let g = self.gain_count(gr, max2(caps));
        let area = f64::from(g) * gr.gain.area_um2;
        out.area_at.clear();
        out.area_at.push((NET_WIDE, area));
        Some(BufNetEst {
            driver_load_ff: load_b,
            buffers: g,
            area_um2: area,
        })
    }
}

impl BufferedModel for Characterised {
    fn net(&self, q: &BufNetIn<'_>, out: &mut BufOut<'_>) -> Option<BufNetEst> {
        let gr = self.group(q.group)?;
        let drive = usize::from(q.drive);
        if drive >= gr.classes.len() {
            return None;
        }
        let n = q.sinks.len();
        if n == 0
            || out.sink[0].len() != n
            || out.sink[1].len() != n
            || q.sinks
                .iter()
                .any(|s| !(s.cap_ff[0].is_finite() && s.cap_ff[1].is_finite()))
        {
            return None;
        }
        let placed = q.driver_at.is_some() && q.sinks.iter().all(|s| s.at.is_some());
        if self.knobs.variant == Variant::ClusterTree
            && placed
            && let Some(r) = self.cluster_net(gr, drive, q, out)
        {
            return r;
        }
        match q.wire {
            BufWire::Tree(t) => self.tree_net(gr, drive, q, t, out),
            BufWire::Bound { total_um, path_um } => {
                self.bound_net(gr, drive, q, total_um, path_um, out)
            }
            BufWire::None => self.point_net(gr, drive, q, out),
        }
    }

    fn fingerprint(&self) -> u64 {
        self.fp()
    }

    fn drive_class_of(
        &self,
        m: &dyn crate::StageModel,
        group: u8,
        cell: sc_core::id::LibCellId,
        out_pin: u16,
        at: sc_core::geom::Point,
    ) -> Result<Option<u8>, sc_api::diag::Diagnostic> {
        Characterised::drive_class_of(self, m, group, cell, out_pin, at)
    }

    fn ideal_drive_class(&self, group: u8) -> Option<u8> {
        // The ratio to the smallest positive slope: the class of the lowest drive resistance.
        self.drive_class(group, f64::MIN_POSITIVE)
    }
}
