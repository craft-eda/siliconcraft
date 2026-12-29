//! Topology edits patched into the graph in place: instances of plain cells added, removed or
//! alive again (a buffer insertion or removal, and the undo of either), nets added or taken
//! away by an undo, and pins of library cells connected otherwise (the timer's own
//! formulation; see the design page `incremental-timing`).
//!
//! A new pin becomes a vertex at the end of the graph, the arcs of its cell are made in
//! `.sclib` order, and the nets that changed get their driver, sinks and net arcs again. The
//! levels are then counted again from the vertices whose fan-in changed, as far as a level
//! changes (`relevel`). A new vertex takes a spare slot of its level when one is free and
//! stays in the overflow list of its level otherwise; a vertex whose level changed joins the
//! overflow list of its new level and keeps its ID, so no value moves. The fan-in and fan-out
//! of a vertex stay in source order and the sinks of a net in the order of `Graph::key`, so a
//! vertex is computed from the same inputs in the same order as in a fresh build.
//!
//! The patch keeps the clock network, the resolved constraints and the endpoints as they
//! were. Local rules judge the clock network and the endpoints (`Timer::kept`), and the log of
//! the queries judges the constraints (`Timer::resolution_changed`): only a hit resolves them
//! again on the new graph, and a difference in more than the pins of the lists of exceptions
//! (`incr::patch_res`) builds the timer again. So do a change the local rules find, a graph with
//! a broken loop, an edit that makes a loop and a net with two drivers (`Rebuild`).
//! When the vertices in overflow lists pass `timing.overflow_rebuild` of the live vertices,
//! the sync renumbers the graph in place after the patch (`incr::renumber`), keeping every
//! value; `Timer::update_full` renumbers a graph with any overflow.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_db::{PinRole, Snapshot};
use sc_kernel::Job;

use super::dirty::{Rebuild, Topo};
use super::why::TopoSite;
use crate::cons::fault::fault;
use crate::cons::log::EditObject;
use crate::delay::ArcModel;
use crate::graph::{ArcKind, Graph, NO_PIN, NONE};
use crate::prop::{NAN_DELAY, NetLoad, VInfo};
use crate::source::netlist::NetlistSource;
use crate::source::rejoin::NetEdit;
use crate::source::{ObjRef, PinKind, SrcPin, SrcPinRec};
use crate::timer::{SPARE_INFO, Timer, invariant};
use crate::types::{ArcId, NetIdx, VertexId};

/// What a topology edit adds, removes and touches that the queries of the constraints can see.
#[derive(Default)]
struct Delta {
    /// The cells, pins and nets the edit adds or removes, with the names a lookup finds them
    /// by and the attributes a filter reads (`cons::log`).
    objs: Vec<EditObject>,
    /// The objects the edit removes.
    gone: Vec<ObjRef>,
    /// The pins that moved onto another net or off any net.
    shifted: Vec<ObjRef>,
    /// The cells of the instances the edit connected otherwise, and the cells and pins of the
    /// instances it added.
    touched: Vec<ObjRef>,
}

/// The vertices a topology edit touched, for the local rules of `Timer::kept`.
struct Touched<'a> {
    /// The flat nets a pin was added to, removed from or moved off or onto.
    nets: &'a BTreeSet<u32>,
    /// The vertices of the pins that moved onto another net or off any net (their old net is
    /// in `nets`, their new one too when they have one).
    shifted: &'a [u32],
    /// The vertices of the removed cells.
    gone: &'a [u32],
    /// The new vertices, in their slots.
    fresh: &'a [u32],
    /// The vertices whose fan-in changed.
    fanin: &'a BTreeSet<u32>,
    /// The vertices whose level changed.
    moved: &'a BTreeSet<u32>,
}

/// What a topology patch did.
pub(crate) enum Patched {
    /// The graph is patched: the vertices whose inputs changed and the nets whose pins
    /// changed, to mark.
    Done {
        /// Vertices to compute again.
        verts: Vec<u32>,
        /// Nets whose load and wire model to compute again.
        nets: Vec<u32>,
    },
    /// The timer must be built again.
    Rebuild(Rebuild),
}

/// Whether arc `a` counts for the levels: not cut, not a check, and not disabled, unless
/// constant propagation disabled it (a build levelises before that pass, `Graph::prop_off`).
fn counts(g: &Graph, a: usize) -> bool {
    !g.arcs.cut[a]
        && !matches!(g.arcs.kind[a], ArcKind::Check(_))
        && (!g.arcs.disabled[a] || g.prop_off.binary_search(&id32(a)).is_ok())
}

/// Resizes `v` to `n` items, growing its capacity by exactly what is missing: the arrays of the
/// timer are exact copies after a renumbering, and the growth of `resize` would double each.
fn grow<T: Clone>(v: &mut Vec<T>, n: usize, fill: T) {
    if n > v.len() {
        v.reserve_exact(n - v.len());
    }
    v.resize(n, fill);
}

fn id32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(NONE)
}

impl Graph {
    /// Sets the level of vertex `v` to `l`, moving it to or from the overflow list of its
    /// level, and adds empty levels at the end when `l` is past them.
    fn set_level(&mut self, v: u32, l: u32) {
        let old = self.vlevel[v as usize];
        if old != NONE {
            self.overflow[old as usize].remove(&v);
        }
        while self.levels() <= l as usize {
            let end = self.level_start.last().copied().unwrap_or(0);
            if self.level_start.is_empty() {
                self.level_start.push(0);
            }
            self.level_start.push(end);
            self.overflow.push(BTreeSet::new());
            self.free.push(BTreeSet::new());
        }
        self.vlevel[v as usize] = l;
        if self.range_level(v) != Some(l as usize) {
            self.overflow[l as usize].insert(v);
        }
    }

    /// Takes arc `a` out of the fan-out of its start and the fan-in of its end, and disables
    /// it: it is no arc of the graph any more.
    fn drop_arc(&mut self, a: ArcId) {
        let ai = a.0 as usize;
        let (u, v) = (self.arcs.from[ai] as usize, self.arcs.to[ai] as usize);
        let out: Vec<ArcId> = self
            .fanout
            .row(u)
            .iter()
            .copied()
            .filter(|&b| b != a)
            .collect();
        self.fanout.set(u, out);
        let inn: Vec<ArcId> = self
            .fanin
            .row(v)
            .iter()
            .copied()
            .filter(|&b| b != a)
            .collect();
        self.fanin.set(v, inn);
        self.arcs.disabled[ai] = true;
    }

    /// As [`Graph::drop_arc`] for `arcs`, which all start at one vertex: the fan-out row of the
    /// start is filtered once, not once per arc.
    fn drop_net_arcs(&mut self, arcs: &[ArcId]) {
        let Some(first) = arcs.first() else {
            return;
        };
        let u = self.arcs.from[first.0 as usize] as usize;
        let gone: BTreeSet<u32> = arcs.iter().map(|a| a.0).collect();
        let out: Vec<ArcId> = self
            .fanout
            .row(u)
            .iter()
            .copied()
            .filter(|b| !gone.contains(&b.0))
            .collect();
        self.fanout.set(u, out);
        for &a in arcs {
            let ai = a.0 as usize;
            debug_assert_eq!(self.arcs.from[ai] as usize, u, "the arcs of one net");
            let v = self.arcs.to[ai] as usize;
            let inn: Vec<ArcId> = self
                .fanin
                .row(v)
                .iter()
                .copied()
                .filter(|&b| b != a)
                .collect();
            self.fanin.set(v, inn);
            self.arcs.disabled[ai] = true;
        }
    }

    /// Makes room for `n` more arcs and `models` more models, exactly: the arrays of the graph are exact
    /// copies after a renumbering, and the growth of a push would double each of them.
    fn reserve_arcs(&mut self, n: usize, models: usize) {
        self.arcs.from.reserve_exact(n);
        self.arcs.to.reserve_exact(n);
        self.arcs.kind.reserve_exact(n);
        self.arcs.disabled.reserve_exact(n);
        self.arcs.cut.reserve_exact(n);
        self.models.reserve_exact(models);
    }

    /// Adds an arc and returns its ID. The caller puts it into the fan-in and fan-out.
    fn push_arc(&mut self, from: u32, to: u32, kind: ArcKind, disabled: bool) -> ArcId {
        let a = ArcId(id32(self.arcs.len()));
        self.arcs.from.push(from);
        self.arcs.to.push(to);
        self.arcs.kind.push(kind);
        self.arcs.disabled.push(disabled);
        self.arcs.cut.push(false);
        a
    }

    /// Puts the net arcs `new` into the fan-out of `u` in source order: the arcs that are no
    /// net arcs first, as they are, then the net arcs by the source pin of their sink.
    fn add_fanout(&mut self, u: u32, new: &[ArcId]) {
        let mut row = self.fanout.row(u as usize).to_vec();
        row.extend_from_slice(new);
        row.sort_by_key(|b| match self.arcs.kind[b.0 as usize] {
            ArcKind::Net(_) => (1, self.vertex_src[self.arcs.to[b.0 as usize] as usize]),
            _ => (0, SrcPin(0)),
        });
        self.fanout.set(u as usize, row);
    }

    /// Takes vertex `v` out of the graph: its slot becomes spare (free when it lies in a level
    /// range). Its arcs must be gone.
    fn kill(&mut self, v: u32) {
        let l = self.vlevel[v as usize];
        if l != NONE {
            self.overflow[l as usize].remove(&v);
        }
        self.vlevel[v as usize] = NONE;
        let p = self.vertex_src[v as usize];
        if let Some(x) = self.src_vertex.get_mut(p.0 as usize)
            && *x == v
        {
            *x = NONE;
        }
        self.vertex_src[v as usize] = NO_PIN;
        if let Some(rl) = self.range_level(v) {
            self.free[rl].insert(v);
        }
    }

    /// Gives vertex `v` the ID `t`, a spare slot or an earlier slot at the end: its arcs, its
    /// rows, its net (`net`) and its source pin follow.
    fn rename(&mut self, v: u32, t: u32, net: Option<u32>) {
        let (vi, ti) = (v as usize, t as usize);
        for &a in &self.fanin.row(vi).to_vec() {
            self.arcs.to[a.0 as usize] = t;
        }
        for &a in &self.fanout.row(vi).to_vec() {
            self.arcs.from[a.0 as usize] = t;
        }
        let (fi, fo) = (self.fanin.row(vi).to_vec(), self.fanout.row(vi).to_vec());
        self.fanin.set(ti, fi);
        self.fanin.set(vi, Vec::new());
        self.fanout.set(ti, fo);
        self.fanout.set(vi, Vec::new());
        if let Some(n) = net {
            let n = n as usize;
            if self.nets.driver[n] == v {
                self.nets.driver[n] = t;
            }
            let row: Vec<u32> = self
                .nets
                .sinks
                .row(n)
                .iter()
                .map(|&s| if s == v { t } else { s })
                .collect();
            self.nets.sinks.set(n, row);
        }
        let p = self.vertex_src[vi];
        self.vertex_src[ti] = p;
        self.vertex_src[vi] = NO_PIN;
        self.src_vertex[p.0 as usize] = t;
        let l = self.vlevel[vi];
        self.overflow[l as usize].remove(&v);
        self.vlevel[vi] = NONE;
        self.vlevel[ti] = l;
        if self.range_level(t) != Some(l as usize) {
            self.overflow[l as usize].insert(t);
        }
    }

    /// Counts the levels again from `seeds` as far as a level changes, and returns the
    /// vertices whose level changed with the level each had before. A vertex is taken in the order of its level, its level
    /// is one more than the highest level of its counting fan-in (0 with none), and a change
    /// queues its counting fan-out. Without a loop a vertex is taken about once; `None` when
    /// the steps pass twice the number of live vertices and seeds, which a loop the edit made
    /// does (its levels climb round it). The cap is conservative: an edit without a loop that
    /// takes more steps builds again too, which is correct and only slower. One charge of
    /// `job` per step.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    fn relevel(
        &mut self,
        seeds: &BTreeSet<u32>,
        job: &Job,
    ) -> Result<Option<BTreeMap<u32, u32>>, Diagnostic> {
        let mut steps = 2 * (self.live() + seeds.len());
        let mut work: BTreeSet<(u32, u32)> = seeds
            .iter()
            .filter(|&&v| self.is_live(v))
            .map(|&v| (self.vlevel[v as usize], v))
            .collect();
        let mut moved = BTreeMap::new();
        while let Some((l, v)) = work.pop_first() {
            if self.vlevel[v as usize] != l {
                continue;
            }
            job.charge(1)?;
            let Some(left) = steps.checked_sub(1) else {
                return Ok(None);
            };
            steps = left;
            let new = self
                .fanin
                .row(v as usize)
                .iter()
                .map(|a| a.0 as usize)
                .filter(|&a| counts(self, a))
                .map(|a| self.vlevel[self.arcs.from[a] as usize] + 1)
                .max()
                .unwrap_or(0);
            if new == l {
                continue;
            }
            self.set_level(v, new);
            moved.entry(v).or_insert(l);
            for &a in self.fanout.row(v as usize) {
                let ai = a.0 as usize;
                if counts(self, ai) {
                    let t = self.arcs.to[ai];
                    work.insert((self.vlevel[t as usize], t));
                }
            }
        }
        Ok(Some(moved))
    }
}

/// The new state of one net: its driver, its sinks in source order and whether it is a
/// constant.
struct NetPins {
    driver: Option<u32>,
    sinks: Vec<u32>,
    tie: bool,
}

/// Where a patch of a net records what it changed.
struct Changes<'a> {
    /// The vertices whose fan-in changed.
    fanin: &'a mut BTreeSet<u32>,
    /// The starts of the arcs that went or came: their required times change.
    starts: &'a mut BTreeSet<u32>,
    /// The arcs that became disabled: they have no delay.
    reset: &'a mut Vec<ArcId>,
}

/// Gives net `n` of `g` the driver, sinks and constant of `np`: its net arcs from a driver
/// that stays are kept for the sinks that stay, the others go and new ones are made.
/// `drives` is the net each vertex drives. A net arc is disabled when the net is a constant
/// or its sink has a case value (`Graph::sink_const`), and a constant net keeps its value.
fn set_net(g: &mut Graph, drives: &mut [u32], n: u32, np: &NetPins, ch: &mut Changes<'_>) {
    let ni = n as usize;
    let old = g.nets.driver[ni];
    let old_arcs: Vec<ArcId> = if old != NONE && g.is_live(old) {
        g.fanout
            .row(old as usize)
            .iter()
            .copied()
            .filter(|a| g.arcs.kind[a.0 as usize] == ArcKind::Net(NetIdx(n)))
            .collect()
    } else {
        Vec::new()
    };
    let keep = old != NONE && np.driver == Some(old);
    let mut have: BTreeSet<u32> = BTreeSet::new();
    // The sinks as a set: a net of many sinks must not scan its list for each arc.
    let now: BTreeSet<u32> = if keep {
        np.sinks.iter().copied().collect()
    } else {
        BTreeSet::new()
    };
    let mut dropped: Vec<ArcId> = Vec::new();
    for a in old_arcs {
        let ai = a.0 as usize;
        let s = g.arcs.to[ai];
        if keep && now.contains(&s) {
            have.insert(s);
            let off = np.tie || g.sink_const.binary_search(&s).is_ok();
            if g.arcs.disabled[ai] != off {
                g.arcs.disabled[ai] = off;
                ch.fanin.insert(s);
                ch.starts.insert(old);
                ch.reset.push(a);
            }
        } else {
            ch.fanin.insert(s);
            ch.starts.insert(g.arcs.from[ai]);
            dropped.push(a);
        }
    }
    g.drop_net_arcs(&dropped);
    if let Some(d) = np.driver {
        let mut new = Vec::new();
        for &s in &np.sinks {
            if have.contains(&s) {
                continue;
            }
            let off = np.tie || g.sink_const.binary_search(&s).is_ok();
            // A disabled new arc would be one of constant propagation, which counts for the
            // levels (`Graph::prop_off`); the rule for constants builds again before that.
            debug_assert!(!off, "a new net arc of a constant net or a case value");
            let a = g.push_arc(d, s, ArcKind::Net(NetIdx(n)), off);
            let mut inn = g.fanin.row(s as usize).to_vec();
            inn.push(a);
            g.fanin.set(s as usize, inn);
            new.push(a);
            ch.fanin.insert(s);
        }
        if !new.is_empty() {
            g.add_fanout(d, &new);
            ch.starts.insert(d);
        }
    }
    g.nets.driver[ni] = np.driver.unwrap_or(NONE);
    g.nets.val[ni] = np.tie && g.nets.tie[ni] && g.nets.val[ni];
    g.nets.tie[ni] = np.tie;
    g.nets.sinks.set(ni, np.sinks.clone());
    if old != NONE && Some(old) != np.driver && drives.get(old as usize) == Some(&n) {
        drives[old as usize] = NONE;
    }
    if let Some(d) = np.driver {
        drives[d as usize] = n;
    }
}

/// What a topology edit moves besides the nets, for `Timer::remap_nets`: the vertices that
/// go and the first port number before and after the edit.
struct Moved<'a> {
    gone: &'a [u32],
    old_base: u32,
    new_base: u32,
}

/// The state of a dissolved net, read before its slot is taken.
struct Dissolved {
    /// Its old index.
    old: u32,
    driver: u32,
    sinks: Vec<u32>,
    tie: bool,
    val: bool,
}

impl Timer {
    /// Whether vertex `v` is a bidirectional cell pin that a cell arc drives, a pin that
    /// `bidir::expand` splits on a net that has a driver.
    fn pad_pin(&self, v: u32) -> bool {
        let i = &self.info[v as usize];
        i.kind == PinKind::CellInOut
            && i.cell.is_some_and(|id| {
                crate::graph::bidir::lib_pin_driven(
                    &self.sv[self.cur].lib,
                    id.raw() as usize,
                    i.pin,
                )
            })
    }
}

/// The entries of `v` from `from` on start at `to`, and those between are `fill` (or dropped
/// when `to` is lower).
fn move_tail<T: Clone>(v: &mut Vec<T>, from: usize, to: usize, fill: T) {
    let tail = v.split_off(from.min(v.len()));
    v.resize(to, fill);
    v.extend(tail);
}

impl Timer {
    /// Gives the nets of the graph and every table indexed by flat net the numbering `map`
    /// (the new index of each old flat net, `NONE` for a dissolved one) of `count` flat nets.
    /// A dissolved net leaves an empty slot. One pass over the nets, their sinks, the arcs, the
    /// vertices and the objects of the query log.
    fn renumber_nets(&mut self, map: &[u32], count: usize) {
        let g = &mut self.graph;
        let mut from = vec![NONE; count];
        for (i, &j) in map.iter().enumerate() {
            if j != NONE {
                from[j as usize] = id32(i);
            }
        }
        let pick = |v: &[u32], i: u32, none: u32| {
            if i == NONE { none } else { v[i as usize] }
        };
        let pickb = |v: &[bool], i: u32| i != NONE && v[i as usize];
        g.nets.name_id = from
            .iter()
            .map(|&i| pick(&g.nets.name_id, i, NONE))
            .collect();
        g.nets.driver = from
            .iter()
            .map(|&i| pick(&g.nets.driver, i, NONE))
            .collect();
        g.nets.tie = from.iter().map(|&i| pickb(&g.nets.tie, i)).collect();
        g.nets.val = from.iter().map(|&i| pickb(&g.nets.val, i)).collect();
        g.nets.sinks = g.nets.sinks.permuted(&from);
        for st in &mut self.sv {
            st.loads = from
                .iter()
                .map(|&i| {
                    if i == NONE {
                        NetLoad::default()
                    } else {
                        st.loads[i as usize]
                    }
                })
                .collect();
        }
        self.bufnets.renumber(&from);
        if let Some(w) = &mut self.wire {
            w.nets = from
                .iter()
                .map(|&i| {
                    if i == NONE {
                        None
                    } else {
                        w.nets.get(i as usize).cloned().flatten()
                    }
                })
                .collect();
            let mut f: Vec<(u32, crate::wire::Fallback)> = std::mem::take(&mut w.fallbacks)
                .into_iter()
                .filter_map(|(n, x)| {
                    map.get(n as usize)
                        .copied()
                        .filter(|&j| j != NONE)
                        .map(|j| (j, x))
                })
                .collect();
            f.sort_by_key(|x| x.0);
            w.fallbacks = f;
        }
        for k in &mut g.arcs.kind {
            if let ArcKind::Net(NetIdx(i)) = *k
                && let Some(&j) = map.get(i as usize)
                && j != NONE
            {
                *k = ArcKind::Net(NetIdx(j));
            }
        }
        for d in &mut self.drives {
            if *d != NONE {
                *d = map.get(*d as usize).copied().unwrap_or(NONE);
            }
        }
        // A fallback names its net; one of a dissolved net is found again when its
        // vertex, on a created net, is computed again.
        for st in &mut self.sv {
            for list in st
                .v_fallbacks
                .values_mut()
                .chain(st.ct.found.values_mut().map(|f| &mut f.fallbacks))
                .chain(st.ct.counted_by_data.values_mut().map(|f| &mut f.fallbacks))
            {
                for x in list {
                    if let Some(&j) = map.get(x.1 as usize)
                        && j != NONE
                    {
                        x.1 = j;
                    }
                }
            }
        }
        self.qlog.renumber_nets(map);
        self.stats.nets_renumbered += map.len() as u64;
    }

    /// Moves the nets that a split added, which follow the flat nets, from `flat_old` to `count`
    /// when the flat nets keep their numbers and their count changes. The work is the nets of
    /// the split, their sinks and the arcs out of their drivers, not the design: every table
    /// indexed by net moves its tail, and the entries that name one of those nets (the arcs, the
    /// drivers, the fallbacks of the vertices of the net) are found through the net.
    fn shift_pad_nets(&mut self, edit: &NetEdit, flat_old: usize, count: usize) {
        let pads = self.graph.pad_nets.len();
        let (lo, hi) = (flat_old, flat_old + pads);
        let sh = |x: u32| {
            if (lo..hi).contains(&(x as usize)) {
                id32(x as usize - lo + count)
            } else {
                x
            }
        };
        // The fallbacks of the dissolved nets go, in the numbering before the move.
        if let Some(w) = &mut self.wire
            && !edit.dissolved.is_empty()
        {
            w.fallbacks
                .retain(|f| edit.dissolved.binary_search(&f.0).is_err());
        }
        if count != flat_old {
            // What names the nets of the split, found through them: a vertex has the arcs and
            // fallbacks of its own net (the sinks of a net and its driver).
            let g = &self.graph;
            let mut verts: BTreeSet<u32> = BTreeSet::new();
            let mut arcs: Vec<ArcId> = Vec::new();
            let mut drivers: Vec<u32> = Vec::new();
            for j in lo..hi {
                let d = g.nets.driver[j];
                if d != NONE {
                    drivers.push(d);
                    verts.insert(d);
                    arcs.extend(
                        g.fanout
                            .row(d as usize)
                            .iter()
                            .copied()
                            .filter(|a| g.arcs.kind[a.0 as usize] == ArcKind::Net(NetIdx(id32(j)))),
                    );
                }
                verts.extend(g.nets.sinks.row(j).iter().copied());
            }
            for a in arcs {
                if let ArcKind::Net(NetIdx(i)) = self.graph.arcs.kind[a.0 as usize] {
                    self.graph.arcs.kind[a.0 as usize] = ArcKind::Net(NetIdx(sh(i)));
                }
            }
            for d in drivers {
                if self.drives[d as usize] != NONE {
                    self.drives[d as usize] = sh(self.drives[d as usize]);
                }
            }
            for st in &mut self.sv {
                for v in &verts {
                    for list in st
                        .v_fallbacks
                        .get_mut(v)
                        .into_iter()
                        .chain(st.ct.found.get_mut(v).map(|f| &mut f.fallbacks))
                        .chain(st.ct.counted_by_data.get_mut(v).map(|f| &mut f.fallbacks))
                    {
                        for x in list {
                            x.1 = sh(x.1);
                        }
                    }
                }
            }
            let g = &mut self.graph;
            move_tail(&mut g.nets.name_id, lo, count, NONE);
            move_tail(&mut g.nets.driver, lo, count, NONE);
            move_tail(&mut g.nets.tie, lo, count, false);
            move_tail(&mut g.nets.val, lo, count, false);
            g.nets.sinks.shift_tail(lo, count);
            for st in &mut self.sv {
                move_tail(&mut st.loads, lo, count, NetLoad::default());
            }
            if self.buffered.is_some() {
                self.bufnets.shift_tail(lo, count);
            }
            if let Some(w) = &mut self.wire {
                move_tail(&mut w.nets, lo, count, None);
                let at = w.fallbacks.partition_point(|f| (f.0 as usize) < lo);
                let mut tail = w.fallbacks.split_off(at);
                w.fallbacks
                    .truncate(w.fallbacks.partition_point(|f| (f.0 as usize) < count));
                for f in &mut tail {
                    f.0 = sh(f.0);
                }
                w.fallbacks.extend(tail);
            }
            for (j, e) in self.graph.pad_nets.iter_mut().enumerate() {
                e.1 = id32(count + j);
            }
            self.stats.nets_renumbered += pads as u64;
        }
    }

    /// Moves the nets of the graph and every table indexed by flat net to the numbering of
    /// the source after `edit` (`count` flat nets), and returns the vertices of the dissolved
    /// nets: the created nets take their pins from those, besides the pins that moved.
    ///
    /// A dissolved net is carried into the created net of its driver, the first that driver
    /// reaches: its driver, sinks and constant, and its net arcs, so the sinks that stay keep
    /// their arcs (`set_net` drops the others). Another dissolved net loses its net arcs here.
    /// A created net that carries none starts empty.
    ///
    /// The work is the dissolved and created nets when no flat net that stays moves
    /// (`edit.map` is `None`); otherwise one pass over the nets, their sinks, the arcs, the
    /// vertices and the objects of the query log, to number them again.
    #[allow(
        clippy::too_many_lines,
        reason = "the dissolved nets read, carried or dropped, then the created ones set, in order"
    )]
    fn remap_nets(
        &mut self,
        edit: &NetEdit,
        count: usize,
        moved: &Moved<'_>,
        ch: &mut Changes<'_>,
    ) -> Result<Vec<u32>, Diagnostic> {
        let nl = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a topology edit of a timer whose source is not a netlist"))?;
        let g = &mut self.graph;
        let old_len = g.nets.driver.len();
        let mut pool: Vec<u32> = Vec::new();
        let mut olds: Vec<Dissolved> = Vec::new();
        for &i in &edit.dissolved {
            let ii = i as usize;
            if ii >= old_len {
                continue;
            }
            let o = Dissolved {
                old: i,
                driver: g.nets.driver[ii],
                sinks: g.nets.sinks.row(ii).to_vec(),
                tie: g.nets.tie[ii],
                val: g.nets.val[ii],
            };
            pool.extend(
                (o.driver != NONE)
                    .then_some(o.driver)
                    .into_iter()
                    .chain(o.sinks.iter().copied())
                    .filter(|&v| g.is_live(v)),
            );
            olds.push(o);
        }
        // A fallback of a vertex that names a dissolved net goes; the vertex, on a created net,
        // finds it again when it is computed.
        for st in &mut self.sv {
            for v in &pool {
                if let Some(list) = st.v_fallbacks.get_mut(v) {
                    list.retain(|x| edit.dissolved.binary_search(&x.1).is_err());
                    if list.is_empty() {
                        st.v_fallbacks.remove(v);
                    }
                }
            }
        }
        let g = &mut self.graph;
        // Which dissolved net each created one carries.
        let created: BTreeMap<u32, u32> = edit.created.iter().copied().collect();
        let mut carried: BTreeMap<u32, usize> = BTreeMap::new();
        for (k, o) in olds.iter().enumerate() {
            let d = o.driver;
            // A driver that goes leaves with its arcs (the caller takes it out).
            let live = d != NONE && g.is_live(d) && !moved.gone.contains(&d);
            // The source numbers a port after the pin rows, which the edit may have moved.
            let pin = if live {
                let p = g.vertex_src[d as usize];
                if p.0 >= moved.old_base {
                    SrcPin(p.0 - moved.old_base + moved.new_base)
                } else {
                    p
                }
            } else {
                NO_PIN
            };
            let to = live
                .then(|| nl.net_of(pin))
                .flatten()
                .filter(|j| created.contains_key(j) && !carried.contains_key(j));
            if let Some(j) = to {
                carried.insert(j, k);
                continue;
            }
            if live {
                let arcs: Vec<ArcId> = g
                    .fanout
                    .row(d as usize)
                    .iter()
                    .copied()
                    .filter(|a| g.arcs.kind[a.0 as usize] == ArcKind::Net(NetIdx(o.old)))
                    .collect();
                for a in arcs {
                    ch.fanin.insert(g.arcs.to[a.0 as usize]);
                    ch.starts.insert(d);
                    g.drop_arc(a);
                }
                if self.drives.get(d as usize) == Some(&o.old) {
                    self.drives[d as usize] = NONE;
                }
            }
        }
        // The flat nets that stay, numbered again when they moved. The nets that a split added
        // follow the flat nets, so they move when the count of the flat nets changes.
        let pads = g.pad_nets.len();
        let flat_old = old_len - pads;
        if pads > 0 && edit.map.is_some() {
            let mut full: Vec<u32> = edit.map.clone().unwrap_or_default();
            full.extend((0..pads).map(|j| id32(count + j)));
            self.renumber_nets(&full, count + pads);
            let g = &mut self.graph;
            for (j, e) in g.pad_nets.iter_mut().enumerate() {
                e.0 = full.get(e.0 as usize).copied().unwrap_or(NONE);
                e.1 = id32(count + j);
            }
        } else if let Some(map) = &edit.map {
            self.renumber_nets(map, count);
        } else if pads > 0 {
            // The flat nets keep their numbers: only the nets of the split move.
            self.shift_pad_nets(edit, flat_old, count);
        } else {
            let g = &mut self.graph;
            g.nets.name_id.resize(count, NONE);
            g.nets.driver.resize(count, NONE);
            g.nets.tie.resize(count, false);
            g.nets.val.resize(count, false);
            for st in &mut self.sv {
                st.loads.resize(count, NetLoad::default());
            }
            if self.buffered.is_some() {
                self.bufnets.resize(count);
            }
            if let Some(w) = &mut self.wire
                && !edit.dissolved.is_empty()
            {
                w.nets.resize(count, None);
                w.fallbacks.retain(|f| {
                    (f.0 as usize) < count && edit.dissolved.binary_search(&f.0).is_err()
                });
            } else if let Some(w) = &mut self.wire {
                w.nets.resize(count, None);
            }
        }
        let g = &mut self.graph;
        // The created nets: empty, or with the dissolved net they carry.
        for &(j, root) in &edit.created {
            let ji = j as usize;
            g.nets.name_id[ji] = root;
            g.nets.driver[ji] = NONE;
            g.nets.tie[ji] = false;
            g.nets.val[ji] = false;
            g.nets.sinks.set(ji, Vec::new());
            for st in &mut self.sv {
                st.loads[ji] = NetLoad::default();
            }
            self.bufnets.clear_net(ji);
            if let Some(w) = &mut self.wire {
                w.nets[ji] = None;
            }
        }
        for (&j, &k) in &carried {
            let (o, ji) = (&olds[k], j as usize);
            g.nets.driver[ji] = o.driver;
            g.nets.sinks.set(ji, o.sinks.clone());
            g.nets.tie[ji] = o.tie;
            g.nets.val[ji] = o.val;
            for &a in g.fanout.row(o.driver as usize) {
                if g.arcs.kind[a.0 as usize] == ArcKind::Net(NetIdx(o.old)) {
                    g.arcs.kind[a.0 as usize] = ArcKind::Net(NetIdx(j));
                }
            }
            self.drives[o.driver as usize] = j;
        }
        Ok(pool)
    }

    /// Patches the topology edit `topo` of `snap` into the graph. See the module comment.
    ///
    /// # Errors
    /// `TIM0106` for a new pin that is not a pin of its cell; `TIM0001` when the source and
    /// the graph disagree.
    #[allow(
        clippy::too_many_lines,
        reason = "one step per table the patch keeps, in the order they depend on each other"
    )]
    pub(crate) fn apply_topology(
        &mut self,
        snap: &Snapshot,
        topo: &Topo,
        floorplan: bool,
        job: &Job,
    ) -> Result<Patched, Diagnostic> {
        job.check()?;
        if self.graph.loops {
            // Loop breaking depends on the whole graph.
            return Ok(Patched::Rebuild(Rebuild::Topology(TopoSite::GraphLoops)));
        }
        if !topo.nets_added.is_empty() && !topo.nets_removed.is_empty() {
            return Ok(Patched::Rebuild(Rebuild::Topology(
                TopoSite::NetsAddedAndRemoved,
            )));
        }
        let not_netlist = || invariant("a topology edit of a timer whose source is not a netlist");
        // Before the patch: the nets the changed pins were on, the constant nets among them
        // and the vertices that go.
        // In the old numbering of the flat nets until the source is patched.
        let mut nets_old: BTreeSet<u32> = BTreeSet::new();
        let mut changed_old: BTreeSet<u32> = BTreeSet::new();
        // The nets that a pin of a reconnected cell leaves (the old nets of the pins whose
        // design net changed), for the nets of a pad.
        let mut moved_old: BTreeSet<u32> = BTreeSet::new();
        // A reconnected pin, its design net before and its flat net before.
        let mut was: Vec<(SrcPin, Option<sc_core::id::NetId>, Option<u32>)> = Vec::new();
        let mut gone: Vec<u32> = Vec::new();
        let mut delta = Delta::default();
        let old_base = {
            let nl = self.src.as_netlist().ok_or_else(not_netlist)?;
            let old = nl.design();
            for &i in topo.reconnected.iter().chain(&topo.removed) {
                for p in old.pins_of(i) {
                    nets_old.extend(nl.net_of(SrcPin(p.raw())));
                }
            }
            // The nets whose pins really change, for the rules of `kept`: a reconnected cell
            // changes the nets of the pins that moved, not of all its pins.
            for &i in &topo.removed {
                for p in old.pins_of(i) {
                    changed_old.extend(nl.net_of(SrcPin(p.raw())));
                }
            }
            for &i in &topo.reconnected {
                for p in old.pins_of(i) {
                    let pin = SrcPin(p.raw());
                    let before = nl.net_of(pin);
                    if *snap.design.pins.net.get(p.raw()) != *old.pins.net.get(p.raw()) {
                        moved_old.extend(before);
                    }
                    was.push((pin, *old.pins.net.get(p.raw()), before));
                }
            }
            for &i in &topo.removed {
                for p in old.pins_of(i) {
                    gone.extend(self.graph.vertex(SrcPin(p.raw())));
                }
            }
            // The names and objects of the cells that go, for the check of the queries; the
            // nets that go are dissolved, and their names come with the patch.
            for &i in &topo.removed {
                for e in nl.edit_objects_full(i) {
                    delta.gone.extend(e.obj);
                    delta.objs.push(e);
                }
            }
            // The pins of module instances that were connected otherwise come and go as
            // hierarchy pins: their names, before and after the patch.
            if !fault!(HierNamesDropped) {
                for &i in &topo.boundary {
                    delta.objs.extend(nl.hier_edit_objects(i));
                }
            }
            nl.pin_base()
        };
        let Some(net_edit) = self
            .src
            .as_netlist_mut()
            .ok_or_else(not_netlist)?
            .patch(snap, topo, floorplan)
        else {
            return Ok(Patched::Rebuild(Rebuild::Topology(TopoSite::SourcePatch)));
        };
        let nl: &NetlistSource = self.src.as_netlist().ok_or_else(not_netlist)?;
        let new_base = nl.pin_base();
        let count = nl.net_count();
        // The cells of the instances that are connected otherwise, and the cells and pins of the
        // ones that are added, are the objects an anchor may be.
        for &i in &topo.reconnected {
            delta.touched.extend(nl.cell_object(i));
        }
        for &i in &topo.added {
            for e in nl.edit_objects_full(i) {
                delta.touched.extend(e.obj);
                delta.objs.push(e);
            }
        }
        if !fault!(HierNamesDropped) {
            for &i in &topo.boundary {
                delta.objs.extend(nl.hier_edit_objects(i));
            }
        }
        delta.objs.extend(nl.edit_net_objects(&net_edit));
        // A dissolved net that a lookup returned, in the old numbering (the flat nets are
        // numbered again below): the resolution is a hit, as for any other name or net of the
        // edit. The graph patch reads the resolution only for the ideal networks (`walk_pins`)
        // and the size of the exception index, so it goes on.
        let dissolved_src = self.listed_net(&net_edit.dissolved);
        let dissolved_hit = dissolved_src.is_some();
        if dissolved_hit && fault!(PatchDissolvedRebuilds) {
            return Ok(Patched::Rebuild(Rebuild::Resolution));
        }
        // A net with a bidirectional pin has a net of the split that copies its sinks: an edit
        // of such a net builds again. A net of a pad that a reconnected cell keeps is not
        // edited: only the nets whose pins change count (a pin that left one, a cell on it
        // that goes), the nets that a pin joins are tested below (`PadNetFormed`).
        if !self.graph.pad_nets.is_empty() {
            let pad = |n: &u32| self.graph.split_nets_of(*n).next().is_some();
            let all_pins = fault!(PadNetsAllPins);
            // The first source that has a net of a pad names the site.
            let site = if net_edit.dissolved.iter().any(pad) {
                Some(TopoSite::PadNetDissolved)
            } else if all_pins && nets_old.iter().any(pad) {
                Some(TopoSite::PadNetNetsOld)
            } else if (!fault!(PadNetRemovedDropped) && changed_old.iter().any(pad))
                || (!fault!(PadNetMovedDropped) && moved_old.iter().any(pad))
            {
                Some(TopoSite::PadNetChangedOld)
            } else {
                None
            };
            if let Some(site) = site {
                return Ok(Patched::Rebuild(Rebuild::Topology(site)));
            }
        }
        if net_edit.dissolved.iter().chain(&changed_old).any(|&n| {
            self.graph
                .nets
                .tie
                .get(n as usize)
                .copied()
                .unwrap_or(false)
        }) {
            return Ok(Patched::Rebuild(Rebuild::Constants));
        }
        // Making the joins is one pass over the ports and pins, once per source.
        job.charge(net_edit.built)?;
        // Numbering the flat nets again is one pass over the nets, arcs and vertices.
        if net_edit.map.is_some() {
            job.charge((count + self.graph.arcs.len() + self.graph.vertices()) as u64)?;
        }
        let mut fanin_changed: BTreeSet<u32> = BTreeSet::new();
        let mut starts: BTreeSet<u32> = BTreeSet::new();
        let mut reset: Vec<ArcId> = Vec::new();
        self.graph.edited = true;
        let pool = self.remap_nets(
            &net_edit,
            count,
            &Moved {
                gone: &gone,
                old_base,
                new_base,
            },
            &mut Changes {
                fanin: &mut fanin_changed,
                starts: &mut starts,
                reset: &mut reset,
            },
        )?;
        let nl: &NetlistSource = self.src.as_netlist().ok_or_else(not_netlist)?;
        // From here on, the new numbering.
        let created = net_edit.created.iter().map(|x| x.0);
        let mut nets: BTreeSet<u32> = nets_old
            .iter()
            .filter_map(|&n| net_edit.kept(n))
            .chain(created.clone())
            .collect();
        let mut changed: BTreeSet<u32> = changed_old
            .iter()
            .filter_map(|&n| net_edit.kept(n))
            .chain(created)
            .collect();
        // The pins of the new cells, and the pins that may have changed nets.
        let mut recs: Vec<(SrcPinRec, VInfo)> = Vec::new();
        for &i in &topo.added {
            for p in snap.design.pins_of(i) {
                if let Some(r) = nl.pin_rec(p.raw())? {
                    let cell = r
                        .cell
                        .and_then(|c| crate::source::ObjectIndex::lib_cell(nl, c));
                    let info = VInfo {
                        kind: r.kind,
                        cell,
                        pin: r.lib_pin.unwrap_or(0),
                    };
                    recs.push((r, info));
                }
            }
        }
        recs.sort_by_key(|r| r.0.id);
        let mut moved_pins: Vec<SrcPin> = Vec::new();
        for &i in topo.reconnected.iter().chain(&topo.added) {
            for p in snap.design.pins_of(i) {
                let pin = SrcPin(p.raw());
                moved_pins.push(pin);
                nets.extend(nl.net_of(pin));
            }
        }
        moved_pins.sort_unstable();
        let mut shifted_pins: Vec<SrcPin> = Vec::new();
        for (pin, design_net, before) in was {
            if *snap.design.pins.net.get(pin.0) != design_net {
                changed.extend(before.and_then(|f| net_edit.kept(f)));
                changed.extend(nl.net_of(pin));
                shifted_pins.push(pin);
                delta.shifted.push(ObjRef::Pin(pin));
            }
        }
        for &i in &topo.added {
            for p in snap.design.pins_of(i) {
                changed.extend(nl.net_of(SrcPin(p.raw())));
            }
        }

        // Constants propagate forward from tie cells, tied nets and case values, through the
        // cells an input with a value reaches (`constants::propagate`). An edit whose pins
        // hold no constant changes none: a new cell has no input with a value, so it is not
        // evaluated, and no value reaches a pin that moved. So a fresh build decides only when
        // a changed net is a constant, or a pin of a changed net (driver and sinks before the
        // patch), a pin that moved, a pin of a dissolved net or a pin of a removed cell holds
        // a constant (`Graph::const_pins`, which has the outputs the constants hold on no net
        // and the case values on no net). A net that becomes constant is found below. The
        // nets of a reconnected cell whose pins did not move keep their constants and the
        // disabled arcs of their case values (`set_net`). The work is the pins of the edit.
        if self.touches_constants(&changed, &shifted_pins, &gone, &pool) {
            return Ok(Patched::Rebuild(Rebuild::Constants));
        }

        // A net that was a constant before its driver changed: tied, or tied and driven by a
        // tie cell. The classification keeps the constant of every net.
        let constant: BTreeMap<u32, bool> = nets
            .iter()
            .filter(|&&n| (n as usize) < self.graph.nets.driver.len())
            .map(|&n| {
                let d = self.graph.nets.driver[n as usize];
                let tie_out = d != NONE && self.is_tie_output(d);
                (n, self.graph.nets.tie[n as usize] && !tie_out)
            })
            .collect();

        // The vertices of the removed cells go, with all their arcs.
        for &v in &gone {
            let arcs: Vec<ArcId> = self
                .graph
                .fanin
                .row(v as usize)
                .iter()
                .chain(self.graph.fanout.row(v as usize))
                .copied()
                .collect();
            for a in arcs {
                fanin_changed.insert(self.graph.arcs.to[a.0 as usize]);
                starts.insert(self.graph.arcs.from[a.0 as usize]);
                self.graph.drop_arc(a);
            }
            let l = self.graph.vlevel[v as usize];
            for st in self.sv.iter_mut().filter(|st| !st.stale) {
                for slot in st.vals.slots(v as usize) {
                    st.tag_levels.sub(st.vals.tag_slots[slot].0 as usize, l);
                }
            }
            self.graph.kill(v);
            self.drives[v as usize] = NONE;
            self.info[v as usize] = SPARE_INFO;
        }

        // The ports follow the number of pin rows: up when pins were added, down when an undo
        // took pin rows away (their vertices are gone by now).
        if new_base != old_base {
            self.qlog.renumber_ports(old_base, new_base);
            let g = &mut self.graph;
            if new_base > old_base {
                let at = (old_base as usize).min(g.src_vertex.len());
                g.src_vertex.splice(
                    at..at,
                    std::iter::repeat_n(NONE, (new_base - old_base) as usize),
                );
            } else {
                let (lo, hi) = (
                    (new_base as usize).min(g.src_vertex.len()),
                    (old_base as usize).min(g.src_vertex.len()),
                );
                if g.src_vertex[lo..hi].iter().any(|&v| v != NONE) {
                    return Ok(Patched::Rebuild(Rebuild::Topology(
                        TopoSite::UndoPinRowsLive,
                    )));
                }
                g.src_vertex.drain(lo..hi);
            }
            for i in (new_base as usize).min(g.src_vertex.len())..g.src_vertex.len() {
                let v = g.src_vertex[i];
                if v != NONE {
                    g.vertex_src[v as usize] = SrcPin(id32(i));
                }
            }
            // A split pin of a port is split on: its vertices follow the port.
            if !g.shadows.is_empty() {
                let shift = |p: SrcPin| {
                    if p.0 >= old_base {
                        SrcPin(p.0 - old_base + new_base)
                    } else {
                        p
                    }
                };
                for s in &mut g.shadows {
                    s.real = shift(s.real);
                    g.vertex_src[s.vertex as usize] = s.real;
                }
                for e in &mut g.shadow_pins {
                    e.0 = shift(SrcPin(e.0)).0;
                }
                g.shadow_pins.sort_unstable();
            }
        }

        // The new pins become vertices at the end, at level 0 for now.
        let base = self.graph.vertices();
        let mut fresh: Vec<u32> = Vec::with_capacity(recs.len());
        // Room for the new pins, exactly (see `Graph::reserve_arcs`).
        {
            let g = &mut self.graph;
            g.vertex_src.reserve_exact(recs.len());
            g.vlevel.reserve_exact(recs.len());
            self.info.reserve_exact(recs.len());
            self.drives.reserve_exact(recs.len());
        }
        let mut cell_pins: BTreeMap<u32, Vec<(u16, u32)>> = BTreeMap::new();
        for (r, info) in &recs {
            let g = &mut self.graph;
            let v = id32(g.vertices());
            g.vertex_src.push(r.id);
            g.vlevel.push(NONE);
            if g.src_vertex.len() <= r.id.0 as usize {
                g.src_vertex.resize(r.id.0 as usize + 1, NONE);
            }
            g.src_vertex[r.id.0 as usize] = v;
            g.set_level(v, 0);
            self.info.push(*info);
            self.drives.push(NONE);
            fresh.push(v);
            if let (Some(c), Some(k)) = (r.cell, r.lib_pin) {
                cell_pins.entry(c).or_default().push((k, v));
            }
        }
        // The arcs of the new cells, in `.sclib` order.
        let room: usize = cell_pins
            .keys()
            .filter_map(|&c| crate::source::ObjectIndex::lib_cell(nl, c))
            .map(|cell| self.sv[self.cur].lib.cells[cell.raw() as usize].arcs.len())
            .sum();
        self.graph.reserve_arcs(room, room);
        for (c, pins) in &cell_pins {
            let Some(cell) = crate::source::ObjectIndex::lib_cell(nl, *c) else {
                continue;
            };
            let find = |k: u16| pins.iter().find(|p| p.0 == k).map(|p| p.1);
            let range = self.sv[self.cur].lib.cells[cell.raw() as usize]
                .arcs
                .clone();
            for a in range {
                let ar = &self.sv[self.cur].lib.arcs[a as usize];
                let (Some(f), Some(t)) = (find(ar.from_pin), find(ar.to_pin)) else {
                    continue;
                };
                let m = id32(self.graph.models.len());
                let arc = self.graph.push_arc(f, t, ArcKind::Cell(m), false);
                self.graph.models.push(ArcModel::Lib(a));
                let mut out = self.graph.fanout.row(f as usize).to_vec();
                out.push(arc);
                self.graph.fanout.set(f as usize, out);
                let mut inn = self.graph.fanin.row(t as usize).to_vec();
                inn.push(arc);
                self.graph.fanin.set(t as usize, inn);
                fanin_changed.insert(t);
            }
        }

        // The nets whose pins changed: driver, sinks and net arcs again.
        let mut net_of_fresh: BTreeMap<u32, u32> = BTreeMap::new();
        // The pins on each of those nets now: those there before that stay, and the moved pins
        // and the pins of the pool that are on it, as `(net, pin)` pairs in one pass, so the
        // work is the edit's, not the number of nets times the number of moved pins.
        let mut on: Vec<(u32, SrcPin)> = Vec::new();
        for p in moved_pins
            .iter()
            .copied()
            .chain(pool.iter().map(|&v| self.graph.vertex_src[v as usize]))
        {
            if p == NO_PIN {
                continue;
            }
            if let Some(n) = nl.net_of(p).filter(|n| nets.contains(n)) {
                on.push((n, p));
            }
        }
        for &n in &nets {
            let ni = n as usize;
            let g = &self.graph;
            let before = (g.nets.driver[ni] != NONE)
                .then(|| g.nets.driver[ni])
                .into_iter()
                .chain(g.nets.sinks.row(ni).iter().copied())
                .map(|v| g.vertex_src[v as usize])
                .filter(|&p| p != NO_PIN && nl.net_of(p) == Some(n));
            on.extend(before.map(|p| (n, p)));
        }
        on.sort_unstable();
        on.dedup();
        // At most one new net arc per pin on a changed net.
        self.graph.reserve_arcs(on.len(), 0);
        let mut at = 0;
        for &n in &nets {
            let end = at + on[at..].partition_point(|x| x.0 <= n);
            let pins = on[at..end].iter().map(|x| x.1);
            at = end;
            let g = &self.graph;
            let mut np = NetPins {
                driver: None,
                sinks: Vec::new(),
                tie: constant.get(&n).copied().unwrap_or(false),
            };
            // A bidirectional pin drives only a net that nothing else drives, the one of
            // `sc_db::pick_driver`; otherwise it is a sink (`TimingSource::input`).
            let mut weak = Vec::new();
            for p in pins {
                let Some(v) = g.vertex(p) else {
                    continue;
                };
                let kind = self.info[v as usize].kind;
                match kind.role() {
                    PinRole::DriverIfAlone => weak.push((p, v)),
                    PinRole::Driver => {
                        if np.driver.is_some() {
                            // Two drivers: a fresh build reports it.
                            return Ok(Patched::Rebuild(Rebuild::Topology(TopoSite::TwoDrivers)));
                        }
                        np.driver = Some(v);
                    }
                    PinRole::Sink => np.sinks.push(v),
                    PinRole::Unknown => {}
                }
                if v >= id32(base) {
                    net_of_fresh.insert(v, n);
                }
            }
            if np.driver.is_none() && !weak.is_empty() {
                let picked = sc_db::pick_driver(
                    false,
                    weak.iter().map(|&(p, v)| sc_db::Terminal {
                        id: p,
                        role: PinRole::DriverIfAlone,
                        port: self.info[v as usize].kind == PinKind::InOutPort,
                    }),
                );
                if let Some(at) = weak.iter().position(|&(p, _)| Some(p) == picked) {
                    np.driver = Some(weak.remove(at).1);
                }
            }
            np.sinks.extend(weak.into_iter().map(|(_, v)| v));
            np.sinks.sort_by_key(|&v| g.vertex_src[v as usize]);
            // The net is or becomes one of a pad (`bidir::expand`): a port or a driver on it
            // and a bidirectional cell pin that a cell arc drives. The graph may have split no
            // pin so far, and the split of a fresh build differs.
            if !self.knobs.bidirect_inst_paths
                && changed.contains(&n)
                && np.driver.is_some_and(|d| {
                    let k = self.info[d as usize].kind;
                    k == PinKind::InOutPort || k.drives()
                })
                && np.sinks.iter().any(|&s| self.pad_pin(s))
            {
                return Ok(Patched::Rebuild(Rebuild::Topology(TopoSite::PadNetFormed)));
            }
            np.tie |= np.driver.is_some_and(|d| self.is_tie_output(d));
            if np.tie && !g.nets.tie.get(n as usize).copied().unwrap_or(false) {
                // A net that becomes constant: a fresh build propagates its value.
                return Ok(Patched::Rebuild(Rebuild::Constants));
            }
            set_net(
                &mut self.graph,
                &mut self.drives,
                n,
                &np,
                &mut Changes {
                    fanin: &mut fanin_changed,
                    starts: &mut starts,
                    reset: &mut reset,
                },
            );
        }

        // Levels, then the new vertices into spare slots.
        let mut seeds: BTreeSet<u32> = fanin_changed.clone();
        seeds.extend(&fresh);
        let Some(moved_from) = self.graph.relevel(&seeds, job)? else {
            return Ok(Patched::Rebuild(Rebuild::Topology(TopoSite::RelevelLoop)));
        };
        // A vertex that holds tags and changed its level moves its counts. New vertices have
        // no slots yet and lie past the arrays.
        for st in self.sv.iter_mut().filter(|st| !st.stale) {
            for (&v, &old) in &moved_from {
                if (v as usize) >= st.vals.tag_lo.len() {
                    continue;
                }
                let new = self.graph.vlevel[v as usize];
                for slot in st.vals.slots(v as usize) {
                    let t = st.vals.tag_slots[slot].0 as usize;
                    st.tag_levels.sub(t, old);
                    st.tag_levels.add(t, new);
                }
            }
        }
        let mut moved: BTreeSet<u32> = moved_from.keys().copied().collect();
        let mut place: BTreeMap<u32, u32> = BTreeMap::new();
        let mut tail = id32(base);
        for &v in &fresh {
            let l = self.graph.vlevel[v as usize] as usize;
            let t = if let Some(t) = self.graph.free[l].pop_first() {
                t
            } else {
                tail += 1;
                tail - 1
            };
            if t != v {
                self.graph.rename(v, t, net_of_fresh.get(&v).copied());
                self.info[t as usize] = self.info[v as usize];
                self.info[v as usize] = SPARE_INFO;
                self.drives[t as usize] = self.drives[v as usize];
                self.drives[v as usize] = NONE;
            }
            place.insert(v, t);
        }
        let n = tail as usize;
        {
            let g = &mut self.graph;
            g.vertex_src.truncate(n);
            g.vlevel.truncate(n);
        }
        self.info.truncate(n);
        self.drives.truncate(n);
        let to = |v: u32| place.get(&v).copied().unwrap_or(v);
        let fresh: Vec<u32> = fresh.iter().map(|&v| to(v)).collect();
        let fanin_changed: BTreeSet<u32> = fanin_changed.into_iter().map(to).collect();
        let starts: BTreeSet<u32> = starts.into_iter().map(to).collect();
        moved = moved.into_iter().map(to).collect();

        // The sinks of a net in the order of `Graph::key`: a net whose order a level change
        // moved has its load and wire model computed again.
        let mut sort: BTreeSet<u32> = nets.clone();
        for &v in &moved {
            if let Some(m) = self
                .src
                .as_netlist()
                .and_then(|nl| nl.net_of(self.graph.vertex_src[v as usize]))
            {
                sort.insert(m);
            }
        }
        // The nets that a split added have the sinks of the net they split, in the same order.
        let added: Vec<u32> = sort
            .iter()
            .flat_map(|&m| self.graph.split_nets_of(m))
            .collect();
        sort.extend(added);
        for m in sort {
            let g = &mut self.graph;
            let old = g.nets.sinks.row(m as usize).to_vec();
            let mut row: Vec<u32> = old.iter().copied().filter(|&s| g.is_live(s)).collect();
            row.sort_by_key(|&s| g.key(s));
            if row != old {
                g.nets.sinks.set(m as usize, row);
                nets.insert(m);
            }
        }

        // The arrays of the timer, sized for the graph; new and gone vertices have no values.
        let nv = self.graph.vertices();
        grow(&mut self.ep_of, nv, NONE);
        for st in &mut self.sv {
            grow(&mut st.v_dropped, nv, false);
            grow(&mut st.vals.tag_lo, nv, 0);
            grow(&mut st.vals.tag_hi, nv, 0);
            grow(&mut st.vals.slew, nv * 4, f64::NAN);
            st.arc_delay.resize(self.graph.arcs.len());
        }
        self.clk_reach.ensure(nv);
        self.tied.ensure(nv);
        let fresh_set: BTreeSet<u32> = fresh.iter().copied().collect();
        for &v in fresh.iter().chain(&gone) {
            let vi = v as usize;
            if vi >= nv || (self.graph.is_live(v) && !fresh_set.contains(&v)) {
                continue;
            }
            for st in &mut self.sv {
                st.vals.tag_lo[vi] = 0;
                st.vals.tag_hi[vi] = 0;
                st.vals.slew[vi * 4..vi * 4 + 4].fill(f64::NAN);
                st.v_dropped[vi] = false;
                st.v_fallbacks.remove(&v);
            }
        }
        // An arc of a net that became a constant has no delay, as in a fresh build.
        for a in reset {
            for st in &mut self.sv {
                st.arc_delay.set(a.0 as usize, NAN_DELAY);
            }
        }

        // What must stay as it was: the local rules of `kept`, charged as they go.
        let shifted: Vec<u32> = shifted_pins
            .iter()
            .filter_map(|&p| self.graph.vertex(p))
            .collect();
        let touched = Touched {
            nets: &changed,
            shifted: &shifted,
            gone: &gone,
            fresh: &fresh,
            fanin: &fanin_changed,
            moved: &moved,
        };
        let hit = self.resolution_changed(&delta, &nets) || dissolved_hit;
        if hit {
            self.note_hit(&delta, &nets, dissolved_src, job);
        }
        if let Some(why) = self.kept(&delta, &touched, job)? {
            return Ok(Patched::Rebuild(why));
        }
        // A hit resolves the constraints again on the patched graph: the exceptions that
        // differ only in the pins of their lists are patched in (`incr::patch_res`), anything
        // else builds the timer again. The vertices the edit made are for the counters.
        let patch = if hit {
            let mut fresh = touched.fresh.to_vec();
            fresh.sort_unstable();
            match self.plan_resolution(snap, &fresh, job)? {
                super::patch_res::Resolve::Rebuild => {
                    return Ok(Patched::Rebuild(Rebuild::Resolution));
                }
                super::patch_res::Resolve::Patch(p) => Some(p),
            }
        } else {
            self.stats.resolution_kept += 1;
            None
        };

        // The frontier: its levels may have changed.
        for s in 0..self.sv.len() {
            let fwd: Vec<u32> = self.sv[s].pending.fwd.iter().map(|x| x.1).collect();
            let bwd: Vec<u32> = self.sv[s].pending.bwd.iter().map(|x| x.1).collect();
            self.sv[s].pending.fwd.clear();
            self.sv[s].pending.arr_only.clear();
            self.sv[s].pending.bwd.clear();
            for v in fwd {
                self.mark_fwd_at(s, v);
            }
            for v in bwd {
                self.mark_bwd_at(s, v);
            }
            if !self.sv[s].stale {
                for &u in &starts {
                    self.mark_bwd_at(s, u);
                }
                let st = &mut self.sv[s];
                st.pending.tag_check = true;
                st.pending.notes = true;
                st.pending.latches = true;
                if !self.latches.is_empty() {
                    st.latch_start.extend(starts.iter().copied());
                }
            }
        }
        if let Some(p) = patch {
            self.apply_resolution(*p, job)?;
        }
        self.stats.topology += 1;
        if !topo.boundary.is_empty() {
            self.stats.nets_rejoined += 1;
        }
        if !topo.ports.is_empty() {
            self.stats.ports_patched += 1;
        }
        let verts: Vec<u32> = fresh
            .iter()
            .copied()
            .chain(fanin_changed)
            .filter(|&v| self.graph.is_live(v))
            .collect();
        Ok(Patched::Done {
            verts,
            nets: nets.into_iter().collect(),
        })
    }

    /// Whether vertex `v` is a tie output of a library cell.
    fn is_tie_output(&self, v: u32) -> bool {
        let i = &self.info[v as usize];
        i.cell
            .is_some_and(|c| self.sv[self.cur].lib.pin_tie(c, i.pin))
    }

    /// Whether the resolved constraints may differ after the edit `delta`, which touched the
    /// flat nets `nets`: a name it adds or removes is looked up by a query, an object it
    /// removes or a net it touches was returned by one (`cons::log`). The work is the names
    /// of the edit and the nets it touches, counted in `IncrStats::resolution_names`.
    fn resolution_changed(&mut self, delta: &Delta, nets: &BTreeSet<u32>) -> bool {
        #[cfg(test)]
        if self.force_keep {
            return false;
        }
        let mut visited = 0;
        let hit = delta
            .objs
            .iter()
            .any(|o| self.qlog.names_hit(o, &mut visited))
            || delta.gone.iter().any(|&o| self.qlog.lists(o))
            || nets.iter().any(|&n| self.qlog.touches_net(n))
            || self.qlog.anchors_hit(&delta.shifted, &delta.touched);
        self.stats.resolution_names += visited;
        hit
    }

    /// Whether a topology edit touches a constant (see `apply_topology`): a net of `changed`
    /// (new numbering, rows as before the patch) is a constant or has a driver or sink that
    /// holds one, or a pin of `shifted`, a vertex of `gone` or of `pool` holds one. Each look
    /// is a binary search of `Graph::const_pins`.
    fn touches_constants(
        &self,
        changed: &BTreeSet<u32>,
        shifted: &[SrcPin],
        gone: &[u32],
        pool: &[u32],
    ) -> bool {
        let g = &self.graph;
        let held = |v: u32| v != NONE && g.const_pins.binary_search(&v).is_ok();
        changed.iter().any(|&n| {
            let ni = n as usize;
            ni < g.nets.driver.len()
                && (g.nets.tie[ni]
                    || held(g.nets.driver[ni])
                    || g.nets.sinks.row(ni).iter().any(|&s| held(s)))
        }) || shifted
            .iter()
            .filter_map(|&p| g.vertex(p))
            .chain(gone.iter().copied())
            .chain(pool.iter().copied())
            .any(held)
    }

    /// Whether a lookup of the resolution returned one of the flat nets `dissolved` (in the
    /// numbering before the edit): its pins change, so the resolution may. `Some(true)` when a
    /// lookup returned one, `Some(false)` when a query only read their pins.
    fn listed_net(&self, dissolved: &[u32]) -> Option<bool> {
        #[cfg(test)]
        if self.force_keep {
            return None;
        }
        let mut read = false;
        for &f in dissolved {
            match self.qlog.net_source(f) {
                Some(true) => return Some(true),
                Some(false) => read = true,
                None => {}
            }
        }
        read.then_some(false)
    }

    /// Counts what made the edit a hit of the log, and sends one debug note of it (at most
    /// `Live::NOTES` a step): the four rules of [`Timer::resolution_changed`] are all tried,
    /// since a hit may be several at once (the work is the edit's objects and nets, as for the
    /// rules, and only a hit pays it, as a hit pays a resolution). The first lookup that an
    /// object of the edit matched is named: its kind, pattern and guard.
    fn note_hit(
        &mut self,
        delta: &Delta,
        nets: &BTreeSet<u32>,
        dissolved: Option<bool>,
        job: &Job,
    ) {
        let mut visited = 0;
        let names = delta.objs.iter().find_map(|o| {
            self.qlog
                .names_hit_which(o, &mut visited)
                .map(|l| (o.names.first().cloned().unwrap_or_default(), l))
        });
        let gone = delta.gone.iter().any(|&o| self.qlog.lists(o));
        let kinds = nets
            .iter()
            .filter_map(|&n| self.qlog.net_source(n))
            .chain(dissolved);
        let (mut found, mut read) = (false, false);
        for k in kinds {
            if k {
                found = true;
            } else {
                read = true;
            }
        }
        let anchor = self.qlog.anchors_hit(&delta.shifted, &delta.touched);
        let s = &mut self.stats;
        s.hit_by_names += u64::from(names.is_some());
        s.hit_by_gone += u64::from(gone);
        s.hit_by_net_found += u64::from(found);
        s.hit_by_net_read += u64::from(read && !found);
        s.hit_by_anchor += u64::from(anchor);
        let what = names.map_or_else(String::new, |(name, l)| format!("{name} by {l}"));
        job.live().note(
            "resolution hit",
            &format!(
                "names: [{what}]; gone: {gone}; net: found {found}, read {read}; anchor: {anchor}"
            ),
        );
    }

    /// Whether pin `p` is a member of the clock network, reaches a clock pin (`clk_reach`) or,
    /// with ideal networks, is or feeds a cell next to an ideal pin (`near_ideal`).
    fn clock_hit(&self, p: u32, ideal: bool) -> bool {
        let id = VertexId(p);
        self.clk.is_member(id) || self.clk_reach.contains(id) || (ideal && self.near_ideal(p))
    }

    /// The pins of the edit, once: the clock rule and the comparison of output ports.
    ///
    /// The clock network of the patched graph may differ from the traced one when a pin that
    /// moved onto another net or off any net, a pin of a removed cell, or a pin of a net whose
    /// pins changed (driver and sinks, after the edit) satisfies `clock_hit`. A trace follows
    /// nets and arcs from the members only, so an edit among pins that are neither adds or
    /// removes no step of it, and it creates no path to a clock pin: that would put a flagged
    /// pin on a changed net or move one. With ideal networks the cells next to a pin are looked
    /// at too: a cell is ideal when every input that starts a path is ideal, constant or
    /// unconnected, so a pin that left its net (now unconnected) can make its cell ideal.
    ///
    /// The check arcs of a pin do not change (a new plain cell has none), so only an output
    /// port can start or stop being an endpoint, by gaining or losing its net arc: the ports
    /// among those pins are compared with their endpoint entry.
    ///
    /// The work is the pins visited, charged to `job` before each net's pins and counted in
    /// `IncrStats::clock_pins_checked`.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    fn walk_pins(&mut self, t: &Touched<'_>, job: &Job) -> Result<Option<Rebuild>, Diagnostic> {
        let ideal = !self.res.ideal.is_empty();
        let own = (t.shifted.len() + t.gone.len()) as u64;
        job.charge(own)?;
        let mut checked = own;
        let mut hit = t
            .shifted
            .iter()
            .chain(t.gone)
            .any(|&p| self.clock_hit(p, ideal));
        let mut port_changed = false;
        let g = &self.graph;
        let is_end = |v: u32| {
            g.fanin
                .row(v as usize)
                .iter()
                .any(|a| matches!(g.arcs.kind[a.0 as usize], ArcKind::Net(_)))
        };
        for &n in t.nets {
            if hit {
                break;
            }
            let (d, sinks) = (g.nets.driver[n as usize], g.nets.sinks.row(n as usize));
            let len = sinks.len() as u64 + u64::from(d != NONE);
            job.charge(len)?;
            checked += len;
            for p in (d != NONE)
                .then_some(d)
                .into_iter()
                .chain(sinks.iter().copied())
            {
                if self.clock_hit(p, ideal) {
                    hit = true;
                    break;
                }
                if matches!(
                    self.info[p as usize].kind,
                    PinKind::OutPort | PinKind::InOutPort
                ) && is_end(p) != (self.ep_of[p as usize] != NONE)
                {
                    port_changed = true;
                }
            }
        }
        self.stats.clock_pins_checked += checked;
        Ok(if hit {
            Some(Rebuild::ClockNetwork)
        } else if port_changed {
            Some(Rebuild::Topology(TopoSite::PortEndpointFlip))
        } else {
            None
        })
    }

    /// Whether pin `p` or a pin of a cell it feeds is in an ideal data network.
    fn near_ideal(&self, p: u32) -> bool {
        let g = &self.graph;
        let ideal = |v: u32| self.clk.ideal_net.contains(VertexId(v));
        if ideal(p) {
            return true;
        }
        let cell = |a: &&ArcId| matches!(g.arcs.kind[a.0 as usize], ArcKind::Cell(_));
        g.fanout.row(p as usize).iter().filter(cell).any(|a| {
            let t = g.arcs.to[a.0 as usize];
            ideal(t)
                || g.fanin
                    .row(t as usize)
                    .iter()
                    .filter(cell)
                    .any(|b| ideal(g.arcs.from[b.0 as usize]))
        })
    }

    /// Why the patched graph cannot keep the timer: the clock network, the endpoints or the
    /// constant reach of an endpoint are not those the graph gives now. `None` when they are.
    /// The resolved constraints are not judged here: `resolution_changed` says whether the
    /// edit hit the log of their queries, and a hit is resolved again (`plan_resolution`).
    ///
    /// The work is the edit's: the pins of the changed nets
    /// and the pins that moved (`walk_pins`: the clock rule and the output ports), and the forward cone of the vertices whose
    /// fan-in or level changed as far as the flag of constant reach changes (`tied`, computed
    /// by `constants::tied_at`, the rule of the full function for one vertex). The cone is
    /// bounded by the vertices behind the edit; an edit that changes no flag visits the
    /// vertices it touched and their fan-out. Each visit is one charge of `job`.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    fn kept(
        &mut self,
        delta: &Delta,
        t: &Touched<'_>,
        job: &Job,
    ) -> Result<Option<Rebuild>, Diagnostic> {
        job.charge(delta.objs.len() as u64)?;
        if let Some(why) = self.walk_pins(t, job)? {
            return Ok(Some(why));
        }
        self.stats.clock_kept += 1;
        self.res.exc_index.fit(self.graph.vertices());
        let g = &self.graph;
        if t.gone.iter().any(|&v| self.ep_of[v as usize] != NONE)
            || t.fresh.iter().any(|&v| {
                g.fanin
                    .row(v as usize)
                    .iter()
                    .any(|a| matches!(g.arcs.kind[a.0 as usize], ArcKind::Check(_)))
            })
        {
            return Ok(Some(Rebuild::Topology(TopoSite::EndpointGoneOrCheckArcs)));
        }
        if self.retie(t, job)? {
            return Ok(Some(Rebuild::Topology(TopoSite::TiedFlip)));
        }
        if !self.latches.is_empty() {
            let drivers: Vec<u32> = t
                .nets
                .iter()
                .filter_map(|&n| self.graph.nets.driver.get(n as usize).copied())
                .filter(|&d| d != NONE)
                .collect();
            let probe = super::latch_reach::Probe {
                g: &self.graph,
                ep_of: &self.ep_of,
                endpoints: &self.endpoints,
            };
            let edit = super::latch_reach::Edit {
                gone: t.gone,
                fresh: t.fresh,
                fanin: t.fanin,
                drivers: &drivers,
            };
            self.stats.flags_recomputed += self.reach.update(&probe, &edit, job)?;
        }
        Ok(None)
    }

    /// Computes the flag of constant reach again on the forward cone of the vertices whose
    /// fan-in or level changed, level by level, stopping where a flag keeps its value. `true`
    /// when the flag of an endpoint changed (its constrained flag and the notes of the
    /// build read it).
    fn retie(&mut self, t: &Touched<'_>, job: &Job) -> Result<bool, Diagnostic> {
        for &v in t.gone.iter().chain(t.fresh) {
            self.tied.remove(VertexId(v));
        }
        let g = &self.graph;
        let mut work: BTreeSet<(u32, u32)> = BTreeSet::new();
        let queue = |v: u32, work: &mut BTreeSet<(u32, u32)>| {
            if g.is_live(v) {
                work.insert((g.vlevel[v as usize], v));
            }
        };
        for &v in t.fanin.iter().chain(t.fresh).chain(t.moved) {
            queue(v, &mut work);
        }
        // A vertex whose level moved changes the arcs its fan-out reads.
        for &v in t.moved {
            for a in g.fanout.row(v as usize) {
                if !matches!(g.arcs.kind[a.0 as usize], ArcKind::Check(_)) {
                    queue(g.arcs.to[a.0 as usize], &mut work);
                }
            }
        }
        let mut visits = 0;
        let mut endpoint = false;
        while let Some((l, v)) = work.pop_first() {
            if self.graph.vlevel[v as usize] != l {
                continue;
            }
            job.charge(1)?;
            visits += 1;
            let g = &self.graph;
            let base = g.sink_const.binary_search(&v).is_ok()
                || self.src.as_netlist().is_some_and(|nl| {
                    nl.net_of(g.vertex_src[v as usize]).is_some_and(|n| {
                        g.nets.tie.get(n as usize).copied().unwrap_or(false)
                            && g.nets.driver[n as usize] != v
                    })
                });
            let new = crate::constants::tied_at(g, &self.clk, &self.tied, v, base);
            let id = VertexId(v);
            if new == self.tied.contains(id) {
                continue;
            }
            if new {
                self.tied.insert(id);
            } else {
                self.tied.remove(id);
            }
            if self.ep_of[v as usize] != NONE {
                endpoint = true;
                break;
            }
            let g = &self.graph;
            for a in g.fanout.row(v as usize) {
                let ai = a.0 as usize;
                let to = g.arcs.to[ai];
                if !matches!(g.arcs.kind[ai], ArcKind::Check(_))
                    && g.vlevel[to as usize] > g.vlevel[v as usize]
                {
                    work.insert((g.vlevel[to as usize], to));
                }
            }
        }
        self.stats.flags_recomputed += visits;
        Ok(endpoint)
    }
}

#[cfg(test)]
#[path = "edit_tests.rs"]
pub(crate) mod tests;
