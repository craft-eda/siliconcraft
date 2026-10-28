//! The timing exceptions: `set_false_path`, `set_multicycle_path` and `set_max_delay`.
//!
//! Each command becomes one [`Exception`] per check it applies to: a false path or a
//! multicycle with both `-setup` and `-hold` gives two records. The `-from`, `-through` and
//! `-to` lists resolve to [`PointSet`]s of vertices, cells and clocks. A `-from` pin must start
//! a path and a `-to` pin must end one (`TIM0251` for a maximum delay, which would need path
//! segmentation, `TIM0253` for the others).
//!
//! [`ExcIndex`] is what the propagation reads: which exceptions a launch starts in, which
//! vertices advance a `-through` list, and which exception applies at an endpoint. The order
//! of precedence: a false path, then a maximum delay, then a multicycle; within a kind the
//! more specific one (a pin or port, then a cell, then a clock); then the later command. See
//! the design page `timing-graph`.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_db::constraints::{Constraint, ObjSpec, PathSpec, RiseFall, SetupHold, StartEnd};
use sc_db::library::ArcKind as LibArcKind;

use super::query::{Obj, Want};
use super::{Cx, Resolved};
use crate::codes::{EXC_POINT_NOT_END, MAX_DELAY_INTERNAL, MCP_DEFAULT_SETUP};
use crate::delay::ArcModel;
use crate::graph::ArcKind;
use crate::source::{ObjRef, PinKind};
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
    /// Where the paths end; empty for any end.
    pub to: PointSet,
    /// The position of the command among the exception commands.
    pub order: u32,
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

    /// The key of precedence: of two exceptions that apply, the one with the larger key wins.
    #[must_use]
    pub fn key(&self) -> (u8, u8, u32) {
        (self.kind.rank(), self.specificity(), self.order)
    }

    /// Whether a path tracked by the exception from `-from` on applies to it: no `-from` and
    /// no `-through` means the exception depends on the end only.
    #[must_use]
    pub fn is_tracked(&self) -> bool {
        !self.from.is_empty() || !self.through.is_empty()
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
}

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
                for t in &e.through {
                    for &v in t.pins.iter().chain(&t.cell_pins) {
                        x.thru[v.0 as usize] = true;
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

    /// Whether vertex `v` advances a `-through` list.
    #[must_use]
    pub fn is_through(&self, v: u32) -> bool {
        self.thru.get(v as usize).copied().unwrap_or(false)
    }

    /// The state a path launched by `clock` at the pins `pins` (its startpoint: the clock pin
    /// and output of a register, or an input port) starts in: every tracked exception whose
    /// `-from` it matches, at its first `-through` list.
    #[must_use]
    pub fn start(&self, clock: crate::types::ClockId, pins: &[u32]) -> Vec<Entry> {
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
    pub fn step(&self, list: &[Exception], state: &[Entry], v: u32) -> Option<Vec<Entry>> {
        if !self.is_through(v) {
            return None;
        }
        let mut out: Option<Vec<Entry>> = None;
        for (i, &(e, pos)) in state.iter().enumerate() {
            let ex = &list[e as usize];
            if ex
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
    /// `-through` lists are complete and whose `-to` and edge match, the one of highest
    /// precedence ([`Exception::key`]).
    #[must_use]
    pub fn winner<'a>(
        &self,
        list: &'a [Exception],
        state: &[Entry],
        ep: VertexId,
        capture: ClockId,
        rf: Rf,
        check: SetupHold,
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
            if ex.check == check && edge && to && best.is_none_or(|b| ex.key() > b.key()) {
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

/// One exception command, before resolution.
pub(super) struct ExcCmd<'a> {
    /// The command name.
    pub(super) name: &'static str,
    /// What it does; the reference of a multicycle is set per check.
    pub(super) kind: ExcKind,
    /// The checks it applies to.
    pub(super) checks: Vec<SetupHold>,
    /// The reference of a multicycle as written.
    pub(super) reference: Option<StartEnd>,
    /// The edge at the endpoint.
    pub(super) rf: RiseFall,
    /// The lists.
    pub(super) path: &'a PathSpec,
}

impl Cx<'_> {
    /// A `set_false_path`, `set_multicycle_path` or `set_max_delay`: one [`Exception`] per check.
    pub(super) fn exception(&mut self, k: &Constraint, r: &mut Resolved, c: &ExcCmd<'_>) {
        let order = self.exc_order;
        self.exc_order += 1;
        let from = self.points(k, c, &c.path.from, Role::From);
        let to = self.points(k, c, &c.path.to, Role::To);
        let mut through = Some(Vec::with_capacity(c.path.through.len()));
        for spec in &c.path.through {
            let set = self.points(k, c, spec, Role::Through);
            match (set, through.as_mut()) {
                (Some(set), Some(sets)) => sets.push(set),
                _ => through = None,
            }
        }
        let (Some(from), Some(to), Some(through)) = (from, to, through) else {
            return;
        };
        for &check in &c.checks {
            let kind = match c.kind {
                ExcKind::Multicycle { mult, .. } => ExcKind::Multicycle {
                    mult,
                    // The setup multicycle counts capture cycles, the hold multicycle launch
                    // cycles, unless `-start` or `-end` says otherwise (BC09 p. 288).
                    reference: c.reference.unwrap_or(if check == SetupHold::Hold {
                        StartEnd::Start
                    } else {
                        StartEnd::End
                    }),
                },
                kind => kind,
            };
            r.exceptions.push(Exception {
                kind,
                check,
                rf: c.rf,
                from: from.clone(),
                through: through.clone(),
                to: to.clone(),
                order,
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

    /// The objects of one list as a [`PointSet`]; `None` after a diagnostic.
    fn points(
        &mut self,
        k: &Constraint,
        c: &ExcCmd<'_>,
        specs: &[ObjSpec],
        role: Role,
    ) -> Option<PointSet> {
        let mut out = PointSet::default();
        if specs.is_empty() {
            return Some(out);
        }
        let what = format!("{} {}", c.name, role.flag());
        let tiers: &[&[Want]] = match role {
            Role::From | Role::To => &[&[Want::Port, Want::Pin, Want::Cell], &[Want::Clock]],
            Role::Through => &[&[Want::Port, Want::Pin, Want::Cell], &[Want::Net]],
        };
        let objs = self.object_list(specs, k.file, &what, tiers)?;
        let mut ok = true;
        for o in objs {
            match o {
                Obj::Clock(clock) => out.clocks.push(clock),
                Obj::Src(ObjRef::Port(p) | ObjRef::Pin(p)) => {
                    // A pin that is not in the graph (not connected) is on no path.
                    let Some(v) = self.g.vertex(p).map(VertexId) else {
                        continue;
                    };
                    if role != Role::Through && !self.fits(v, role) {
                        let name = self.src.name(ObjRef::Pin(p));
                        self.not_end(k, c, role, &format!("pin `{name}`"));
                        ok = false;
                    }
                    out.pins.push(v);
                }
                Obj::Src(ObjRef::Net(n)) => {
                    let n = n as usize;
                    let d = self.g.nets.driver[n];
                    if d != crate::graph::NONE {
                        out.pins.push(VertexId(d));
                    }
                    out.pins
                        .extend(self.g.nets.sinks.row(n).iter().map(|&s| VertexId(s)));
                }
                Obj::Src(ObjRef::Cell(cell)) => {
                    out.cells.push(cell);
                    let pins = self.cell_pins(cell, k.file, k.at)?;
                    let before = out.cell_pins.len();
                    for p in pins {
                        let Some(v) = self.g.vertex(p_of(p)).map(VertexId) else {
                            continue;
                        };
                        if role == Role::Through || self.fits(v, role) {
                            out.cell_pins.push(v);
                        }
                    }
                    if role != Role::Through && out.cell_pins.len() == before {
                        let name = self.src.name(ObjRef::Cell(cell));
                        self.not_end(k, c, role, &format!("cell `{name}`"));
                        ok = false;
                    }
                }
            }
        }
        if !ok {
            return None;
        }
        out.pins.sort_unstable();
        out.pins.dedup();
        out.cell_pins.sort_unstable();
        out.cell_pins.dedup();
        out.cells.sort_unstable();
        out.cells.dedup();
        out.clocks.sort_unstable();
        out.clocks.dedup();
        Some(out)
    }

    /// Whether vertex `v` starts a path (`From`) or ends one (`To`).
    fn fits(&self, v: VertexId, role: Role) -> bool {
        let g = self.g;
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

    /// `TIM0251` (a maximum delay) or `TIM0253` for `what`, which starts no path in `-from` or
    /// ends none in `-to`.
    fn not_end(&mut self, k: &Constraint, c: &ExcCmd<'_>, role: Role, what: &str) {
        let ends = if role == Role::From {
            "starts no path"
        } else {
            "ends no path"
        };
        let d = if matches!(c.kind, ExcKind::MaxDelay(_)) {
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
                    "`{} {}`: {what} {ends}, so the exception would match nothing there; use \
                     `-through` for a pin inside a path",
                    c.name,
                    role.flag()
                ),
            )
        };
        self.diags.push(d.at(self.loc_of(k)));
    }
}

/// The source pin of a pin object.
fn p_of(o: ObjRef) -> crate::source::SrcPin {
    match o {
        ObjRef::Port(p) | ObjRef::Pin(p) => p,
        ObjRef::Cell(_) | ObjRef::Net(_) => crate::source::SrcPin(u32::MAX),
    }
}
