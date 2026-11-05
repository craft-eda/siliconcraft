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
//! were: it traces and resolves them again on the new graph and builds the timer again when
//! they differ (`Rebuild::ClockNetwork`, `Rebuild::Resolution`, `Rebuild::Topology`), as it
//! does for a graph with a broken loop, an edit that makes a loop or a net with two drivers.
//! When the vertices in overflow lists pass `timing.overflow_rebuild` of the live vertices,
//! the timer is built again (`Rebuild::Overflow`), which renumbers the graph;
//! `Timer::update_full` renumbers a graph with any overflow.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_db::Snapshot;
use sc_kernel::Job;

use super::dirty::{Rebuild, Topo};
use crate::codes::NO_LIBRARY;
use crate::delay::ArcModel;
use crate::graph::{ArcKind, Graph, NO_PIN, NONE};
use crate::prop::{NAN_DELAY, NetLoad, VInfo};
use crate::source::netlist::NetlistSource;
use crate::source::{ObjRef, PinKind, QueryKind, SrcPin, SrcPinRec};
use crate::timer::{SPARE_INFO, Timer, invariant};
use crate::types::{ArcId, NetIdx, VertexId};

/// What a topology edit adds, removes and touches that the queries of the constraints can see.
#[derive(Default)]
struct Delta {
    /// The names of the cells, pins and nets the edit adds or removes, with the kind of
    /// lookup that finds them.
    names: Vec<(QueryKind, String)>,
    /// The objects the edit removes.
    gone: Vec<ObjRef>,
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

/// Whether arc `a` counts for the levels: not cut, not disabled, not a check.
fn counts(g: &Graph, a: usize) -> bool {
    !g.arcs.cut[a] && !g.arcs.disabled[a] && !matches!(g.arcs.kind[a], ArcKind::Check(_))
}

/// Inserts `v` into the ascending list `list`.
fn insert_sorted(list: &mut Vec<u32>, v: u32) {
    if let Err(i) = list.binary_search(&v) {
        list.insert(i, v);
    }
}

/// Removes `v` from the ascending list `list`.
fn remove_sorted(list: &mut Vec<u32>, v: u32) {
    if let Ok(i) = list.binary_search(&v) {
        list.remove(i);
    }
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
            remove_sorted(&mut self.overflow[old as usize], v);
        }
        while self.levels() <= l as usize {
            let end = self.level_start.last().copied().unwrap_or(0);
            if self.level_start.is_empty() {
                self.level_start.push(0);
            }
            self.level_start.push(end);
            self.overflow.push(Vec::new());
            self.free.push(Vec::new());
        }
        self.vlevel[v as usize] = l;
        if self.range_level(v) != Some(l as usize) {
            insert_sorted(&mut self.overflow[l as usize], v);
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
            remove_sorted(&mut self.overflow[l as usize], v);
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
            insert_sorted(&mut self.free[rl], v);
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
        remove_sorted(&mut self.overflow[l as usize], v);
        self.vlevel[vi] = NONE;
        self.vlevel[ti] = l;
        if self.range_level(t) != Some(l as usize) {
            insert_sorted(&mut self.overflow[l as usize], t);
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
/// `drives` is the net each vertex drives.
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
    for a in old_arcs {
        let ai = a.0 as usize;
        let s = g.arcs.to[ai];
        if keep && np.sinks.contains(&s) {
            have.insert(s);
            if g.arcs.disabled[ai] != np.tie {
                g.arcs.disabled[ai] = np.tie;
                ch.fanin.insert(s);
                ch.starts.insert(old);
                ch.reset.push(a);
            }
        } else {
            ch.fanin.insert(s);
            ch.starts.insert(g.arcs.from[ai]);
            g.drop_arc(a);
        }
    }
    if let Some(d) = np.driver {
        let mut new = Vec::new();
        for &s in &np.sinks {
            if have.contains(&s) {
                continue;
            }
            let a = g.push_arc(d, s, ArcKind::Net(NetIdx(n)), np.tie);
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
    g.nets.tie[ni] = np.tie;
    g.nets.val[ni] = false;
    g.nets.sinks.set(ni, np.sinks.clone());
    if old != NONE && Some(old) != np.driver && drives.get(old as usize) == Some(&n) {
        drives[old as usize] = NONE;
    }
    if let Some(d) = np.driver {
        drives[d as usize] = n;
    }
}

impl Timer {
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
        if self.graph.loops || (!topo.nets_added.is_empty() && !topo.nets_removed.is_empty()) {
            // Loop breaking depends on the whole graph.
            return Ok(Patched::Rebuild(Rebuild::Topology));
        }
        let not_netlist = || invariant("a topology edit of a timer whose source is not a netlist");
        // Before the patch: the nets the changed pins were on, the constant nets among them
        // and the vertices that go.
        let mut nets: BTreeSet<u32> = BTreeSet::new();
        let mut changed: BTreeSet<u32> = BTreeSet::new();
        let mut was: Vec<(SrcPin, Option<u32>)> = Vec::new();
        let mut gone: Vec<u32> = Vec::new();
        let mut delta = Delta::default();
        let old_base = {
            let nl = self.src.as_netlist().ok_or_else(not_netlist)?;
            let old = nl.design();
            for &i in topo.reconnected.iter().chain(&topo.removed) {
                for p in old.pins_of(i) {
                    nets.extend(nl.net_of(SrcPin(p.raw())));
                }
            }
            // The nets whose pins really change, for the rules of `kept`: a reconnected cell
            // changes the nets of the pins that moved, not of all its pins.
            for &i in &topo.removed {
                for p in old.pins_of(i) {
                    changed.extend(nl.net_of(SrcPin(p.raw())));
                }
            }
            for &i in &topo.reconnected {
                for p in old.pins_of(i) {
                    was.push((SrcPin(p.raw()), nl.net_of(SrcPin(p.raw()))));
                }
            }
            changed.extend(topo.nets_removed.iter().filter_map(|&n| nl.flat_net_of(n)));
            for &i in &topo.removed {
                for p in old.pins_of(i) {
                    gone.extend(self.graph.vertex(SrcPin(p.raw())));
                }
            }
            nets.extend(topo.nets_removed.iter().filter_map(|&n| nl.flat_net_of(n)));
            // The names and objects that go, for the check of the queries.
            for &i in &topo.removed {
                for (k, o, name) in nl.edit_objects(i) {
                    delta.names.push((k, name));
                    delta.gone.push(o);
                }
            }
            for &n in &topo.nets_removed {
                if let Some((o, names)) = nl.edit_net(n) {
                    delta.gone.push(o);
                    delta
                        .names
                        .extend(names.into_iter().map(|x| (QueryKind::Net, x)));
                }
            }
            nl.pin_base()
        };
        if !self.src.as_netlist_mut().ok_or_else(not_netlist)?.patch(
            snap,
            (
                &topo.added,
                &topo.removed,
                &topo.nets_added,
                &topo.nets_removed,
            ),
            floorplan,
        ) {
            return Ok(Patched::Rebuild(Rebuild::Topology));
        }
        let nl: &NetlistSource = self.src.as_netlist().ok_or_else(not_netlist)?;
        let new_base = nl.pin_base();
        for &i in &topo.added {
            delta
                .names
                .extend(nl.edit_objects(i).into_iter().map(|(k, _, n)| (k, n)));
        }
        for &n in &topo.nets_added {
            if let Some((_, names)) = nl.edit_net(n) {
                delta
                    .names
                    .extend(names.into_iter().map(|x| (QueryKind::Net, x)));
            }
        }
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
        let added_nets: Vec<(u32, u32)> = topo
            .nets_added
            .iter()
            .filter_map(|&n| nl.flat_net_of(n).map(|f| (f, n.raw())))
            .collect();
        nets.extend(added_nets.iter().map(|x| x.0));
        let mut shifted_pins: Vec<SrcPin> = Vec::new();
        for (pin, before) in was {
            let now = nl.net_of(pin);
            if now != before {
                changed.extend(before);
                changed.extend(now);
                shifted_pins.push(pin);
            }
        }
        for &i in &topo.added {
            for p in snap.design.pins_of(i) {
                changed.extend(nl.net_of(SrcPin(p.raw())));
            }
        }
        changed.extend(added_nets.iter().map(|x| x.0));

        // Constants propagate through the cells of a net: an edit on a constant net, a graph
        // whose levels count arcs that propagation disabled, or constraints with case analysis
        // may change which arcs are disabled, and a fresh build decides that
        // (`constants::propagate`).
        if self.graph.derived
            || !self.graph.sink_const.is_empty()
            || snap
                .design
                .constraints
                .cmds
                .iter()
                .any(|k| matches!(k.cmd, sc_db::constraints::Cmd::SetCaseAnalysis { .. }))
            || nets.iter().any(|&n| {
                self.graph
                    .nets
                    .tie
                    .get(n as usize)
                    .copied()
                    .unwrap_or(false)
            })
        {
            return Ok(Patched::Rebuild(Rebuild::Topology));
        }

        self.graph.edited = true;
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
        let mut fanin_changed: BTreeSet<u32> = BTreeSet::new();
        let mut starts: BTreeSet<u32> = BTreeSet::new();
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
            if !self.stale {
                let l = self.graph.vlevel[v as usize];
                for slot in self.vals.slots(v as usize) {
                    self.tag_levels.sub(self.vals.tag_slots[slot].0 as usize, l);
                }
            }
            self.graph.kill(v);
            self.drives[v as usize] = NONE;
            self.info[v as usize] = SPARE_INFO;
        }

        // The ports follow the number of pin rows: up when pins were added, down when an undo
        // took pin rows away (their vertices are gone by now).
        if new_base != old_base {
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
                    return Ok(Patched::Rebuild(Rebuild::Topology));
                }
                g.src_vertex.drain(lo..hi);
            }
            for i in (new_base as usize).min(g.src_vertex.len())..g.src_vertex.len() {
                let v = g.src_vertex[i];
                if v != NONE {
                    g.vertex_src[v as usize] = SrcPin(id32(i));
                }
            }
        }

        // New nets take the next indices, as the source gives them.
        for &(f, root) in &added_nets {
            if f as usize != self.graph.nets.driver.len() {
                return Ok(Patched::Rebuild(Rebuild::Topology));
            }
            self.graph.nets.name_id.push(root);
            self.graph.nets.driver.push(NONE);
            self.graph.nets.tie.push(false);
            self.graph.nets.val.push(false);
            self.loads.push(NetLoad::default());
            if let Some(w) = &mut self.wire {
                w.nets.push(None);
            }
        }
        // The new pins become vertices at the end, at level 0 for now.
        let base = self.graph.vertices();
        let mut fresh: Vec<u32> = Vec::with_capacity(recs.len());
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
        for (c, pins) in &cell_pins {
            let Some(cell) = crate::source::ObjectIndex::lib_cell(nl, *c) else {
                continue;
            };
            let find = |k: u16| pins.iter().find(|p| p.0 == k).map(|p| p.1);
            let range = self.lib.cells[cell.raw() as usize].arcs.clone();
            for a in range {
                let ar = &self.lib.arcs[a as usize];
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
        let mut reset: Vec<ArcId> = Vec::new();
        // The pins on each of those nets now: those there before that stay, and the pins of
        // the changed cells that are on it.
        let mut on: BTreeMap<u32, BTreeSet<SrcPin>> = BTreeMap::new();
        for &n in &nets {
            let ni = n as usize;
            let g = &self.graph;
            let before = (g.nets.driver[ni] != NONE)
                .then(|| g.nets.driver[ni])
                .into_iter()
                .chain(g.nets.sinks.row(ni).iter().copied())
                .map(|v| g.vertex_src[v as usize]);
            let pins: BTreeSet<SrcPin> = before
                .chain(moved_pins.iter().copied())
                .filter(|&p| p != NO_PIN && nl.net_of(p) == Some(n))
                .collect();
            on.insert(n, pins);
        }
        for (&n, pins) in &on {
            let g = &self.graph;
            let mut np = NetPins {
                driver: None,
                sinks: Vec::new(),
                tie: constant.get(&n).copied().unwrap_or(false),
            };
            // A bidirectional pin drives only a net that nothing else drives, the lowest of
            // them; otherwise it is a sink (`TimingSource::input`).
            let mut weak = Vec::new();
            for &p in pins {
                let Some(v) = g.vertex(p) else {
                    continue;
                };
                let kind = self.info[v as usize].kind;
                if kind.drives_if_alone() {
                    weak.push(v);
                } else if kind.drives() {
                    if np.driver.is_some() {
                        // Two drivers: a fresh build reports it.
                        return Ok(Patched::Rebuild(Rebuild::Topology));
                    }
                    np.driver = Some(v);
                } else {
                    np.sinks.push(v);
                }
                if v >= id32(base) {
                    net_of_fresh.insert(v, n);
                }
            }
            if np.driver.is_none() && !weak.is_empty() {
                np.driver = Some(weak.remove(0));
            }
            np.sinks.extend(weak);
            np.sinks.sort_by_key(|&v| g.vertex_src[v as usize]);
            np.tie |= np.driver.is_some_and(|d| self.is_tie_output(d));
            if np.tie && !g.nets.tie.get(n as usize).copied().unwrap_or(false) {
                // A net that becomes constant: a fresh build propagates its value.
                return Ok(Patched::Rebuild(Rebuild::Topology));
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

        // Nets whose rows an undo took away are the last ones; they have no pins now.
        let count = self.src.as_netlist().ok_or_else(not_netlist)?.net_count();
        if count < self.graph.nets.driver.len() {
            let g = &mut self.graph;
            if (count..g.nets.driver.len())
                .any(|n| g.nets.driver[n] != NONE || !g.nets.sinks.row(n).is_empty())
            {
                return Ok(Patched::Rebuild(Rebuild::Topology));
            }
            g.nets.name_id.truncate(count);
            g.nets.driver.truncate(count);
            g.nets.tie.truncate(count);
            g.nets.val.truncate(count);
            self.loads.truncate(count);
            if let Some(w) = &mut self.wire {
                w.nets.truncate(count);
                w.fallbacks.retain(|f| (f.0 as usize) < count);
            }
            nets.retain(|&n| (n as usize) < count);
            changed.retain(|&n| (n as usize) < count);
        }

        // Levels, then the new vertices into spare slots.
        let mut seeds: BTreeSet<u32> = fanin_changed.clone();
        seeds.extend(&fresh);
        let Some(moved_from) = self.graph.relevel(&seeds, job)? else {
            return Ok(Patched::Rebuild(Rebuild::Topology));
        };
        // A vertex that holds tags and changed its level moves its counts. New vertices have
        // no slots yet and lie past the arrays.
        if !self.stale {
            for (&v, &old) in &moved_from {
                if (v as usize) >= self.vals.tag_lo.len() {
                    continue;
                }
                let new = self.graph.vlevel[v as usize];
                for slot in self.vals.slots(v as usize) {
                    let t = self.vals.tag_slots[slot].0 as usize;
                    self.tag_levels.sub(t, old);
                    self.tag_levels.add(t, new);
                }
            }
        }
        let mut moved: BTreeSet<u32> = moved_from.keys().copied().collect();
        let mut place: BTreeMap<u32, u32> = BTreeMap::new();
        let mut tail = id32(base);
        for &v in &fresh {
            let l = self.graph.vlevel[v as usize] as usize;
            let t = if self.graph.free[l].is_empty() {
                tail += 1;
                tail - 1
            } else {
                self.graph.free[l].remove(0)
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
        self.ep_of.resize(nv, NONE);
        self.v_clamped.resize(nv, 0);
        self.v_clamped_ideal.resize(nv, 0);
        self.v_dropped.resize(nv, false);
        self.vals.tag_lo.resize(nv, 0);
        self.vals.tag_hi.resize(nv, 0);
        self.vals.slew.resize(nv * 4, f64::NAN);
        self.arc_delay.resize(self.graph.arcs.len());
        self.clk_reach.ensure(nv);
        self.tied.ensure(nv);
        for &v in fresh.iter().chain(&gone) {
            let vi = v as usize;
            if vi >= nv || (self.graph.is_live(v) && !fresh.contains(&v)) {
                continue;
            }
            self.vals.tag_lo[vi] = 0;
            self.vals.tag_hi[vi] = 0;
            self.vals.slew[vi * 4..vi * 4 + 4].fill(f64::NAN);
            self.v_clamped[vi] = 0;
            self.v_clamped_ideal[vi] = 0;
            self.v_dropped[vi] = false;
            self.v_fallbacks.remove(&v);
        }
        // An arc of a net that became a constant has no delay, as in a fresh build.
        for a in reset {
            self.arc_delay.set(a.0 as usize, NAN_DELAY);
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
        if let Some(why) = self.kept(&delta, &nets, &touched, job)? {
            return Ok(Patched::Rebuild(why));
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "vertex counts, compared as a fraction"
        )]
        let over = self.graph.overflow_len() as f64
            > self.knobs.overflow_rebuild * self.graph.live() as f64;
        if over {
            return Ok(Patched::Rebuild(Rebuild::Overflow));
        }

        // The frontier: its levels may have changed.
        let fwd: Vec<u32> = self.pending.fwd.iter().map(|x| x.1).collect();
        let bwd: Vec<u32> = self.pending.bwd.iter().map(|x| x.1).collect();
        self.pending.fwd.clear();
        self.pending.bwd.clear();
        for v in fwd {
            self.mark_fwd(v);
        }
        for v in bwd {
            self.mark_bwd(v);
        }
        if !self.stale {
            for &u in &starts {
                self.mark_bwd(u);
            }
            self.pending.tag_check = true;
            self.pending.notes = true;
            self.pending.latches = true;
        }
        self.stats.topology += 1;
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
        i.cell.is_some_and(|c| self.lib.pin_tie(c, i.pin))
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
            .names
            .iter()
            .any(|(k, n)| self.qlog.names_hit(*k, n, &mut visited))
            || delta.gone.iter().any(|&o| self.qlog.lists(o))
            || nets.iter().any(|&n| self.qlog.lists(ObjRef::Net(n)));
        self.stats.resolution_names += visited;
        hit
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
            Some(Rebuild::Topology)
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

    /// Why the patched graph cannot keep the timer: the clock network, the resolved
    /// constraints, the endpoints or the constant reach of an endpoint are not those the
    /// graph gives now. `None` when they are.
    ///
    /// The work is the edit's: its names (`resolution_changed`), the pins of the changed nets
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
        nets: &BTreeSet<u32>,
        t: &Touched<'_>,
        job: &Job,
    ) -> Result<Option<Rebuild>, Diagnostic> {
        if self.resolution_changed(delta, nets) {
            return Ok(Some(Rebuild::Resolution));
        }
        job.charge(delta.names.len() as u64)?;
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
            return Ok(Some(Rebuild::Topology));
        }
        if self.retie(t, job)? {
            return Ok(Some(Rebuild::Topology));
        }
        self.stats.resolution_kept += 1;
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
            let base = self.src.as_netlist().is_some_and(|nl| {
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

    /// Builds the timer again from the design its source holds with its configuration, which
    /// renumbers the graph, keeping its cursors, its statistics and its wire models (the nets,
    /// their pins, sink order and positions are those of the graph it replaces, so each net
    /// keeps the model it had; no placement or estimator is read).
    ///
    /// # Errors
    /// The errors of [`Timer::new`].
    pub(crate) fn renumber(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let design = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a graph with overflow whose source is not a netlist"))?
            .design()
            .clone();
        let libs = design
            .libs
            .clone()
            .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has no library set"))?;
        let src = NetlistSource::from_design(design.clone())?;
        let kept = self
            .wire
            .as_ref()
            .map(|w| crate::prop::wire::keep(&self.graph, w))
            .unwrap_or_default();
        let (t, _) = Timer::build(
            Box::new(src),
            crate::timer::Wires::Kept(&kept),
            &libs,
            &design.constraints,
            &self.config(),
            job,
        )?;
        let (stats, bound, para_at, place_at) =
            (self.stats, self.bound, self.para_at, self.place_at);
        let failed = self.failed.take();
        *self = t;
        self.stats = stats;
        self.stats.rebuilds += 1;
        self.stats.rebuilds_overflow += 1;
        self.bound = bound;
        self.para_at = para_at;
        self.place_at = place_at;
        self.failed = failed;
        Ok(())
    }
}

#[cfg(test)]
#[path = "edit_tests.rs"]
pub(crate) mod tests;
