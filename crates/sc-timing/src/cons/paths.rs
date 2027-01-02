//! The timing exceptions: `set_false_path`, `set_multicycle_path` and `set_max_delay`.
//!
//! Each command becomes one [`Exception`] per check it applies to: a false path or a
//! multicycle with both `-setup` and `-hold` gives two records. The `-from`, `-through` and
//! `-to` lists resolve to [`PointSet`]s of vertices, cells and clocks. A `-from` pin must start
//! a path and a `-to` pin must end one (`TIM0251`, an error, for a maximum delay, which would
//! need path segmentation; `TIM0253`, a warning, for the others, and the pin is left out). An
//! object with no pin in the graph is left out with `TIM0254`. A list whose objects were all
//! left out matches nothing, so the exception is dropped: never read as an empty list.
//!
//! [`ExcIndex`] is what the propagation reads: which exceptions a launch starts in, which
//! vertices advance a `-through` list, and which exception applies at an endpoint
//! ([`Exception::beats`]). See the design page `timing-graph`.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Diagnostic, Location};
use craft_db::constraints::{Constraint, ObjSpec, PathSpec, RiseFall, SetupHold, StartEnd};
use craft_db::library::ArcKind as LibArcKind;

use super::query::{Obj, Want};
use super::{Cx, Resolved};
use crate::codes::{
    EXC_EDGE_CLOCK, EXC_FROM_CLOCK_PORT, EXC_OFF_GRAPH, EXC_POINT_NOT_END, EXC_THROUGH_CLOCK,
    EXC_THROUGH_EDGES, MAX_DELAY_INTERNAL, MCP_DEFAULT_SETUP,
};
use crate::delay::ArcModel;
use crate::graph::ArcKind;
use crate::source::{ObjRef, ObjectIndex, PinKind};
use crate::types::{ClockId, Rf, VertexId};

/// What an exception does to the paths it applies to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExcKind {
    /// The paths are not checked.
    False,
    /// The setup check is against the launch edge plus this delay, in ps.
    MaxDelay(f64),
    /// The check edge moves by `mult` periods of the reference clock: the setup edge by
    /// `mult - 1` later, the hold edge by `mult` earlier.
    Multicycle {
        /// The number of cycles.
        mult: u32,
        /// The clock whose periods count: the launch clock (`Start`) or the capture clock.
        reference: StartEnd,
    },
}

impl ExcKind {
    /// The rank of the kind in the order of precedence: higher wins.
    fn rank(self) -> u8 {
        match self {
            ExcKind::False => 2,
            ExcKind::MaxDelay(_) => 1,
            ExcKind::Multicycle { .. } => 0,
        }
    }
}

/// The objects of a `-from`, `-through` or `-to` list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PointSet {
    /// The pins and ports named directly (a net stands for its pins), sorted.
    pub pins: Vec<VertexId>,
    /// The cells, as indices of the source cells, sorted.
    pub cells: Vec<u32>,
    /// The pins the cells stand for, sorted: the startpoint pins of a cell in `-from`, its
    /// endpoint pins in `-to` and all its pins in `-through`.
    pub cell_pins: Vec<VertexId>,
    /// The clocks, sorted.
    pub clocks: Vec<ClockId>,
    /// For a `-through` list, each pin, net or cell as written, for messages: its name with its
    /// kind (``pin `u1/A` ``) and its pins in the set. Empty for `-from` and `-to`. The
    /// incremental update never compares it: a change of the constraints builds again.
    pub objects: Vec<(String, Vec<VertexId>)>,
}

impl PointSet {
    /// True when the list is empty, so that it matches every path.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty() && self.cells.is_empty() && self.clocks.is_empty()
    }

    /// Whether pin `v` is in the set, directly or through a cell.
    #[must_use]
    pub fn has_pin(&self, v: VertexId) -> bool {
        self.pins.binary_search(&v).is_ok() || self.cell_pins.binary_search(&v).is_ok()
    }

    /// How specific the set is: 3 with a pin, 2 with a cell, 1 with a clock, 0 when empty.
    #[must_use]
    pub fn rank(&self) -> u8 {
        if !self.pins.is_empty() {
            3
        } else if !self.cells.is_empty() {
            2
        } else {
            u8::from(!self.clocks.is_empty())
        }
    }
}

/// One timing exception, for one check.
#[derive(Clone, Debug, PartialEq)]
pub struct Exception {
    /// What it does.
    pub kind: ExcKind,
    /// The check it applies to: `Setup` or `Hold`, never `Both`.
    pub check: SetupHold,
    /// The edge of the data at the endpoint it applies to.
    pub rf: RiseFall,
    /// Where the paths start; empty for any start.
    pub from: PointSet,
    /// The pins the paths pass, one set per `-through`, in order.
    pub through: Vec<PointSet>,
    /// The transition the data has at the pins of each `-through` set (`-rise_through` and
    /// `-fall_through`; `Both` for `-through`), in the order of `through`.
    pub through_rf: Vec<RiseFall>,
    /// Where the paths end; empty for any end.
    pub to: PointSet,
    /// The position of the command among the exception commands.
    pub order: u32,
    /// Where the command is, for the diagnostics after the resolution.
    pub at: Location,
}

impl Exception {
    /// How specific the exception is: the most specific of its lists (3 a pin, 2 a cell, 1 a
    /// clock).
    #[must_use]
    pub fn specificity(&self) -> u8 {
        self.through
            .iter()
            .map(PointSet::rank)
            .chain([self.from.rank(), self.to.rank()])
            .max()
            .unwrap_or(0)
    }

    /// Whether this exception wins over `other` when both apply to one check. By kind: a
    /// false path, then a maximum delay (BC09 p. 222), then a multicycle; the false path
    /// first is the timer's own rule. Of two maximum delays the smaller value (BC09 p. 223:
    /// the most restrictive constraint is checked). Of two multicycles the more specific one,
    /// then the later command (the timer's own rule). Of two false paths the later command
    /// (they act alike).
    #[must_use]
    pub fn beats(&self, other: &Exception) -> bool {
        match (self.kind, other.kind) {
            (ExcKind::MaxDelay(a), ExcKind::MaxDelay(b)) => {
                a < b || (a.total_cmp(&b).is_eq() && self.order > other.order)
            }
            (ExcKind::Multicycle { .. }, ExcKind::Multicycle { .. }) => {
                (self.specificity(), self.order) > (other.specificity(), other.order)
            }
            (a, b) => (a.rank(), self.order) > (b.rank(), other.order),
        }
    }

    /// Whether a path tracked by the exception from `-from` on applies to it: no `-from` and
    /// no `-through` means the exception depends on the end only.
    #[must_use]
    pub fn is_tracked(&self) -> bool {
        !self.from.is_empty() || !self.through.is_empty()
    }

    /// The command of the exception, for messages.
    #[must_use]
    pub fn command(&self) -> &'static str {
        match self.kind {
            ExcKind::False => "set_false_path",
            ExcKind::MaxDelay(_) => "set_max_delay",
            ExcKind::Multicycle { .. } => "set_multicycle_path",
        }
    }
}

/// The state of a path in one exception: the exception and the position of the next
/// `-through` list the path must pass. The list is complete when the position is its length.
pub type Entry = (u32, u32);

/// The exceptions as the propagation reads them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExcIndex {
    /// Whether each vertex is in a `-through` list of a tracked exception.
    thru: Vec<bool>,
    /// The vertices in a `-through` list that names a transition: a tag that passes one splits
    /// by the transition.
    thru_split: BTreeSet<u32>,
    /// The tracked exceptions without `-from`: every launch starts in them.
    from_all: Vec<u32>,
    /// The tracked exceptions by the clocks of their `-from`.
    from_clock: Vec<Vec<u32>>,
    /// The tracked exceptions by the pins of their `-from`.
    from_pin: BTreeMap<VertexId, Vec<u32>>,
    /// The other exceptions by the pins of their `-to`.
    to_pin: BTreeMap<VertexId, Vec<u32>>,
    /// The other exceptions by the clocks of their `-to`.
    to_clock: Vec<Vec<u32>>,
    /// The input ports without an input delay in the `-from` of a maximum delay: they launch
    /// paths with no launch clock ([`UNCLOCKED`]).
    unclocked_from: BTreeSet<VertexId>,
    /// Whether a maximum delay has no `-to`, so that it may end at any output port.
    max_to_all: bool,
    /// The pins in the `-to` of a maximum delay.
    max_to_pins: BTreeSet<VertexId>,
}

/// The clock of a tag or a capture that has none: a path from an input port without an input
/// delay that a maximum delay starts, or the check of a maximum delay at an output port
/// without an output delay. It is outside the clock list, so no clock of the constraints can
/// be it, and its paths have a path group of their own.
pub const UNCLOCKED: ClockId = ClockId(u32::MAX);

impl ExcIndex {
    /// The index of `list` on a graph of `vertices` vertices with `clocks` clocks.
    #[must_use]
    pub fn build(list: &[Exception], vertices: usize, clocks: usize) -> ExcIndex {
        let mut x = ExcIndex {
            thru: vec![false; if list.is_empty() { 0 } else { vertices }],
            from_clock: vec![Vec::new(); clocks],
            to_clock: vec![Vec::new(); clocks],
            ..ExcIndex::default()
        };
        for (i, e) in list.iter().enumerate() {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            if matches!(e.kind, ExcKind::MaxDelay(_)) {
                if e.to.is_empty() {
                    x.max_to_all = true;
                }
                x.max_to_pins
                    .extend(e.to.pins.iter().chain(&e.to.cell_pins));
            }
            if e.is_tracked() {
                if e.from.is_empty() {
                    x.from_all.push(i);
                }
                for &c in &e.from.clocks {
                    x.from_clock[c.0 as usize].push(i);
                }
                for &v in e.from.pins.iter().chain(&e.from.cell_pins) {
                    x.from_pin.entry(v).or_default().push(i);
                }
                for (t, rf) in e.through.iter().zip(&e.through_rf) {
                    for &v in t.pins.iter().chain(&t.cell_pins) {
                        x.thru[v.0 as usize] = true;
                        if *rf != RiseFall::Both {
                            x.thru_split.insert(v.0);
                        }
                    }
                }
            } else {
                for &c in &e.to.clocks {
                    x.to_clock[c.0 as usize].push(i);
                }
                for &v in e.to.pins.iter().chain(&e.to.cell_pins) {
                    x.to_pin.entry(v).or_default().push(i);
                }
            }
        }
        for l in x.from_pin.values_mut().chain(x.to_pin.values_mut()) {
            l.dedup();
        }
        x
    }

    /// The index after a renumbering of the graph in place (`incr::renumber`): `new_of` is
    /// the new ID of each old vertex, `old_of` the old ID of each new slot (`NONE` for a
    /// spare slot).
    pub(crate) fn renumber(&mut self, new_of: &[u32], old_of: &[u32]) {
        let to = |v: VertexId| VertexId(crate::graph::renumber::renamed(new_of, v.0));
        if !self.thru.is_empty() {
            self.thru = old_of
                .iter()
                .map(|&o| self.thru.get(o as usize).copied().unwrap_or(false))
                .collect();
        }
        self.thru_split = std::mem::take(&mut self.thru_split)
            .into_iter()
            .map(|v| crate::graph::renumber::renamed(new_of, v))
            .collect();
        for map in [&mut self.from_pin, &mut self.to_pin] {
            *map = std::mem::take(map)
                .into_iter()
                .map(|(v, x)| (to(v), x))
                .collect();
        }
        for set in [&mut self.unclocked_from, &mut self.max_to_pins] {
            *set = std::mem::take(set).into_iter().map(to).collect();
        }
    }

    /// Sizes the index for a graph of `vertices` vertices, as [`ExcIndex::build`] would.
    pub(crate) fn fit(&mut self, vertices: usize) {
        if !self.thru.is_empty() {
            self.thru.resize(vertices, false);
        }
    }

    /// Whether vertex `v` advances a `-through` list.
    #[must_use]
    pub fn is_through(&self, v: u32) -> bool {
        self.thru.get(v as usize).copied().unwrap_or(false)
    }

    /// Whether a `-through` list that names a transition has vertex `v`: a tag that passes it
    /// splits by the transition of the data there.
    #[must_use]
    pub fn splits(&self, v: u32) -> bool {
        self.thru_split.contains(&v)
    }

    /// Whether input port `v` launches a path with no launch clock.
    #[must_use]
    pub fn is_unclocked_from(&self, v: VertexId) -> bool {
        self.unclocked_from.contains(&v)
    }

    /// Whether a maximum delay may end at output port `v`: one has no `-to` or names `v`.
    /// Such a port is checked even without an output delay.
    #[must_use]
    pub fn max_may_end(&self, v: VertexId) -> bool {
        self.max_to_all || self.max_to_pins.contains(&v)
    }

    /// The state a path launched by `clock` at the pins `pins` (its startpoint: the clock pin
    /// and output of a register, or an input port) starts in: every tracked exception whose
    /// `-from` it matches, at its first `-through` list.
    #[must_use]
    pub fn start(&self, clock: ClockId, pins: &[u32]) -> Vec<Entry> {
        if self.from_all.is_empty()
            && self.from_pin.is_empty()
            && self.from_clock.iter().all(Vec::is_empty)
        {
            return Vec::new();
        }
        let mut es = self.from_all.clone();
        if let Some(l) = self.from_clock.get(clock.0 as usize) {
            es.extend_from_slice(l);
        }
        for &p in pins {
            if let Some(l) = self.from_pin.get(&VertexId(p)) {
                es.extend_from_slice(l);
            }
        }
        es.sort_unstable();
        es.dedup();
        es.into_iter().map(|e| (e, 0)).collect()
    }

    /// The state `state` after the path passes vertex `v`, or `None` when it stays as it is.
    #[must_use]
    pub fn step(&self, list: &[Exception], state: &[Entry], v: u32, rf: Rf) -> Option<Vec<Entry>> {
        if !self.is_through(v) {
            return None;
        }
        let mut out: Option<Vec<Entry>> = None;
        for (i, &(e, pos)) in state.iter().enumerate() {
            let ex = &list[e as usize];
            let edge = match ex.through_rf.get(pos as usize) {
                Some(RiseFall::Rise) => rf == Rf::Rise,
                Some(RiseFall::Fall) => rf == Rf::Fall,
                _ => true,
            };
            if edge
                && ex
                    .through
                    .get(pos as usize)
                    .is_some_and(|t| t.has_pin(VertexId(v)))
            {
                out.get_or_insert_with(|| state.to_vec())[i].1 = pos + 1;
            }
        }
        out
    }

    /// The exception that applies to check `check` of a path in state `state` that ends at
    /// endpoint `ep` with data edge `rf` and is captured by `capture`: of those whose
    /// `-through` lists are complete and whose `-to` and edge match, the one that beats the
    /// others ([`Exception::beats`]). With `skip_false` the false paths are left out.
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "the path, its end and the check")]
    pub fn winner<'a>(
        &self,
        list: &'a [Exception],
        state: &[Entry],
        ep: VertexId,
        capture: ClockId,
        rf: Rf,
        check: SetupHold,
        skip_false: bool,
    ) -> Option<&'a Exception> {
        let tracked = state
            .iter()
            .filter(|&&(e, pos)| list[e as usize].through.len() == pos as usize)
            .map(|&(e, _)| e);
        let by_end = self
            .to_pin
            .get(&ep)
            .into_iter()
            .flatten()
            .chain(self.to_clock.get(capture.0 as usize).into_iter().flatten())
            .copied();
        let mut best: Option<&Exception> = None;
        for e in tracked.chain(by_end) {
            let ex = &list[e as usize];
            let edge = match ex.rf {
                RiseFall::Both => true,
                RiseFall::Rise => rf == Rf::Rise,
                RiseFall::Fall => rf == Rf::Fall,
            };
            let to = ex.to.is_empty() || ex.to.has_pin(ep) || ex.to.clocks.contains(&capture);
            let skip = skip_false && ex.kind == ExcKind::False;
            if ex.check == check && edge && to && !skip && best.is_none_or(|b| ex.beats(b)) {
                best = Some(ex);
            }
        }
        best
    }
}

/// Which list of an exception is being resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    From,
    Through,
    To,
}

impl Role {
    fn flag(self) -> &'static str {
        match self {
            Role::From => "-from",
            Role::Through => "-through",
            Role::To => "-to",
        }
    }
}

/// What an exception command does, before it is split into one record per check.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum CmdKind {
    /// `set_false_path`.
    False,
    /// `set_max_delay` with its value in ps.
    MaxDelay(f64),
    /// `set_multicycle_path` with its number of cycles.
    Multicycle(u32),
}

/// One exception command, before resolution.
pub(super) struct ExcCmd<'a> {
    /// The command name.
    pub(super) name: &'static str,
    /// What it does.
    pub(super) kind: CmdKind,
    /// The checks it applies to.
    pub(super) checks: Vec<SetupHold>,
    /// The reference of a multicycle as written.
    pub(super) reference: Option<StartEnd>,
    /// The edge at the endpoint.
    pub(super) rf: RiseFall,
    /// The lists.
    pub(super) path: &'a PathSpec,
}

/// A resolved list.
enum Points {
    /// The objects of the list.
    Set(PointSet),
    /// Every object was left out with a warning: the exception matches nothing.
    Nothing,
    /// An error.
    Failed,
}

impl Cx<'_> {
    /// A `set_false_path`, `set_multicycle_path` or `set_max_delay`: one [`Exception`] per
    /// check. A list whose objects were all left out matches nothing, so the exception is
    /// dropped (never read as an empty list, which would match every path).
    pub(super) fn exception(&mut self, k: &Constraint, r: &mut Resolved, c: &ExcCmd<'_>) {
        let order = self.exc_order;
        self.exc_order += 1;
        // The database refuses such a command; a set that came another way is not read, as
        // the index would pair the lists with the wrong edges.
        if c.path.through.len() != c.path.through_rf.len() {
            self.diags.push(
                Diagnostic::new(
                    EXC_THROUGH_EDGES,
                    format!(
                        "`{}` has {} `-through` lists and {} `-through` edges",
                        c.name,
                        c.path.through.len(),
                        c.path.through_rf.len()
                    ),
                )
                .at(self.loc_of(k)),
            );
            return;
        }
        let mut lists = vec![
            self.points(k, c, &c.path.from, Role::From),
            self.points(k, c, &c.path.to, Role::To),
        ];
        for spec in &c.path.through {
            lists.push(self.points(k, c, spec, Role::Through));
        }
        if lists.iter().any(|l| matches!(l, Points::Failed)) {
            return;
        }
        let mut sets = Vec::with_capacity(lists.len());
        for l in lists {
            match l {
                Points::Set(s) => sets.push(s),
                Points::Nothing | Points::Failed => return,
            }
        }
        let through = sets.split_off(2);
        let (from, to) = (sets.swap_remove(0), sets.swap_remove(0));
        for &check in &c.checks {
            let kind = match c.kind {
                CmdKind::False => ExcKind::False,
                CmdKind::MaxDelay(v) => ExcKind::MaxDelay(v),
                CmdKind::Multicycle(mult) => ExcKind::Multicycle {
                    mult,
                    // The setup multicycle counts capture cycles, the hold multicycle launch
                    // cycles, unless `-start` or `-end` says otherwise (BC09 p. 288).
                    reference: c.reference.unwrap_or(if check == SetupHold::Hold {
                        StartEnd::Start
                    } else {
                        StartEnd::End
                    }),
                },
            };
            r.exceptions.push(Exception {
                kind,
                check,
                rf: c.rf,
                through_rf: c.path.through_rf.clone(),
                from: from.clone(),
                through: through.clone(),
                to: to.clone(),
                order,
                at: self.loc_of(k),
            });
        }
    }

    /// The note of a multicycle without `-setup` or `-hold`.
    pub(super) fn mcp_default_note(&mut self, k: &Constraint) {
        self.diags.push(
            Diagnostic::new(
                MCP_DEFAULT_SETUP,
                "`set_multicycle_path` has neither `-setup` nor `-hold`; it applies to setup",
            )
            .at(self.loc_of(k)),
        );
    }

    /// The objects of one list.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of object")]
    fn points(&mut self, k: &Constraint, c: &ExcCmd<'_>, specs: &[ObjSpec], role: Role) -> Points {
        let mut out = PointSet::default();
        if specs.is_empty() {
            return Points::Set(out);
        }
        let what = format!("{} {}", c.name, role.flag());
        let tiers: &[&[Want]] = match role {
            Role::From | Role::To => &[&[Want::Port, Want::Pin, Want::Cell], &[Want::Clock]],
            Role::Through => &[&[Want::Port, Want::Pin, Want::Cell], &[Want::Net]],
        };
        self.hier_use = if role == Role::Through {
            super::query::HierUse::Through
        } else {
            super::query::HierUse::Net
        };
        let objs = self.object_list(specs, k.file, &what, tiers);
        self.hier_use = super::query::HierUse::Net;
        let Some(objs) = objs else {
            return Points::Failed;
        };
        let mut ok = true;
        for o in objs {
            match o {
                // No exception command takes a design: the query refuses it (`TIM0216`).
                Obj::Design => {}
                // A pin of a module instance stands for the pins across its border.
                Obj::Hier(i) => {
                    let h = self.hiers[i as usize].clone();
                    let pins = match self.far_side(&h) {
                        Ok(pins) => pins,
                        Err(why) => {
                            let loc = self.loc_of(k);
                            self.stale_pin(&h, &why, &what, loc);
                            ok = false;
                            continue;
                        }
                    };
                    let mut on: Vec<VertexId> = Vec::new();
                    for p in pins {
                        on.extend(self.g().vertex(p).map(VertexId));
                        // A port that the graph split takes the paths into it at its end.
                        on.extend(
                            self.g()
                                .shadows_of(p)
                                .filter(|&v| self.g().is_end(v))
                                .map(VertexId),
                        );
                    }
                    // A bidirectional pin leads to the added nets of its net as well: the port
                    // end of a split port is reached there.
                    if h.dir == crate::source::HierDir::Inout {
                        for added in self.g().split_nets_of(h.net) {
                            let added = added as usize;
                            on.push(VertexId(self.g().nets.driver[added]));
                            on.extend(self.g().nets.sinks.row(added).iter().map(|&s| VertexId(s)));
                        }
                    }
                    if on.is_empty() {
                        self.off_graph(k, c, role, &format!("hierarchy pin `{}`", h.name));
                        continue;
                    }
                    out.pins.extend(on.iter().copied());
                    out.objects
                        .push((format!("hierarchy pin `{}`", h.name), on));
                }
                Obj::Clock(clock) => {
                    if role == Role::To && c.rf != RiseFall::Both {
                        let name = self.clocks[clock.0 as usize].name.clone();
                        self.diags.push(
                            Diagnostic::new(
                                EXC_EDGE_CLOCK,
                                format!(
                                    "`{}`: `-rise_to` or `-fall_to` names clock `{name}`; no \
                                     held source says whether the edge is that of the clock \
                                     or of the data, so the timer does not guess",
                                    c.name
                                ),
                            )
                            .at(self.loc_of(k)),
                        );
                        ok = false;
                    }
                    out.clocks.push(clock);
                }
                Obj::Src(ObjRef::Port(p) | ObjRef::Pin(p)) => {
                    let name = self.src.name(ObjRef::Pin(p));
                    // The paths that drive a split bidirectional port end at a vertex of their own.
                    let found = match role {
                        Role::To => self.g().end_vertex(p).or_else(|| self.g().vertex(p)),
                        _ => self.g().vertex(p),
                    };
                    let Some(v) = found.map(VertexId) else {
                        self.off_graph(k, c, role, &format!("pin `{name}`"));
                        continue;
                    };
                    if role != Role::Through && !self.fits(v, role) {
                        ok &= self.not_end(k, c, role, &format!("pin `{name}`"));
                        continue;
                    }
                    out.pins.push(v);
                    if role == Role::Through {
                        // The driver side of a split bidirectional pin and the end of a split
                        // port are the same pin: a path through it passes them.
                        let mut all = vec![v];
                        all.extend(self.g().shadows_of(p).map(VertexId));
                        out.pins.extend(all[1..].iter().copied());
                        out.objects.push((format!("pin `{name}`"), all));
                    }
                }
                Obj::Src(ObjRef::Net(n)) => {
                    let n = n as usize;
                    let d = self.g().nets.driver[n];
                    let before = out.pins.len();
                    if d != crate::graph::NONE {
                        out.pins.push(VertexId(d));
                    }
                    out.pins
                        .extend(self.g().nets.sinks.row(n).iter().map(|&s| VertexId(s)));
                    // The nets a split of the pins on this net added: their drivers are the
                    // driver sides of the pads.
                    for added in self.g().split_nets_of(u32::try_from(n).unwrap_or(u32::MAX)) {
                        let added = added as usize;
                        out.pins.push(VertexId(self.g().nets.driver[added]));
                        out.pins
                            .extend(self.g().nets.sinks.row(added).iter().map(|&s| VertexId(s)));
                    }
                    let name = self.src.name(ObjRef::Net(u32::try_from(n).unwrap_or(0)));
                    if out.pins.len() == before {
                        self.off_graph(k, c, role, &format!("net `{name}`"));
                    } else if role == Role::Through {
                        let pins = out.pins[before..].to_vec();
                        out.objects.push((format!("net `{name}`"), pins));
                    }
                }
                Obj::Src(ObjRef::Cell(cell)) => {
                    let name = self.src.name(ObjRef::Cell(cell));
                    let Some(pins) = self.cell_pins(cell, k.file, k.at) else {
                        return Points::Failed;
                    };
                    let on: Vec<VertexId> = pins
                        .into_iter()
                        .filter_map(|p| match p {
                            ObjRef::Port(p) | ObjRef::Pin(p) => self.g().vertex(p).map(VertexId),
                            ObjRef::Cell(_) | ObjRef::Net(_) => None,
                        })
                        .collect();
                    if on.is_empty() {
                        self.off_graph(k, c, role, &format!("cell `{name}`"));
                        continue;
                    }
                    let mut fit: Vec<VertexId> = on
                        .iter()
                        .copied()
                        .filter(|&v| role == Role::Through || self.fits(v, role))
                        .collect();
                    // The driver sides of the split pins of the cell are pins of the cell in
                    // `-through`. In `-from` they start no path: only the pins that fit do.
                    if role == Role::Through {
                        for &v in &on {
                            let pin = self.g().vertex_src[v.0 as usize];
                            fit.extend(
                                self.g()
                                    .shadows_of(pin)
                                    .filter(|&s| !self.g().is_end(s))
                                    .map(VertexId),
                            );
                        }
                    }
                    if fit.is_empty() {
                        ok &= self.not_end(k, c, role, &format!("cell `{name}`"));
                        continue;
                    }
                    out.cells.push(cell);
                    if role == Role::Through {
                        out.objects.push((format!("cell `{name}`"), fit.clone()));
                    }
                    out.cell_pins.extend(fit);
                }
            }
        }
        if !ok {
            return Points::Failed;
        }
        if out.is_empty() {
            return Points::Nothing;
        }
        out.pins.sort_unstable();
        out.pins.dedup();
        out.cell_pins.sort_unstable();
        out.cell_pins.dedup();
        out.cells.sort_unstable();
        out.cells.dedup();
        out.clocks.sort_unstable();
        out.clocks.dedup();
        Points::Set(out)
    }

    /// Whether vertex `v` starts a path (`From`) or ends one (`To`).
    fn fits(&self, v: VertexId, role: Role) -> bool {
        let g = self.g();
        let vi = v.0 as usize;
        let port = self.src.port_kind(g.vertex_src[vi]);
        match role {
            Role::From => {
                matches!(port, Some(PinKind::InPort | PinKind::InOutPort))
                    // The output of a register or latch.
                    || g.fanin.row(vi).iter().any(|a| {
                        let ai = a.0 as usize;
                        g.arcs.cut[ai] && matches!(g.arcs.kind[ai], ArcKind::Cell(_))
                    })
                    // The clock pin of a register or latch.
                    || g.fanout.row(vi).iter().any(|a| {
                        let ai = a.0 as usize;
                        let ArcKind::Cell(m) = g.arcs.kind[ai] else {
                            return false;
                        };
                        let ArcModel::Lib(la) = g.models[m as usize] else {
                            return false;
                        };
                        g.arcs.cut[ai]
                            && matches!(
                                self.lib.arcs[la as usize].kind,
                                LibArcKind::RisingEdge | LibArcKind::FallingEdge
                            )
                    })
            }
            Role::To => {
                matches!(port, Some(PinKind::OutPort | PinKind::InOutPort))
                    || g.fanin
                        .row(vi)
                        .iter()
                        .any(|a| matches!(g.arcs.kind[a.0 as usize], ArcKind::Check(_)))
            }
            Role::Through => true,
        }
    }

    /// `TIM0254` for `what`, an object of a list that is on no path; it is left out.
    fn off_graph(&mut self, k: &Constraint, c: &ExcCmd<'_>, role: Role, what: &str) {
        self.diags.push(
            Diagnostic::new(
                EXC_OFF_GRAPH,
                format!(
                    "`{} {}`: {what} is on no path (it has no pin in the timing graph); it is \
                     left out, and a list left empty matches nothing",
                    c.name,
                    role.flag()
                ),
            )
            .at(self.loc_of(k)),
        );
    }

    /// For `what`, which starts no path in `-from` or ends none in `-to`: `TIM0251` (an error)
    /// for a maximum delay, `TIM0253` (a warning; it is left out) for the others. Whether the
    /// list can go on.
    fn not_end(&mut self, k: &Constraint, c: &ExcCmd<'_>, role: Role, what: &str) -> bool {
        let ends = if role == Role::From {
            "starts no path"
        } else {
            "ends no path"
        };
        let max = matches!(c.kind, CmdKind::MaxDelay(_));
        let d = if max {
            Diagnostic::new(
                MAX_DELAY_INTERNAL,
                format!(
                    "`{} {}`: {what} {ends}; a maximum delay on it needs path segmentation, \
                     which issue #134 adds",
                    c.name,
                    role.flag()
                ),
            )
        } else {
            Diagnostic::new(
                EXC_POINT_NOT_END,
                format!(
                    "`{} {}`: {what} {ends}, so it is left out and a list left empty matches \
                     nothing; use `-through` for a pin inside a path, or `-from` the clock for \
                     a pin where a clock starts as data",
                    c.name,
                    role.flag()
                ),
            )
        };
        self.diags.push(d.at(self.loc_of(k)));
        !max
    }
}

/// `TIM0256` for each exception (once per command) whose `-from` names an input port that a
/// clock is defined on: the clock network is ideal and carries no data, so no path starts at
/// the port. The clock's paths are named by `-from` the clock.
pub(super) fn from_clock_ports(
    r: &Resolved,
    src: &dyn crate::source::ObjectIndex,
    g: &crate::graph::Graph,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut done = BTreeSet::new();
    for e in &r.exceptions {
        if !done.insert(e.order) {
            continue;
        }
        for &v in &e.from.pins {
            let Some(&(_, clock)) = r
                .clock_sources
                .iter()
                .find(|(s, c)| *s == v && r.clocks[c.0 as usize].generated.is_none())
            else {
                continue;
            };
            let p = g.vertex_src[v.0 as usize];
            if !matches!(src.port_kind(p), Some(PinKind::InPort | PinKind::InOutPort)) {
                continue;
            }
            let (port, name) = (src.name(ObjRef::Port(p)), &r.clocks[clock.0 as usize].name);
            out.push(
                Diagnostic::new(
                    EXC_FROM_CLOCK_PORT,
                    format!(
                        "`{} -from`: port `{port}` is the source of clock `{name}`, whose \
                         network carries no data, so no path starts there; write `-from \
                         [get_clocks {name}]` for the paths of the clock",
                        e.command()
                    ),
                )
                .at(e.at.clone()),
            );
        }
    }
    out
}

/// `TIM0255` for each exception (once per command) with a `-through` pin of the ideal clock
/// network, which carries no data: no path passes there. Checked after the clock trace.
#[must_use]
pub fn through_clock_pins(r: &Resolved, clk: &super::clocks::ClockNet) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut done = BTreeSet::new();
    for e in &r.exceptions {
        if !done.insert(e.order) {
            continue;
        }
        // A pin, or a cell or net whose pins are all on the network: a cell with a data pin
        // (such as the enable of a clock gate) still matches there.
        let hit = e
            .through
            .iter()
            .flat_map(|t| &t.objects)
            .find(|(_, pins)| !pins.is_empty() && pins.iter().all(|&v| clk.is_member(v)));
        if let Some((what, _)) = hit {
            out.push(
                Diagnostic::new(
                    EXC_THROUGH_CLOCK,
                    format!(
                        "`{} -through`: {what} is on the ideal clock network, which carries no \
                         data, so no path of the exception passes there",
                        e.command(),
                    ),
                )
                .at(e.at.clone()),
            );
        }
    }
    out
}

/// The input ports without an input delay (and no clock source) in the `-from` of a maximum
/// delay: they start paths with no launch clock ([`UNCLOCKED`]).
pub(super) fn unclocked_ports(
    r: &Resolved,
    src: &dyn crate::source::ObjectIndex,
    g: &crate::graph::Graph,
) -> BTreeSet<VertexId> {
    let mut from = BTreeSet::new();
    let kind = |v: VertexId| src.port_kind(g.vertex_src[v.0 as usize]);
    for e in &r.exceptions {
        if !matches!(e.kind, ExcKind::MaxDelay(_)) {
            continue;
        }
        let starts: Vec<VertexId> = e
            .from
            .pins
            .iter()
            .copied()
            .filter(|&v| matches!(kind(v), Some(PinKind::InPort | PinKind::InOutPort)))
            .filter(|&v| {
                !r.io_delays
                    .iter()
                    .any(|d| d.dir == craft_db::constraints::IoDir::Input && d.port == v)
            })
            .filter(|&v| !r.clock_sources.iter().any(|s| s.0 == v))
            .collect();
        from.extend(starts);
    }
    from
}

impl ExcIndex {
    /// Sets the input ports that start paths with no launch clock.
    pub(super) fn set_unclocked(&mut self, from: BTreeSet<VertexId>) {
        self.unclocked_from = from;
    }
}
