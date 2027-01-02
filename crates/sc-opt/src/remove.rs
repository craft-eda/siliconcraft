//! Taking inserted buffers out again: the trees of buffers that a repair step put in
//! (`InstOrigin::Repair`) collapse onto the net of the driver above them.
//!
//! [`candidates`] lists the buffers a [`Scope`] allows. [`plan`] groups a set of them into trees by root (the
//! input net of the topmost buffer of the set) and makes, per tree in parallel, the edit: the
//! buffers go, the nets they drive go, and every other pin on those nets moves to the root net.
//! A tree is kept whole when that edit would not keep the function or cannot be made (see
//! [`Keep`]). [`apply`] makes the edit in a transaction; [`verify`] checks it from the operation
//! log and the design before, without the plan. Both read a buffer by its Liberty function
//! ([`buffer_pins`], the rule `apply` checks for every buffer it adds).
//!
//! Memory: the set, the input net of each member, and per task the nets and pins of one tree;
//! the plan of all trees (the size of the edit). The one pass over a design table is the list of
//! candidate instances ([`candidates`]), in fixed blocks in parallel, and the list of routed nets when
//! the design has routing.

use crate::hooks::{RemoveFault, armed};
use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Code, Diagnostic};
use craft_core::id::{InstId, NetId, PinId, SegId, ViaId};
use craft_core::names::NameLookup;
use craft_db::library::{Master, PinDirection};
use craft_db::{Design, InstOrigin, LibSet, MasterRef, Op, PlaceStatus, Txn};

use crate::codes::{REMOVAL_CHECK, REMOVAL_CHECK_ALL};
use crate::edit::buffer_pins;
use crate::segment::Hier;

/// Why a tree of inserted buffers stays as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Keep {
    /// A member is no buffer by function or has a connected pin besides its input and output.
    NotBuffer,
    /// A net a member drives carries a port.
    Port,
    /// A net a member drives has routing.
    Routed,
    /// A net a member drives is constant.
    Constant,
    /// A net a member drives has another pin that drives, or a bidirectional pin.
    OtherDriver,
    /// A member is fixed.
    Fixed,
    /// The members drive each other in a loop.
    Loop,
    /// A member, the root net or a net a member drives is `dont_touch`.
    DontTouch,
    /// A net of the tree is on the clock network ([`Scope::All`] only).
    Clock,
    /// A buffer, a pin of one or a net of the tree is named by a constraint command
    /// ([`Scope::All`] only).
    Constrained,
}

impl Keep {
    /// The reason in words.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Keep::NotBuffer => "a buffer of the tree is no plain buffer",
            Keep::Port => "a net of the tree carries a port",
            Keep::Routed => "a net of the tree has routing",
            Keep::Constant => "a net of the tree is constant",
            Keep::OtherDriver => "a net of the tree has another driver or a bidirectional pin",
            Keep::Fixed => "a buffer of the tree is fixed",
            Keep::Loop => "the buffers drive each other in a loop",
            Keep::DontTouch => "a buffer or a net of the tree is marked don't-touch",
            Keep::Clock => "a net of the tree is on the clock network",
            Keep::Constrained => "a buffer, a pin or a net of the tree is named by a constraint",
        }
    }
}

/// A constraint command that names an object, as the note of a kept tree writes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Named {
    /// The command, such as `set_false_path`.
    pub command: String,
    /// Where it is: the file and the line, or the byte offset when the file cannot be read.
    pub at: String,
}

/// What a removal of every buffer reads besides the netlist: the nets of the clock network and
/// the objects the constraints name. The caller makes it from the timer and the stored
/// constraints; this crate reads it and runs no timer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Guard {
    /// The nets on the clock network, by the clock propagation of the timer.
    pub clock_nets: BTreeSet<NetId>,
    /// The instances a constraint names: the cell itself or one of its pins.
    pub named_insts: BTreeMap<InstId, Named>,
    /// The nets a constraint names.
    pub named_nets: BTreeMap<NetId, Named>,
}

/// Which buffers a removal may take out.
#[derive(Clone, Copy, Debug)]
pub enum Scope<'g> {
    /// The buffers a repair step inserted (marked `Repair`): today's rule.
    Marked,
    /// Every plain buffer by its Liberty function that is not marked `Hold`, has no Liberty
    /// `dont_touch` and is not kept by the [`Guard`].
    All(&'g Guard),
}

/// The removal of one tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree {
    /// The net the loads go to: the input net of the topmost member.
    pub root: NetId,
    /// The members, ascending.
    pub insts: Vec<InstId>,
    /// The nets they drive, ascending.
    pub nets: Vec<NetId>,
    /// The pins that move to `root`, ascending.
    pub moves: Vec<PinId>,
}

/// A tree that stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// The root net, `None` for a loop.
    pub root: Option<NetId>,
    /// The members.
    pub insts: Vec<InstId>,
    /// Why.
    pub why: Keep,
    /// The constraint command for [`Keep::Constrained`].
    pub named: Option<Named>,
}

/// The removal of a set of inserted buffers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemovePlan {
    /// The trees that go, in root order.
    pub trees: Vec<Tree>,
    /// The trees that stay, in root order (loops last).
    pub kept: Vec<Kept>,
}

impl RemovePlan {
    /// Moves the trees that touch a marked object (a member, the root net or a net a member
    /// drives) to the trees that stay, with [`Keep::DontTouch`], and records the objects in
    /// `guard` as blocking [`crate::Fix::Remove`].
    pub fn keep_dont_touch(&mut self, guard: &mut crate::Guard<'_>) {
        let trees = std::mem::take(&mut self.trees);
        let mut stay = Vec::new();
        for t in trees {
            let mut free = guard.net_free(t.root, crate::Fix::Remove);
            for &i in &t.insts {
                free &= guard.inst_free(i, crate::Fix::Remove);
            }
            for &n in &t.nets {
                free &= guard.net_free(n, crate::Fix::Remove);
            }
            if free {
                self.trees.push(t);
            } else {
                stay.push(Kept {
                    root: Some(t.root),
                    insts: t.insts,
                    why: Keep::DontTouch,
                    named: None,
                });
            }
        }
        self.kept.splice(0..0, stay);
    }

    /// The buffers that go.
    #[must_use]
    pub fn buffers(&self) -> usize {
        self.trees.iter().map(|t| t.insts.len()).sum()
    }

    /// The nets that go, ascending.
    #[must_use]
    pub fn nets(&self) -> Vec<NetId> {
        let mut nets: Vec<NetId> = self
            .trees
            .iter()
            .flat_map(|t| t.nets.iter().copied())
            .collect();
        nets.sort_unstable();
        nets.dedup();
        nets
    }
}

/// The live instances of `snap` that `scope` allows, ascending: [`candidates`] over every block
/// of the instance table, in parallel.
///
/// # Errors
/// A failed worker.
pub fn candidates_of(
    snap: &craft_db::Snapshot,
    scope: Scope<'_>,
) -> Result<Vec<InstId>, Diagnostic> {
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return Ok(Vec::new());
    };
    let blocks: Vec<u32> = (0..d.insts.len().div_ceil(BLOCK)).collect();
    // The fault is read here: the blocks run on pool threads, which do not see it.
    let cand = Cand::read();
    let parts = craft_kernel::try_map(&blocks, |_, &b| {
        Ok(candidates_with(d, libs, b, scope, cand))
    })?;
    Ok(parts.into_iter().flatten().collect())
}

/// The instance rows of one block of [`candidates`]: `BLOCK` rows each.
pub const BLOCK: u32 = 1 << 16;

/// The live instances of block `b` (rows `b * BLOCK ..`) that `scope` allows a removal to take
/// out, ascending: under [`Scope::Marked`] the ones marked as inserted by a repair step; under
/// [`Scope::All`] every plain buffer by its Liberty function (one input, one output, no other
/// connected pin) that is not marked `Hold` and has no Liberty `dont_touch`. The caller maps the
/// blocks `0..d.insts.len().div_ceil(BLOCK)` in parallel and joins them in block order.
#[must_use]
pub fn candidates(d: &Design, libs: &LibSet, b: u32, scope: Scope<'_>) -> Vec<InstId> {
    candidates_with(d, libs, b, scope, Cand::read())
}

/// [`candidates`] with the test fault `netlist_candidate` given, for a caller that maps the blocks
/// on other threads.
fn candidates_with(d: &Design, libs: &LibSet, b: u32, scope: Scope<'_>, cand: Cand) -> Vec<InstId> {
    let len = d.insts.len();
    let lo = b.saturating_mul(BLOCK).min(len);
    (lo..lo.saturating_add(BLOCK).min(len))
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i) && allowed(d, libs, i, scope, cand))
        .collect()
}

/// Whether instance `i` carries the mark `origin`.
fn marked_by(d: &Design, i: InstId, origin: InstOrigin, netlist_fault: bool) -> bool {
    let o = d.insts.origin_of(i);
    o == origin || (netlist_fault && o == InstOrigin::Netlist)
}

/// Whether `scope` allows the removal of instance `i` (live).
fn allowed(d: &Design, libs: &LibSet, i: InstId, scope: Scope<'_>, cand: Cand) -> bool {
    match scope {
        Scope::Marked => marked_by(d, i, InstOrigin::Repair, cand.netlist),
        Scope::All(_) => {
            d.insts.origin_of(i) != InstOrigin::Hold
                && !dont_touch(d, libs, i)
                && (cand.not_plain || member_pins(d, libs, i).is_some())
        }
    }
}

/// Whether the cell of instance `i` has the Liberty `dont_touch`, as far as the library keeps
/// it: it keeps the flag for the cells it keeps I/O data of ([`craft_db::library::MasterIo`]).
fn dont_touch(d: &Design, libs: &LibSet, i: InstId) -> bool {
    match *d.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) => libs.master(c).io.as_ref().is_some_and(|io| io.dont_touch),
        MasterRef::Module(_) => false,
    }
}

/// The input and output pin of a member, `None` when it is no plain buffer or has another
/// connected pin.
#[allow(
    clippy::many_single_char_names,
    reason = "a and z are the input and output pin, d the design, c the cell"
)]
pub(crate) fn member_pins(d: &Design, libs: &LibSet, i: InstId) -> Option<(PinId, PinId)> {
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        return None;
    };
    let (input, output) = buffer_pins(libs.master(c))?;
    let (mut a, mut z) = (None, None);
    for p in d.pins_of(i) {
        let name = d.name(*d.pins.port.get(p.raw()));
        if name == input {
            a = Some(p);
        } else if name == output {
            z = Some(p);
        } else if d.pins.net.get(p.raw()).is_some() {
            return None;
        }
    }
    Some((a?, z?))
}

/// The net of a pin.
fn net_of(d: &Design, p: PinId) -> Option<NetId> {
    *d.pins.net.get(p.raw())
}

/// The members of a removal grouped into trees: [`group`] makes it, the caller plans every
/// tree ([`Grouping::tree`], independent, so in parallel) and joins the results in root order
/// ([`Grouping::finish`]).
pub struct Grouping<'h, 'a> {
    hier: &'h Hier<'a>,
    set: Vec<InstId>,
    pins: Vec<Option<(PinId, PinId)>>,
    routed: &'h BTreeSet<NetId>,
    /// Buffers [`Scope::All`] left out of the set because their own net or the guard keeps
    /// them: each stays as a leaf of the tree above it and a root of its own.
    excluded: Vec<Kept>,
    /// The trees: root net and the members (indices into `set`).
    roots: Vec<(NetId, Vec<usize>)>,
    /// Members with no input net.
    lone: Vec<usize>,
    /// Members in a loop.
    loops: Vec<usize>,
    /// The test faults, read on the thread that made the grouping: the trees are planned on
    /// the threads of a pool, which do not see the fault of the caller.
    faults: Faults,
}

/// The faults of [`RemoveFault`] that the choice of the candidates reads, taken once on the
/// caller, because the blocks of the instance table run on pool threads.
#[derive(Clone, Copy, Debug, Default)]
struct Cand {
    netlist: bool,
    not_plain: bool,
}

impl Cand {
    fn read() -> Cand {
        Cand {
            netlist: armed(RemoveFault::NetlistCandidate),
            not_plain: armed(RemoveFault::NotPlainGoes),
        }
    }
}

/// The faults of [`RemoveFault`] that the planning of a tree reads, taken once.
#[derive(Clone, Copy, Debug)]
struct Faults {
    fixed_goes: bool,
    port_net_goes: bool,
}

impl Faults {
    fn read() -> Faults {
        Faults {
            fixed_goes: armed(RemoveFault::FixedGoes),
            port_net_goes: armed(RemoveFault::PortNetGoes),
        }
    }
}

impl Grouping<'_, '_> {
    /// The trees, in root order: the indices for [`Grouping::tree`].
    #[must_use]
    pub fn trees(&self) -> usize {
        self.roots.len()
    }

    /// The removal of tree `k`.
    ///
    /// # Errors
    /// The tree stays, with the reason ([`Kept`]).
    pub fn tree(&self, k: usize) -> Result<Tree, Kept> {
        let (root, ks) = &self.roots[k];
        plan_tree(self, *root, ks)
    }

    /// The plan from the results of [`Grouping::tree`] in tree order.
    #[must_use]
    pub fn finish(self, results: Vec<Result<Tree, Kept>>) -> RemovePlan {
        let mut out = RemovePlan::default();
        for r in results {
            match r {
                Ok(t) => out.trees.push(t),
                Err(k) => out.kept.push(k),
            }
        }
        out.kept.extend(self.excluded);
        for k in self.lone {
            out.kept.push(Kept {
                root: None,
                insts: vec![self.set[k]],
                why: Keep::NotBuffer,
                named: None,
            });
        }
        if !self.loops.is_empty() {
            out.kept.push(Kept {
                root: None,
                insts: self.loops.iter().map(|&k| self.set[k]).collect(),
                why: Keep::Loop,
                named: None,
            });
        }
        out
    }
}

/// The plan of the removal of `set`, one tree after the other: the serial form of
/// [`group`], [`Grouping::tree`] and [`Grouping::finish`], for tests and small sets.
#[must_use]
pub fn plan(hier: &Hier<'_>, set: &[InstId]) -> RemovePlan {
    plan_routed(hier, set, &routed_nets(hier.design))
}

/// [`plan`] with the routed nets of the design given ([`routed_nets`]), for a caller that
/// plans many small sets on one design.
#[must_use]
pub fn plan_routed(hier: &Hier<'_>, set: &[InstId], routed: &BTreeSet<NetId>) -> RemovePlan {
    plan_routed_of(hier, set, routed, InstOrigin::Repair)
}

/// [`plan_routed`] for the buffers marked `origin`.
#[must_use]
pub fn plan_routed_of(
    hier: &Hier<'_>,
    set: &[InstId],
    routed: &BTreeSet<NetId>,
    origin: InstOrigin,
) -> RemovePlan {
    let g = group_of(hier, set, routed, origin);
    let r = (0..g.trees()).map(|k| g.tree(k)).collect();
    g.finish(r)
}

/// Groups the inserted buffers `set` (live and marked; others are ignored) into trees by the
/// input net of their topmost member. The walk up from a member is bounded by the set: a
/// longer one is a loop. The cost is the members times the depth of their trees. `routed` is
/// [`routed_nets`] of the design.
#[must_use]
pub fn group<'h, 'a>(
    hier: &'h Hier<'a>,
    set: &[InstId],
    routed: &'h BTreeSet<NetId>,
) -> Grouping<'h, 'a> {
    group_of(hier, set, routed, InstOrigin::Repair)
}

/// [`group`] for the buffers marked `origin` (`Repair` for the design-rule steps, `Hold` for
/// the buffers of the hold repair).
#[must_use]
pub fn group_of<'h, 'a>(
    hier: &'h Hier<'a>,
    set: &[InstId],
    routed: &'h BTreeSet<NetId>,
    origin: InstOrigin,
) -> Grouping<'h, 'a> {
    group_with(hier, set, routed, Scope::Marked, origin)
}

/// [`group`] for the buffers `scope` allows: under [`Scope::Marked`] the ones marked `origin`;
/// under [`Scope::All`] every plain buffer that is not marked `Hold` and has no Liberty
/// `dont_touch` (`origin` is not read), and a tree that is on the clock network or named by a
/// constraint stays ([`Keep::Clock`], [`Keep::Constrained`]).
#[must_use]
pub fn group_with<'h, 'a>(
    hier: &'h Hier<'a>,
    set: &[InstId],
    routed: &'h BTreeSet<NetId>,
    scope: Scope<'h>,
    origin: InstOrigin,
) -> Grouping<'h, 'a> {
    let d = hier.design;
    let libs = hier.libs;
    let cand = Cand::read();
    let mut set: Vec<InstId> = set
        .iter()
        .copied()
        .filter(|&i| {
            i.raw() < d.insts.len()
                && d.insts.is_alive(i)
                && match scope {
                    Scope::Marked => marked_by(d, i, origin, cand.netlist),
                    Scope::All(_) => allowed(d, libs, i, scope, cand),
                }
        })
        .collect();
    set.sort_unstable();
    set.dedup();
    let mut pins: Vec<Option<(PinId, PinId)>> =
        set.iter().map(|&i| member_pins(d, libs, i)).collect();
    // Under `All` a buffer is a member only when its own net passes the rules a tree checks as
    // a whole under `Marked`, and the guard keeps neither it nor its net. Any other buffer
    // stays, as a leaf of the tree above and the root of its own.
    let mut excluded: Vec<Kept> = Vec::new();
    if let Scope::All(g) = scope {
        let mut keep = vec![true; set.len()];
        for k in 0..set.len() {
            let Some((_, z)) = pins[k] else { continue };
            if let Some((why, named)) = exclusion(hier, routed, g, set[k], z) {
                keep[k] = false;
                excluded.push(Kept {
                    root: net_of(d, z),
                    insts: vec![set[k]],
                    why,
                    named,
                });
            }
        }
        let mut it = keep.iter();
        set.retain(|_| *it.next().unwrap_or(&true));
        let mut it = keep.iter();
        pins.retain(|_| *it.next().unwrap_or(&true));
    }
    // The member that drives a net, through the output pin it has: the parent of a member is
    // the member whose output pin is on its input net.
    let mut driver_of: BTreeMap<NetId, usize> = BTreeMap::new();
    for (k, p) in pins.iter().enumerate() {
        if let Some(n) = p.and_then(|(_, z)| net_of(d, z)) {
            driver_of.insert(n, k);
        }
    }
    // The root of each member: walk up, bounded by the set (a longer walk is a loop).
    let loop_is_root = armed(RemoveFault::LoopIsRoot);
    let mut root_of: Vec<Option<NetId>> = vec![None; set.len()];
    let mut in_loop = vec![false; set.len()];
    for k in 0..set.len() {
        let mut at = k;
        let mut steps = 0;
        while let Some(n) = pins[at].and_then(|(a, _)| net_of(d, a)) {
            match driver_of.get(&n) {
                Some(&up) if steps <= set.len() => {
                    at = up;
                    steps += 1;
                }
                Some(_) if loop_is_root => {
                    root_of[k] = Some(n);
                    break;
                }
                Some(_) => {
                    in_loop[k] = true;
                    break;
                }
                None => {
                    root_of[k] = Some(n);
                    break;
                }
            }
        }
    }
    let mut roots: BTreeMap<NetId, Vec<usize>> = BTreeMap::new();
    let mut loops: Vec<usize> = Vec::new();
    let mut lone: Vec<usize> = Vec::new();
    for k in 0..set.len() {
        match (root_of[k], in_loop[k]) {
            (_, true) => loops.push(k),
            (Some(r), false) => roots.entry(r).or_default().push(k),
            // A member with no input net is a tree of its own that stays.
            (None, false) => lone.push(k),
        }
    }
    Grouping {
        hier,
        routed,
        excluded,
        set,
        pins,
        roots: roots.into_iter().collect(),
        lone,
        loops,
        faults: Faults::read(),
    }
}

/// Why a plain buffer `i` (output pin `z`) cannot be a member of a tree under [`Scope::All`]: its
/// own net carries a port, has routing, is constant or has another driver, the buffer is fixed,
/// the net is on the clock network, or the constraints name the buffer or the net. The input net
/// is not read: it stays as the root net.
#[allow(
    clippy::many_single_char_names,
    reason = "d the design, g the guard, i the buffer, z its output pin, n its net, c a command"
)]
fn exclusion(
    hier: &Hier<'_>,
    routed: &BTreeSet<NetId>,
    g: &Guard,
    i: InstId,
    z: PinId,
) -> Option<(Keep, Option<Named>)> {
    let d = hier.design;
    if *d.insts.status.get(i.raw()) == PlaceStatus::Fixed && !armed(RemoveFault::FixedGoes) {
        return Some((Keep::Fixed, None));
    }
    let n = net_of(d, z)?;
    if !hier.ports_of(n).is_empty() && !armed(RemoveFault::PortNetGoes) {
        return Some((Keep::Port, None));
    }
    if routed.contains(&n) {
        return Some((Keep::Routed, None));
    }
    if d.nets.constant_of(n).is_some() {
        return Some((Keep::Constant, None));
    }
    if hier
        .pins_of(n)
        .iter()
        .any(|&p| p != z && hier.pin_drives(d, p) != Some(false))
    {
        return Some((Keep::OtherDriver, None));
    }
    if g.clock_nets.contains(&n) && !armed(RemoveFault::ClockGoes) {
        return Some((Keep::Clock, None));
    }
    g.named_insts
        .get(&i)
        .or_else(|| g.named_nets.get(&n))
        .map(|c| (Keep::Constrained, Some(c.clone())))
}

/// The buffers of `set` that a removal of every buffer takes out as members of a tree: those the
/// removal planner ([`group_with`] under [`Scope::All`]) puts in a tree, by the same two rules, the
/// per-buffer rule of [`Scope::All`] and the per-net rule of its exclusion. Ascending. `routed` is
/// [`routed_nets`]. The caller of `rebuffer` walks its trees by this set.
#[must_use]
pub fn tree_members(
    hier: &Hier<'_>,
    routed: &BTreeSet<NetId>,
    guard: &Guard,
    set: &[InstId],
) -> Vec<InstId> {
    let d = hier.design;
    let libs = hier.libs;
    let scope = Scope::All(guard);
    let mut out: Vec<InstId> = set
        .iter()
        .copied()
        .filter(|&i| {
            d.insts.is_alive(i)
                && allowed(d, libs, i, scope, Cand::default())
                && member_pins(d, libs, i)
                    .is_some_and(|(_, z)| exclusion(hier, routed, guard, i, z).is_none())
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The nets with a live route segment or via, ascending; empty for a design without routing.
/// One pass over the segment and via tables.
#[must_use]
pub fn routed_nets(d: &Design) -> BTreeSet<NetId> {
    let mut out = BTreeSet::new();
    for i in 0..d.segs.len() {
        if d.segs.is_alive(SegId::new(i)) {
            out.insert(*d.segs.net.get(i));
        }
    }
    for i in 0..d.vias.len() {
        if d.vias.is_alive(ViaId::new(i)) {
            out.insert(*d.vias.net.get(i));
        }
    }
    out
}

/// The removal of the tree of `root` with members `ks` (indices into `set`), or why it stays.
fn plan_tree(g: &Grouping<'_, '_>, root: NetId, ks: &[usize]) -> Result<Tree, Kept> {
    #![allow(
        clippy::many_single_char_names,
        reason = "d the design, t the tree, k a member, p a pin, n a net"
    )]
    let (hier, set, pins, routed, faults) = (g.hier, &g.set[..], &g.pins[..], g.routed, g.faults);
    let ix_of = |i: InstId| set.binary_search(&i).ok();
    let ix: &dyn Fn(InstId) -> Option<usize> = &ix_of;
    let d = hier.design;
    let kept = |why| Kept {
        root: Some(root),
        insts: ks.iter().map(|&k| set[k]).collect(),
        why,
        named: None,
    };
    let mut t = Tree {
        root,
        insts: Vec::new(),
        nets: Vec::new(),
        moves: Vec::new(),
    };
    let mine: BTreeSet<usize> = ks.iter().copied().collect();
    let member_pin = |p: PinId| -> bool {
        let inst = *d.pins.inst.get(p.raw());
        ix(inst)
            .is_some_and(|k| mine.contains(&k) && pins[k].is_some_and(|(a, z)| a == p || z == p))
    };
    for &k in ks {
        let i = set[k];
        let Some((_, z)) = pins[k] else {
            return Err(kept(Keep::NotBuffer));
        };
        if *d.insts.status.get(i.raw()) == PlaceStatus::Fixed && !faults.fixed_goes {
            return Err(kept(Keep::Fixed));
        }
        t.insts.push(i);
        let Some(n) = net_of(d, z) else { continue };
        if !hier.ports_of(n).is_empty() && !faults.port_net_goes {
            return Err(kept(Keep::Port));
        }
        if routed.contains(&n) {
            return Err(kept(Keep::Routed));
        }
        if d.nets.constant_of(n).is_some() {
            return Err(kept(Keep::Constant));
        }
        t.nets.push(n);
        for &p in hier.pins_of(n) {
            if member_pin(p) {
                continue;
            }
            if hier.pin_drives(d, p) != Some(false) {
                return Err(kept(Keep::OtherDriver));
            }
            t.moves.push(p);
        }
    }
    t.insts.sort_unstable();
    t.nets.sort_unstable();
    t.nets.dedup();
    t.moves.sort_unstable();
    t.moves.dedup();
    Ok(t)
}

/// Makes the removal in `txn`: the moves of every tree in plan order, then the members, then
/// the nets in one call. The caller drops the transaction on `Err`.
///
/// # Errors
/// A database error.
pub fn apply(txn: &mut Txn<'_>, plan: &RemovePlan) -> Result<(), Diagnostic> {
    apply_cells(txn, plan)?;
    let nets = plan.nets();
    if !nets.is_empty() {
        txn.delete_nets(&nets)?;
    }
    Ok(())
}

/// [`apply`] without the deletion of the nets: they stay with no pin, for a caller that
/// deletes the nets of many removals in one call later ([`RemovePlan::nets`]). A net deleted
/// in the middle of the order of the flat nets makes the timer number the flat nets after it
/// again, so a caller that times each removal keeps the nets until it is done.
///
/// # Errors
/// A database error.
pub fn apply_cells(txn: &mut Txn<'_>, plan: &RemovePlan) -> Result<(), Diagnostic> {
    for t in &plan.trees {
        for &p in &t.moves {
            txn.connect(p, Some(t.root))?;
        }
    }
    for t in &plan.trees {
        for &i in &t.insts {
            txn.delete_inst(i)?;
        }
    }
    Ok(())
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "callers hand over a built message"
)]
fn fail_code(code: Code, check: &str, why: String) -> Diagnostic {
    Diagnostic::new(
        code,
        format!("self-check ({check}) of the buffer removal failed: {why}"),
    )
    .with_payload(serde_json::json!({ "check": check }))
}

/// The input and output pin of a buffer by its Liberty function, from the design `d`, without
/// the rule of the plan: a pin whose name is the input or output of the function.
#[allow(
    clippy::many_single_char_names,
    reason = "a and z are the input and output net, d the design, m the master, i, p, n"
)]
fn buffer_io(d: &Design, m: &Master, i: InstId) -> Option<(Option<NetId>, Option<NetId>, bool)> {
    let (input, output) = buffer_pins(m)?;
    let (mut a, mut z, mut other) = (None, None, false);
    for p in d.pins_of(i) {
        let name = d.name(*d.pins.port.get(p.raw()));
        let n = net_of(d, p);
        if name == input {
            a = n;
        } else if name == output {
            z = n;
        } else if n.is_some() {
            other = true;
        }
    }
    Some((a, z, other))
}

/// What a passed check saw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Removed {
    /// The buffers deleted.
    pub buffers: usize,
    /// The pins moved.
    pub moved: usize,
    /// The nets deleted.
    pub nets: usize,
}

/// The independent check of a removal in `txn`, against the design the transaction started
/// from (the design of `hier`). It reads the operation log and both designs, never a plan:
///
/// - (a) The log holds only `Connect`, `DeleteInst`, `DeleteNets` and `DropParasitics` of a net the removal touches; a bulk transaction fails.
/// - (b) Under [`Scope::Marked`]: every deleted instance was marked `Repair` in `before`, is a
///   buffer by its Liberty function and had no connected pin besides its input and output.
///   Under [`Scope::All`]: every deleted instance is a buffer by its Liberty function, had no
///   connected pin besides its input and output, was not marked `Hold`, has no Liberty
///   `dont_touch`, is not named by a constraint, and the net it drives is not on the clock network
///   or named by a constraint ([`Guard`]).
/// - (c) Every moved pin was on a net that a deleted buffer drove, does not drive (by the
///   direction of its library pin, or of the port of a module instance) and is now on the net
///   reached from its old net by walking up through the deleted buffers (the input net of the
///   driver), a net that no deleted buffer drove.
/// - (d) No deleted net was constant. The database refuses to delete a net with a live pin, port
///   or routing (`DB0039`, `DB0040`), so a deleted net has none of them.
///
/// The cost is the log and the walks (bounded by the deleted buffers).
///
/// # Errors
/// `OPT0040` (scope marked) or `OPT0094` (scope all) naming the check and the object.
pub fn verify(hier: &Hier<'_>, txn: &Txn<'_>, scope: Scope<'_>) -> Result<Removed, Diagnostic> {
    check(hier, txn, true, scope, InstOrigin::Repair)
}

/// [`verify`] of a removal of buffers marked `origin` (the nets are deleted).
///
/// # Errors
/// `OPT0040` (scope marked) or `OPT0094` (scope all) naming the check and the object.
pub fn verify_of(
    hier: &Hier<'_>,
    txn: &Txn<'_>,
    scope: Scope<'_>,
    origin: InstOrigin,
) -> Result<Removed, Diagnostic> {
    check(hier, txn, true, scope, origin)
}

/// [`verify`] of a removal made by [`apply_cells`]: (d) is that no net was deleted and that
/// every net a deleted buffer drove is left with no pin and no port: each of its pins in
/// `before` is a pin of a deleted buffer or a moved pin, and no port was on it. The cost adds
/// the pins of those nets.
///
/// # Errors
/// `OPT0040` (scope marked) or `OPT0094` (scope all) naming the check and the object.
pub fn verify_cells(
    hier: &Hier<'_>,
    txn: &Txn<'_>,
    scope: Scope<'_>,
) -> Result<Removed, Diagnostic> {
    check(hier, txn, false, scope, InstOrigin::Repair)
}

/// [`verify`] with the nets deleted (`deleted_nets`) or left with no pin.
#[allow(clippy::too_many_lines, reason = "the checks in order")]
fn check(
    hier: &Hier<'_>,
    txn: &Txn<'_>,
    deleted_nets: bool,
    scope: Scope<'_>,
    origin: InstOrigin,
) -> Result<Removed, Diagnostic> {
    let (before, libs) = (hier.design, hier.libs);
    // `OPT0040` is the check of the repair scope, `OPT0094` the check of every buffer.
    let code = match scope {
        Scope::Marked => REMOVAL_CHECK,
        Scope::All(_) => REMOVAL_CHECK_ALL,
    };
    let fail = |check: &str, why: String| fail_code(code, check, why);
    let Some(ops) = txn.ops() else {
        return Err(fail("a", "the edit is a bulk transaction".to_owned()));
    };
    let after = txn.design();
    let mut deleted: BTreeSet<InstId> = BTreeSet::new();
    let mut nets: BTreeSet<NetId> = BTreeSet::new();
    let mut moved: BTreeMap<PinId, Option<NetId>> = BTreeMap::new();
    let mut dissolved = false;
    let mut retagged: Vec<&str> = Vec::new();
    let mut touched: BTreeSet<NetId> = BTreeSet::new();
    let mut dropped: Vec<NetId> = Vec::new();
    for op in ops {
        match op {
            Op::Connect { pin, prev, net, .. } => {
                moved.entry(*pin).or_insert(*prev);
                touched.extend(net.iter().chain(prev.iter()));
            }
            Op::DeleteInst { inst, .. } => {
                deleted.insert(*inst);
            }
            // The database drops the stored network of a net that changes; checked below
            // against the nets the removal touches.
            Op::DropParasitics { net } => dropped.push(*net),
            Op::DeleteNets { nets: n } => nets.extend(n.iter().copied()),
            // A region that names a removed net ends with it (note `DB0016`): its mark, not
            // the netlist, changes.
            Op::DissolveDpRegion { .. } => dissolved = true,
            // The retag of an extension that tags rows with that region: part of the
            // dissolve (`Txn::dissolve_dp_region`), checked below. Netlist unchanged.
            Op::SetExtension { name, .. } => retagged.push(*name),
            other => {
                let text = format!("{other:?}");
                let name = text.split([' ', '(', '{']).next().unwrap_or("").to_owned();
                return Err(fail(
                    "a",
                    format!(
                        "operation `{name}` is not allowed in a buffer removal (allowed: \
                         Connect, DeleteInst, DeleteNets, DropParasitics of a net the removal \
                         touches, DissolveDpRegion, and SetExtension with a dissolve)"
                    ),
                ));
            }
        }
    }
    touched.extend(nets.iter().copied());
    for &i in &deleted {
        touched.extend(
            before
                .pins_of(i)
                .into_iter()
                .filter_map(|p| *before.pins.net.get(p.raw())),
        );
    }
    if let Some(net) = dropped.iter().find(|n| !touched.contains(n)) {
        return Err(fail(
            "a",
            format!(
                "operation `DropParasitics` on net {net}, which the removal does not touch, is \
                 not allowed in a buffer removal"
            ),
        ));
    }
    // A region that ends with a removed net retags the extensions that tag rows with it, one
    // `SetExtension` each; with no dissolve in the log an extension was set by other means.
    if !dissolved && let Some(name) = retagged.first() {
        return Err(fail(
            "a",
            format!(
                "operation `SetExtension` of `{name}` is not allowed without a dissolved region"
            ),
        ));
    }
    // (b) and the input net of the deleted buffer that drove each net.
    let mut up: BTreeMap<NetId, Option<NetId>> = BTreeMap::new();
    for &i in &deleted {
        let name = before.inst_name(i);
        match scope {
            Scope::Marked if before.insts.origin_of(i) != origin => {
                return Err(fail(
                    "b",
                    format!("the deleted instance `{name}` was not inserted by a repair step"),
                ));
            }
            Scope::All(_) if before.insts.origin_of(i) == InstOrigin::Hold => {
                return Err(fail(
                    "b",
                    format!("the deleted instance `{name}` is a buffer of the hold repair"),
                ));
            }
            Scope::All(_) if dont_touch(before, libs, i) => {
                return Err(fail(
                    "b",
                    format!("the deleted instance `{name}` has the Liberty dont_touch"),
                ));
            }
            _ => {}
        }
        let MasterRef::LibCell(c) = *before.insts.master.get(i.raw()) else {
            return Err(fail(
                "b",
                format!("the deleted instance `{name}` is a module"),
            ));
        };
        let Some((a, z, other)) = buffer_io(before, libs.master(c), i) else {
            return Err(fail(
                "b",
                format!("the deleted instance `{name}` is no buffer by function"),
            ));
        };
        if other {
            return Err(fail(
                "b",
                format!("the deleted buffer `{name}` had another connected pin"),
            ));
        }
        if let Scope::All(g) = scope {
            if let Some(n) = g.named_insts.get(&i) {
                return Err(fail(
                    "b",
                    format!(
                        "the deleted buffer `{name}` is named by `{}` ({})",
                        n.command, n.at
                    ),
                ));
            }
            if let Some(net) = z {
                if g.clock_nets.contains(&net) {
                    return Err(fail(
                        "b",
                        format!("the deleted buffer `{name}` is on the clock network"),
                    ));
                }
                if let Some(n) = g.named_nets.get(&net) {
                    return Err(fail(
                        "b",
                        format!(
                            "the net of the deleted buffer `{name}` is named by `{}` ({})",
                            n.command, n.at
                        ),
                    ));
                }
            }
        }
        if let Some(z) = z {
            up.insert(z, a);
        }
    }
    // (c) The walk from a net through the deleted buffers.
    let walk = |mut n: NetId| -> Option<NetId> {
        for _ in 0..=deleted.len() {
            match up.get(&n) {
                Some(Some(a)) => n = *a,
                Some(None) => return None,
                None => return Some(n),
            }
        }
        None
    };
    for (&pin, &prev) in &moved {
        let inst = *before.pins.inst.get(pin.raw());
        let label = || {
            craft_core::hier_name::object(
                &before.inst_name(inst),
                before.name(*before.pins.port.get(pin.raw())),
            )
        };
        if deleted.contains(&inst) {
            continue;
        }
        let Some(prev) = prev.filter(|p| up.contains_key(p)) else {
            return Err(fail(
                "c",
                format!(
                    "the pin `{}` moved but was on no net a deleted buffer drove",
                    label()
                ),
            ));
        };
        let drives = match *before.insts.master.get(inst.raw()) {
            MasterRef::LibCell(c) => {
                let m = libs.master(c);
                let name = before.name(*before.pins.port.get(pin.raw()));
                m.pins
                    .iter()
                    .find(|p| p.name == name)
                    .is_none_or(|p| p.direction != PinDirection::Input)
            }
            // A pin of a module instance is a plain input when its port is an input port.
            MasterRef::Module(_) => hier.pin_drives(before, pin) != Some(false),
        };
        if drives {
            return Err(fail(
                "c",
                format!("the moved pin `{}` is not a plain input", label()),
            ));
        }
        let want = walk(prev);
        let now = *after.pins.net.get(pin.raw());
        if want.is_none() || now != want {
            return Err(fail(
                "c",
                format!(
                    "the pin `{}` went to another net than the one its net reached through \
                     the deleted buffers",
                    label()
                ),
            ));
        }
    }
    // (d)
    if !deleted_nets {
        if let Some(n) = nets.first() {
            return Err(fail("d", format!("the net {n} was deleted")));
        }
        for &z in up.keys() {
            let left = hier.pins_of(z).iter().find(|&&p| {
                !moved.contains_key(&p) && !deleted.contains(before.pins.inst.get(p.raw()))
            });
            if let Some(p) = left {
                return Err(fail(
                    "d",
                    format!("the net {z} of a deleted buffer keeps the pin {p}"),
                ));
            }
            if !hier.ports_of(z).is_empty() {
                return Err(fail(
                    "d",
                    format!("the net {z} of a deleted buffer keeps a port"),
                ));
            }
        }
    }
    for z in up.keys().filter(|_| deleted_nets) {
        if !nets.contains(z) {
            return Err(fail(
                "d",
                format!("the net {z} of a deleted buffer was not deleted"),
            ));
        }
    }
    for &n in &nets {
        if before.nets.constant_of(n).is_some() {
            return Err(fail("d", format!("the deleted net {n} was constant")));
        }
    }
    let moved = moved
        .keys()
        .filter(|p| !deleted.contains(before.pins.inst.get(p.raw())))
        .count();
    Ok(Removed {
        buffers: deleted.len(),
        moved,
        nets: nets.len(),
    })
}
