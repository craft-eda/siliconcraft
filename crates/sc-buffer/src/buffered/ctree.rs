//! The cluster-tree variant (ours, no source): the levels of the stage `buffer`'s clustering
//! ([`Cx::order`] and [`Cx::cut`], no clusterer of its own), each level's stages timed from the
//! characterised numbers.
//!
//! A level is cut while its terminals do not fit one stage of the largest cell at the driver,
//! and stops when every cluster holds one terminal; each cluster's buffer is the one
//! `choose::pick` gives it, as the stage `buffer`'s level step. The cut sees
//! the characterised stage ([`TableStage`]: the cell's linear fits in the load, the wire's
//! capacitance per unit length over the Steiner tree of the stage, no wire delay) instead of a
//! stage model call per candidate. A sink's hop is the top leg from the driver (the class
//! table at the Manhattan distance, as the per-sink rule) plus, per level below, the cluster
//! buffer's stage at its load and its leg to the member (the largest cell's table). One
//! clustering per net; its memory is the net's terminals.

#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "the letters of the model (b a cell, c a class, k repeaters, l a length, s a slew); \
              loops over the two edges index several arrays"
)]

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_core::id::LibCellId;
use sc_steiner::{Lut, SteinerKnobs, steiner};

use super::characterise::{Characterised, Group};
use super::eval::Hop;
use super::{BufNetEst, BufNetIn, BufOut, BufSink, NET_WIDE, SinkEst};
use crate::choose::{Stage, by_area, largest, pick};
use crate::cluster::{Cx, centroid};
use crate::stage::{
    BufferCell, BuildKnobs, SinkWire, Src, StageDetail, StageModel, StageSink, Term,
};

/// The most levels of a cluster tree.
pub const MAX_LEVELS: usize = 64;

/// A stage made of the characterised numbers of a group.
pub(super) struct TableStage<'a> {
    pub gr: &'a Group,
    pub lut: Option<&'static Lut>,
    pub steiner: SteinerKnobs,
}

impl TableStage<'_> {
    fn detail(&self, cell: LibCellId, at: Point, sinks: &[StageSink]) -> StageDetail {
        let Some(ch) = self.gr.chains.iter().find(|c| c.cell == cell) else {
            return StageDetail {
                load_ff: [f64::NAN; 2],
                delay_ps: [f64::NAN; 2],
                out_slew_ps: [f64::NAN; 2],
                sink: [Vec::new(), Vec::new()],
            };
        };
        let mut load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        if let (true, Some(lut)) = (self.gr.wire_ff_per_dbu > 0.0, self.lut) {
            let len = wire_len(at, sinks.iter().map(|s| s.at), &self.steiner, lut);
            load += self.gr.wire_ff_per_dbu * len;
        }
        let mut d = StageDetail {
            load_ff: [load; 2],
            delay_ps: [0.0; 2],
            out_slew_ps: [0.0; 2],
            sink: [Vec::new(), Vec::new()],
        };
        for e in 0..2 {
            d.delay_ps[e] = ch.drive0_ps[e] + ch.drive_ps_per_ff[e] * load;
            d.out_slew_ps[e] = ch.dslew0_ps[e] + ch.dslew_ps_per_ff[e] * load;
            d.sink[e] = vec![
                SinkWire {
                    delay_ps: 0.0,
                    slew_ps: d.out_slew_ps[e],
                };
                sinks.len()
            ];
        }
        d
    }
}

impl StageModel for TableStage<'_> {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        Ok(self.detail(cell, at, sinks))
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        Ok(self.detail(cell, at, sinks))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
}

/// The Steiner length of `at` and `pts` in database units.
#[allow(clippy::cast_precision_loss, reason = "a length below 2^53")]
fn wire_len(at: Point, pts: impl Iterator<Item = Point>, k: &SteinerKnobs, lut: &Lut) -> f64 {
    let mut pins = vec![(at, 0_u32)];
    for (i, p) in pts.enumerate() {
        pins.push((p, u32::try_from(i + 1).unwrap_or(u32::MAX)));
    }
    if pins.len() < 2 {
        return 0.0;
    }
    steiner(&pins, k, lut).length() as f64
}

#[allow(
    clippy::cast_precision_loss,
    reason = "a Manhattan distance below 2^33"
)]
fn manhattan(a: Point, b: Point) -> f64 {
    ((i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()) as f64
}

/// One level of a cluster tree: its terminals and their clusters (indices into `terms`).
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    /// The terminals of the level.
    pub terms: Vec<Term>,
    /// The clusters, in the order of the cut.
    pub clusters: Vec<Vec<usize>>,
    /// Per cluster the buffer `choose::pick` gives it (an index into the group's chains, the
    /// cells the characterisation kept); `None` for a cluster of one terminal, which passes
    /// through.
    pub buffer: Vec<Option<usize>>,
}

impl Characterised {
    /// The terminal of sink `i` at level 0: at its place, its larger capacitance, fanout 1, no
    /// transition limit and no required time.
    fn sink_term(i: usize, at: Point, s: &BufSink) -> Term {
        Term {
            src: Src::Buf(u32::try_from(i).unwrap_or(u32::MAX)),
            at,
            cap_ff: s.cap_ff[0].max(s.cap_ff[1]),
            fanout: 1.0,
            max_trans: f64::INFINITY,
            q_ps: 0.0,
            timed: true,
            pts: None,
        }
    }

    /// The levels of the cluster tree of `sinks` driven from `driver_at` in group `g`, `None`
    /// without places or without a group.
    ///
    /// # Errors
    /// None in practice: the characterised stage does not fail.
    pub fn cluster_levels(
        &self,
        g: u8,
        driver_at: Point,
        sinks: &[BufSink],
    ) -> Result<Option<Vec<Level>>, Diagnostic> {
        let Some(gr) = self.group(g) else {
            return Ok(None);
        };
        let mut terms = Vec::with_capacity(sinks.len());
        for (i, s) in sinks.iter().enumerate() {
            let Some(at) = s.at else {
                return Ok(None);
            };
            terms.push(Self::sink_term(i, at, s));
        }
        self.levels_of(gr, driver_at, terms).map(Some)
    }

    /// The buffer cells of the group's chains, and the largest of them.
    fn chain_cells(&self, gr: &Group) -> (Vec<BufferCell>, usize) {
        let cells: Vec<BufferCell> = gr
            .chains
            .iter()
            .map(|c| self.cells[c.idx].clone())
            .collect();
        let big = largest(&cells);
        (cells, big)
    }

    fn build_knobs(&self) -> BuildKnobs {
        BuildKnobs {
            share: self.knobs.share,
            gain: self.knobs.gain,
            max_fanout: f64::INFINITY,
            logical: false,
            steiner: self.knobs.steiner,
            full: false,
            critical_slack: 0.0,
            vg: false,
            dp_sinks: 0,
            step_dbu: 0,
            segments: 0,
            punch: false,
            curve_terms: self.knobs.curve_terms,
        }
    }

    fn levels_of(
        &self,
        gr: &Group,
        entry: Point,
        mut terms: Vec<Term>,
    ) -> Result<Vec<Level>, Diagnostic> {
        let Some(lut) = self.lut else {
            return Ok(Vec::new());
        };
        let (cells, big) = self.chain_cells(gr);
        let knobs = self.build_knobs();
        let model = TableStage {
            gr,
            lut: Some(lut),
            steiner: self.knobs.steiner,
        };
        let cx = Cx {
            model: &model,
            bmax: &cells[big],
            knobs: &knobs,
            lut,
        };
        let order_a = by_area(&cells);
        let mut levels = Vec::new();
        while levels.len() < MAX_LEVELS && !Self::top_fits(&cx, entry, &terms)? {
            let order = cx.order(entry, &terms);
            let clusters = cx.cut(&terms, &order)?;
            if clusters.iter().all(|c| c.len() == 1) {
                break;
            }
            let mut next = Vec::with_capacity(clusters.len());
            let mut buffer = Vec::with_capacity(clusters.len());
            for (j, c) in clusters.iter().enumerate() {
                if let [one] = c.as_slice() {
                    next.push(terms[*one].clone());
                    buffer.push(None);
                } else {
                    // The buffer of the cluster as the stage `buffer`'s level step picks it.
                    let at = centroid(c.iter().map(|&i| terms[i].at));
                    let mut sinks = Vec::with_capacity(c.len());
                    for &i in c {
                        terms[i].sinks_into(&mut sinks);
                    }
                    let st = Stage {
                        at,
                        sinks: &sinks,
                        fanout: c.iter().map(|&i| terms[i].fanout).sum(),
                        min_trans: c
                            .iter()
                            .map(|&i| terms[i].max_trans)
                            .fold(f64::INFINITY, f64::min),
                    };
                    let bi = pick(&cx, &cells, &order_a, big, &st)?;
                    let src = Src::Buf(u32::try_from(j).unwrap_or(u32::MAX));
                    next.push(cells[bi].input_term(src, at, 0.0));
                    buffer.push(Some(bi));
                }
            }
            levels.push(Level {
                terms,
                clusters,
                buffer,
            });
            terms = next;
        }
        levels.push(Level {
            clusters: (0..terms.len()).map(|i| vec![i]).collect(),
            buffer: vec![None; terms.len()],
            terms,
        });
        Ok(levels)
    }

    /// Whether `terms` fit one stage of the largest cell at `entry`: the pin load, the fanout,
    /// the load with the wire and the slew, as the stage `buffer`'s top stage.
    fn top_fits(cx: &Cx<'_>, entry: Point, terms: &[Term]) -> Result<bool, Diagnostic> {
        let cap: f64 = terms.iter().map(|t| t.cap_ff).sum();
        let fo: f64 = terms.iter().map(|t| t.fanout).sum();
        if cap > cx.cap_limit() || fo > cx.fanout_limit() {
            return Ok(false);
        }
        let mut sinks = Vec::with_capacity(terms.len());
        for t in terms {
            t.sinks_into(&mut sinks);
        }
        let est = cx.model.estimate(
            cx.bmax.cell,
            cx.bmax.out_at(entry),
            &sinks,
            cx.in_slew(cx.bmax),
        )?;
        let mt = terms
            .iter()
            .map(|t| t.max_trans)
            .fold(f64::INFINITY, f64::min);
        Ok(est.load_ff <= cx.cap_limit() && est.worst_slew_ps <= cx.trans_limit(mt))
    }

    /// The cluster tree of a placed net; `None` (outer) when it does not apply.
    #[allow(clippy::too_many_lines, reason = "one pass over the levels, in order")]
    #[allow(
        clippy::option_option,
        reason = "outer: whether the variant applies; inner: the selection"
    )]
    pub(super) fn cluster_net(
        &self,
        gr: &Group,
        drive: usize,
        q: &BufNetIn<'_>,
        out: &mut BufOut<'_>,
    ) -> Option<Option<BufNetEst>> {
        let entry = q.driver_at?;
        let levels = self.cluster_levels(q.group, entry, q.sinks).ok()??;
        if levels.len() < 2 {
            return None;
        }
        let lut = self.lut?;
        let (cells, _) = self.chain_cells(gr);
        let dclass = &gr.classes[drive];
        let model = TableStage {
            gr,
            lut: Some(lut),
            steiner: self.knobs.steiner,
        };
        let n = q.sinks.len();
        // Per sink: its terminal index at the current level and its delay so far below it.
        let mut idx: Vec<usize> = (0..n).collect();
        let mut below = vec![[0.0_f64; 2]; n];
        let mut slew = vec![[f64::NAN; 2]; n];
        let mut per_um = vec![[f64::NAN; 2]; n];
        let mut buffers = 0_u32;
        let mut area = 0.0_f64;
        for lv in &levels[..levels.len() - 1] {
            let mut up = vec![0_usize; lv.terms.len()];
            let mut cost = vec![[0.0_f64; 2]; lv.terms.len()];
            let mut legs = vec![([0.0_f64; 2], [0.0_f64; 2], [0.0_f64; 2]); lv.terms.len()];
            let mut multi = vec![false; lv.terms.len()];
            for (j, c) in lv.clusters.iter().enumerate() {
                for &i in c {
                    up[i] = j;
                }
                let Some(bi) = lv.buffer[j] else {
                    continue;
                };
                let bclass = &gr.classes[bi];
                buffers = buffers.saturating_add(1);
                area += cells[bi].area_um2;
                let at = centroid(c.iter().map(|&i| lv.terms[i].at));
                let mut sinks = Vec::new();
                for &i in c {
                    lv.terms[i].sinks_into(&mut sinks);
                }
                let st = model
                    .stage_detail(cells[bi].cell, cells[bi].out_at(at), &sinks, 0.0)
                    .ok()?;
                for &i in c {
                    let lk = self.look(gr, bclass, manhattan(at, lv.terms[i].at));
                    multi[i] = true;
                    for e in 0..2 {
                        cost[i][e] = st.delay_ps[e]
                            + lk.v.delay0[e]
                            + lk.v.per_slew[e] * st.out_slew_ps[e]
                            + lk.v.last[e] * (lv.terms[i].cap_ff - gr.c_ref);
                        legs[i].0[e] = lk.v.slew[e];
                        legs[i].1[e] = lk.per_um[e];
                    }
                }
            }
            for s in 0..n {
                let i = idx[s];
                if multi[i] {
                    for e in 0..2 {
                        below[s][e] += cost[i][e];
                    }
                    if slew[s][0].is_nan() {
                        slew[s] = legs[i].0;
                        per_um[s] = legs[i].1;
                    }
                }
                idx[s] = up[i];
            }
        }
        let top = &levels[levels.len() - 1];
        let mut hops = Vec::with_capacity(n);
        for (s, sk) in q.sinks.iter().enumerate() {
            let t = &top.terms[idx[s]];
            let lk = self.look(gr, dclass, manhattan(entry, t.at));
            let direct = slew[s][0].is_nan();
            let ul = self.look(gr, dclass, manhattan(entry, sk.at?));
            let mut h = Hop {
                est: [SinkEst::default(); 2],
                b: [(0.0, 0.0); 2],
                u: [(0.0, 0.0); 2],
                feasible: lk.feasible,
                k0_feasible: ul.k0_feasible,
            };
            for e in 0..2 {
                let cap = if direct { sk.cap_ff[e] } else { t.cap_ff };
                let d0 = lk.v.delay0[e] + lk.v.last[e] * (cap - gr.c_ref) + below[s][e];
                h.b[e] = (d0, lk.v.per_slew[e]);
                h.u[e] = (
                    ul.k0.delay0[e] + ul.k0.last[e] * (sk.cap_ff[e] - gr.c_ref),
                    ul.k0.per_slew[e],
                );
                h.est[e] = super::eval::est(
                    d0,
                    lk.v.per_slew[e],
                    if direct { lk.v.slew[e] } else { slew[s][e] },
                    if direct { lk.per_um[e] } else { per_um[s][e] },
                );
            }
            hops.push(h);
        }
        let cw = gr.wire_ff_per_dbu;
        let top_cap: f64 = top.terms.iter().map(|t| t.cap_ff).sum();
        let load_b = [top_cap
            + cw * wire_len(
                entry,
                top.terms.iter().map(|t| t.at),
                &self.knobs.steiner,
                lut,
            ); 2];
        let all: Vec<Point> = q.sinks.iter().filter_map(|s| s.at).collect();
        let wire_u = cw * wire_len(entry, all.into_iter(), &self.knobs.steiner, lut);
        let mut load_u = [wire_u; 2];
        for sk in q.sinks {
            for e in 0..2 {
                load_u[e] += sk.cap_ff[e];
            }
        }
        if !self.select(gr, drive, &hops, load_b, load_u) {
            return Some(None);
        }
        for (i, h) in hops.iter().enumerate() {
            out.sink[0][i] = h.est[0];
            out.sink[1][i] = h.est[1];
        }
        out.area_at.clear();
        if area > 0.0 {
            out.area_at.push((NET_WIDE, area));
        }
        Some(Some(BufNetEst {
            driver_load_ff: load_b,
            buffers,
            area_um2: area,
        }))
    }
}
