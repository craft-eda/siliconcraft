//! Why the timer does the expensive things: the cause of each full run of the values, the site
//! of each topology rebuild and, for a rebuild that a resolution hit caused, what the old and the
//! new resolution differ in. Counters only: nothing here changes a decision.

use std::fmt::{Debug, Write};

use super::IncrStats;
use super::dirty::Rebuild;
use crate::cons::Exception;
use crate::cons::paths::PointSet;
use crate::source::SrcPin;
use crate::timer::Timer;
use crate::types::VertexId;

/// What made a full run of the values (`Timer::update_values_of`) necessary. The values of a
/// timer are stale from its build, after a rebuild and after an edit of a net of a propagated
/// clock; a tag check, `check_full` and the caller `update_full` run in full on values that
/// were not stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullCause {
    /// The first read of a timer that was built, not rebuilt.
    FirstBuild,
    /// An edit of a net in the network of a propagated clock made the values stale.
    NetEdit,
    /// A vertex got other tag slots than it holds.
    TagSlot,
    /// The tag IDs left the order a full update gives them.
    TagOrder,
    /// `check_full`: the fresh timer it compares with is run in full.
    CheckFull,
    /// The caller asked for a full update (`Timer::update_full`) of values that were current.
    UpdateFull,
    /// Stale after a rebuild for [`Rebuild::NoLog`].
    AfterNoLog,
    /// Stale after a rebuild for [`Rebuild::Library`].
    AfterLibrary,
    /// Stale after a rebuild for [`Rebuild::Constraints`].
    AfterConstraints,
    /// Stale after a rebuild for [`Rebuild::Topology`].
    AfterTopology,
    /// Stale after a rebuild for [`Rebuild::Constants`].
    AfterConstants,
    /// Stale after a rebuild for [`Rebuild::ClockNetwork`].
    AfterClockNetwork,
    /// Stale after a rebuild for [`Rebuild::Resolution`].
    AfterResolution,
}

impl FullCause {
    /// Every cause, in the order of the counters.
    pub const ALL: [FullCause; 13] = [
        FullCause::FirstBuild,
        FullCause::NetEdit,
        FullCause::TagSlot,
        FullCause::TagOrder,
        FullCause::CheckFull,
        FullCause::UpdateFull,
        FullCause::AfterNoLog,
        FullCause::AfterLibrary,
        FullCause::AfterConstraints,
        FullCause::AfterTopology,
        FullCause::AfterConstants,
        FullCause::AfterClockNetwork,
        FullCause::AfterResolution,
    ];

    /// The number of causes.
    pub const COUNT: usize = Self::ALL.len();

    /// The name of the counter.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FullCause::FirstBuild => "full_first_build",
            FullCause::NetEdit => "full_net_edit",
            FullCause::TagSlot => "full_tag_slot",
            FullCause::TagOrder => "full_tag_order",
            FullCause::CheckFull => "full_check_full",
            FullCause::UpdateFull => "full_update_full",
            FullCause::AfterNoLog => "full_after_no_log",
            FullCause::AfterLibrary => "full_after_library",
            FullCause::AfterConstraints => "full_after_constraints",
            FullCause::AfterTopology => "full_after_topology",
            FullCause::AfterConstants => "full_after_constants",
            FullCause::AfterClockNetwork => "full_after_clock_network",
            FullCause::AfterResolution => "full_after_resolution",
        }
    }

    /// The cause of the stale values of a timer built again for `why`.
    #[must_use]
    pub fn after(why: Rebuild) -> FullCause {
        match why {
            Rebuild::NoLog => FullCause::AfterNoLog,
            Rebuild::Library => FullCause::AfterLibrary,
            Rebuild::Constraints => FullCause::AfterConstraints,
            Rebuild::Topology(_) => FullCause::AfterTopology,
            Rebuild::Constants => FullCause::AfterConstants,
            Rebuild::ClockNetwork => FullCause::AfterClockNetwork,
            Rebuild::Resolution => FullCause::AfterResolution,
        }
    }

    /// Whether the cause is a rebuild.
    #[must_use]
    pub fn is_rebuild(self) -> bool {
        (self as usize) >= (FullCause::AfterNoLog as usize)
    }
}

/// The place in the code that asked for a topology rebuild (`Rebuild::Topology`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopoSite {
    /// `classify`: the netlist changed in bulk, the generation, the top module or the module
    /// count differs.
    NetlistBulk,
    /// `classify`: a port of the top module or of a module the source reaches changed in a way
    /// the patch does not take.
    TopPort,
    /// `classify`: an instance was added or removed that is not a plain cell of a reached module.
    InstNotPlain,
    /// `classify`: an instance changed its parent or its name.
    InstParentName,
    /// `classify`: an instance changed to a master of another shape.
    MasterShape,
    /// `classify`: the pins of a module instance changed in a module the source does not reach.
    ModuleBoundaryUnreached,
    /// `classify`: the pin rows or the ports of the pins of a plain instance changed.
    InstPinRows,
    /// `classify`: a net was removed that is not alive, not reached or constant.
    NetRemovedUnpatchable,
    /// `classify`: a net was added that is not alive, not reached or constant.
    NetAddedUnpatchable,
    /// `classify`: a net changed its parent, name or constant.
    NetAttrs,
    /// `classify`: a net of a module the source does not reach was deleted or restored.
    NetAliveUnreached,
    /// `classify`: a constant net was deleted or restored.
    NetAliveConstant,
    /// The patch: the graph has loops.
    GraphLoops,
    /// The patch: nets were added and removed in one edit.
    NetsAddedAndRemoved,
    /// The patch: the netlist source could not patch the edit.
    SourcePatch,
    /// The patch: a dissolved net is a net of a pad (`bidir::expand` split it).
    PadNetDissolved,
    /// The patch: a net the removed cells' pins were on is a net of a pad.
    PadNetNetsOld,
    /// The patch: a net whose pins changed is a net of a pad.
    PadNetChangedOld,
    /// The patch: an undo removed pin rows that have live vertices.
    UndoPinRowsLive,
    /// The patch: a net got two drivers.
    TwoDrivers,
    /// The patch: a net is or becomes the net of a pad.
    PadNetFormed,
    /// The patch: the levels of the patched graph found a loop.
    RelevelLoop,
    /// `walk_pins`: an output port started or stopped being an endpoint.
    PortEndpointFlip,
    /// `kept`: an endpoint vertex is gone, or a fresh vertex has check arcs.
    EndpointGoneOrCheckArcs,
    /// `kept`: the tied flag of an endpoint flips.
    TiedFlip,
    /// `pad_edit`: the cell of a pad changed.
    PadResize,
}

impl TopoSite {
    /// Every site, in the order of the counters.
    pub const ALL: [TopoSite; 26] = [
        TopoSite::NetlistBulk,
        TopoSite::TopPort,
        TopoSite::InstNotPlain,
        TopoSite::InstParentName,
        TopoSite::MasterShape,
        TopoSite::ModuleBoundaryUnreached,
        TopoSite::InstPinRows,
        TopoSite::NetRemovedUnpatchable,
        TopoSite::NetAddedUnpatchable,
        TopoSite::NetAttrs,
        TopoSite::NetAliveUnreached,
        TopoSite::NetAliveConstant,
        TopoSite::GraphLoops,
        TopoSite::NetsAddedAndRemoved,
        TopoSite::SourcePatch,
        TopoSite::PadNetDissolved,
        TopoSite::PadNetNetsOld,
        TopoSite::PadNetChangedOld,
        TopoSite::UndoPinRowsLive,
        TopoSite::TwoDrivers,
        TopoSite::PadNetFormed,
        TopoSite::RelevelLoop,
        TopoSite::PortEndpointFlip,
        TopoSite::EndpointGoneOrCheckArcs,
        TopoSite::TiedFlip,
        TopoSite::PadResize,
    ];

    /// The number of sites.
    pub const COUNT: usize = Self::ALL.len();

    /// The name of the counter.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            TopoSite::NetlistBulk => "topology_netlist_bulk",
            TopoSite::TopPort => "topology_top_port",
            TopoSite::InstNotPlain => "topology_inst_not_plain",
            TopoSite::InstParentName => "topology_inst_parent_name",
            TopoSite::MasterShape => "topology_master_shape",
            TopoSite::ModuleBoundaryUnreached => "topology_module_boundary_unreached",
            TopoSite::InstPinRows => "topology_inst_pin_rows",
            TopoSite::NetRemovedUnpatchable => "topology_net_removed_unpatchable",
            TopoSite::NetAddedUnpatchable => "topology_net_added_unpatchable",
            TopoSite::NetAttrs => "topology_net_attrs",
            TopoSite::NetAliveUnreached => "topology_net_alive_unreached",
            TopoSite::NetAliveConstant => "topology_net_alive_constant",
            TopoSite::GraphLoops => "topology_graph_loops",
            TopoSite::NetsAddedAndRemoved => "topology_nets_added_and_removed",
            TopoSite::SourcePatch => "topology_source_patch",
            TopoSite::PadNetDissolved => "topology_pad_net_dissolved",
            TopoSite::PadNetNetsOld => "topology_pad_net_nets_old",
            TopoSite::PadNetChangedOld => "topology_pad_net_changed_old",
            TopoSite::UndoPinRowsLive => "topology_undo_pin_rows_live",
            TopoSite::TwoDrivers => "topology_two_drivers",
            TopoSite::PadNetFormed => "topology_pad_net_formed",
            TopoSite::RelevelLoop => "topology_relevel_loop",
            TopoSite::PortEndpointFlip => "topology_port_endpoint_flip",
            TopoSite::EndpointGoneOrCheckArcs => "topology_endpoint_gone_or_check_arcs",
            TopoSite::TiedFlip => "topology_tied_flip",
            TopoSite::PadResize => "topology_pad_resize",
        }
    }
}

/// What the old and the new resolution of one resolution hit differ in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "one flag per compared table")]
pub(crate) struct HitDiff {
    pub shape_equal: bool,
    pub clocks_equal: bool,
    pub ports_equal: bool,
    pub case_equal: bool,
    /// Vertices in the difference of a point set that the edit made or removed: in one graph
    /// only, or made by the topology edit of this sync (`Timer::edit_fresh`).
    pub fresh: u64,
    /// Vertices in the difference of a point set that are in both graphs.
    pub existing: u64,
    /// Some existing vertex in the difference holds tag slots in some scenario.
    pub existing_slotted: bool,
}

impl HitDiff {
    /// Adds the hit to the counters.
    pub(crate) fn add_to(&self, s: &mut IncrStats) {
        s.resolution_hits += 1;
        s.hit_shape_equal += u64::from(self.shape_equal);
        s.hit_clocks_equal += u64::from(self.clocks_equal);
        s.hit_ports_equal += u64::from(self.ports_equal);
        s.hit_case_equal += u64::from(self.case_equal);
        s.hit_diff_fresh += self.fresh;
        s.hit_diff_existing += self.existing;
        s.hit_existing_slotted += u64::from(self.existing_slotted);
    }
}

/// The Debug text of `x` with every `VertexId(n)` replaced by the pin of the source that vertex
/// `n` is (`pin`), so that two tables of two numberings of one design compare by pin identity.
fn canon<T: Debug>(x: &T, pin: &dyn Fn(u32) -> u32) -> String {
    const KEY: &str = "VertexId(";
    let text = format!("{x:?}");
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find(KEY) {
        out.push_str(&rest[..at]);
        let tail = &rest[at + KEY.len()..];
        let end = tail.find(')').unwrap_or(tail.len());
        if let Ok(v) = tail[..end].parse::<u32>() {
            let _ = write!(out, "Pin({})", pin(v));
            rest = tail.get(end + 1..).unwrap_or("");
        } else {
            out.push_str(KEY);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// The elements of a table as canonical text, sorted: equal as sets of records, whatever the
/// vertex numbering orders them by.
fn canon_set<T: Debug>(v: &[T], pin: &dyn Fn(u32) -> u32) -> Vec<String> {
    let mut out: Vec<String> = v.iter().map(|x| canon(x, pin)).collect();
    out.sort_unstable();
    out
}

/// Whether two exceptions have the shape the incremental update keeps: the kind with its
/// payload, the check, the edge, the order, the place, the number of `-through` lists with their
/// edges, whether it is tracked, and per list (`-from`, each `-through`, `-to`) whether its
/// pins, cells and clocks are each empty, with the clocks of `-to` equal.
pub(crate) fn same_shape(a: &Exception, b: &Exception) -> bool {
    let empties = |p: &PointSet| (p.pins.is_empty(), p.cells.is_empty(), p.clocks.is_empty());
    a.kind == b.kind
        && a.check == b.check
        && a.rf == b.rf
        && a.order == b.order
        && a.at == b.at
        && a.through.len() == b.through.len()
        && a.through_rf == b.through_rf
        && a.is_tracked() == b.is_tracked()
        && empties(&a.from) == empties(&b.from)
        && empties(&a.to) == empties(&b.to)
        && a.to.clocks == b.to.clocks
        && a.through
            .iter()
            .zip(&b.through)
            .all(|(x, y)| empties(x) == empties(y))
}

/// The keys of a list: its pins and the pins its cells stand for, each mapped by `key`, sorted
/// and without repeats.
fn keys_of(p: &PointSet, key: &dyn Fn(u32) -> u32) -> Vec<u32> {
    let mut v: Vec<u32> = p
        .pins
        .iter()
        .chain(&p.cell_pins)
        .map(|&VertexId(v)| key(v))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// One list of an exception.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum List {
    From,
    /// The `-through` list of this index.
    Through(u32),
    To,
}

/// How one list of one exception differs between two resolutions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListDiff {
    /// The index of the exception in both lists of exceptions.
    pub exc: usize,
    pub list: List,
    /// The keys in the list of exactly one of the two, ascending.
    pub keys: Vec<u32>,
    /// The clock lists of the two differ.
    pub clocks_differ: bool,
}

/// The lists of the exceptions of `a` and `b` that differ, in exception order (and `-from`,
/// `-through`, `-to` within one). A key is what `ka` and `kb` make of a vertex of the resolution
/// they belong to (the source pin to compare two numberings, the vertex itself, `same_keys`,
/// to compare two resolutions of one graph; the equal-list fast path holds only then). The
/// pairs of exceptions with a different number of `-through` lists, and the exceptions past the
/// shorter list, are skipped: the caller compares the shapes.
///
/// Parallel per exception, results in exception order. The part of one exception is serial:
/// the sort and the merge of each of its lists, linear in the list. Only an exception with a
/// list of the order of the design is a long tail, and the fast path leaves out the lists that
/// did not change.
pub(crate) fn list_diffs(
    before: &[Exception],
    after: &[Exception],
    ka: &(dyn Fn(u32) -> u32 + Sync),
    kb: &(dyn Fn(u32) -> u32 + Sync),
    same_keys: bool,
) -> Vec<ListDiff> {
    let count = before.len().min(after.len());
    let per: Vec<Vec<ListDiff>> = sc_kernel::map_range(count, |i| {
        let (old, new) = (&before[i], &after[i]);
        let mut out = Vec::new();
        if old.through.len() != new.through.len() {
            return out;
        }
        let lists = std::iter::once((List::From, &old.from, &new.from))
            .chain(
                old.through
                    .iter()
                    .zip(&new.through)
                    .enumerate()
                    .map(|(k, (p, q))| (List::Through(u32::try_from(k).unwrap_or(u32::MAX)), p, q)),
            )
            .chain(std::iter::once((List::To, &old.to, &new.to)));
        for (list, p, q) in lists {
            let clocks_differ = p.clocks != q.clocks;
            let keys = if same_keys && p.pins == q.pins && p.cell_pins == q.cell_pins {
                Vec::new()
            } else {
                symmetric_difference(&keys_of(p, ka), &keys_of(q, kb))
            };
            if clocks_differ || !keys.is_empty() {
                out.push(ListDiff {
                    exc: i,
                    list,
                    keys,
                    clocks_differ,
                });
            }
        }
        out
    });
    per.into_iter().flatten().collect()
}

/// Adds the keys of `diffs` to the counts of `d`: a key for which `is_fresh` holds (the edit
/// made or removed the vertex, or it is in one graph only) as fresh, any other as existing,
/// and `existing_slotted` when `slotted` holds for some existing key.
pub(crate) fn count_hit(
    diffs: &[ListDiff],
    is_fresh: impl Fn(u32) -> bool,
    slotted: impl Fn(u32) -> bool,
    d: &mut HitDiff,
) {
    for key in diffs.iter().flat_map(|l| &l.keys) {
        if is_fresh(*key) {
            d.fresh += 1;
        } else {
            d.existing += 1;
            d.existing_slotted |= slotted(*key);
        }
    }
}

impl Timer {
    /// What the resolution of this timer (before a rebuild for [`Rebuild::Resolution`]) differs
    /// in from the resolution of `new`, the timer built in its place. The vertices of the two
    /// are matched by the pin of the source they stand for (`graph.vertex_src`): the patcher and
    /// a fresh build number the vertices differently, and a pin is the same pin in both. A pad
    /// pin that the graph split into two vertices has one source pin, so its vertices count as
    /// one.
    ///
    /// The cost is one pass over the exception lists of both resolutions (a sort of each list by
    /// source pin and a merge) and one pass over the clock and port tables, which are small:
    /// the cost of a rebuild that follows is larger by orders of magnitude. It runs only for a
    /// rebuild that a resolution hit caused. The difference of the lists is counted for the
    /// exceptions that sit in the same place of both lists with as many `-through` lists.
    pub(crate) fn resolution_diff(&self, new: &Timer) -> HitDiff {
        let src_of = |t: &Timer| {
            let vs: Vec<u32> = t.graph.vertex_src.iter().map(|p| p.0).collect();
            move |v: u32| vs.get(v as usize).copied().unwrap_or(u32::MAX)
        };
        let (pin_old, pin_new) = (src_of(self), src_of(new));
        let (a, b) = (&self.res, &new.res);
        let mut d = HitDiff {
            shape_equal: a.exceptions.len() == b.exceptions.len()
                && a.exceptions
                    .iter()
                    .zip(&b.exceptions)
                    .all(|(x, y)| same_shape(x, y)),
            case_equal: self.case_pins == new.case_pins,
            ..HitDiff::default()
        };
        let clocks = |t: &Timer, p: &dyn Fn(u32) -> u32| {
            let r = &t.res;
            (
                canon_set(&r.clocks, p),
                canon_set(&r.clock_sources, p),
                canon(&r.uncertainty, p),
                canon_set(&r.latency, p),
                canon_set(&r.io_latency, p),
                canon_set(&r.propagated, p),
                canon_set(&r.groups, p),
                canon_set(&r.ideal, p),
                canon_set(&r.sense, p),
            )
        };
        d.clocks_equal = clocks(self, &pin_old) == clocks(new, &pin_new);
        let ports = |t: &Timer, p: &dyn Fn(u32) -> u32| {
            let r = &t.res;
            (
                canon_set(&r.io_delays, p),
                canon_set(&r.port_slew, p),
                canon_set(&r.port_drive, p),
                canon_set(&r.out_load, p),
            )
        };
        d.ports_equal = ports(self, &pin_old) == ports(new, &pin_new);
        let in_graph = |t: &Timer, id: u32| t.graph.vertex(SrcPin(id));
        let diffs = list_diffs(&a.exceptions, &b.exceptions, &pin_old, &pin_new, false);
        count_hit(
            &diffs,
            |id| {
                self.edit_fresh.binary_search(&id).is_ok()
                    || in_graph(self, id).is_none()
                    || in_graph(new, id).is_none()
            },
            |id| in_graph(self, id).is_some_and(|v| self.holds_slots(v)),
            &mut d,
        );
        d
    }

    /// Whether vertex `v` holds tag slots in some scenario.
    fn holds_slots(&self, v: u32) -> bool {
        self.sv
            .iter()
            .any(|st| (v as usize) < st.vals.tag_lo.len() && !st.vals.slots(v as usize).is_empty())
    }
}

/// The elements in exactly one of two sorted lists without repeats, in ascending order: a
/// merge, linear in the lists.
fn symmetric_difference(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => {
                out.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// The helpers of the tests of the counters.
#[cfg(test)]
pub(crate) mod tests_support {
    use std::fmt::Debug;

    pub(crate) fn canon_for_test<T: Debug>(x: &T, pin: &dyn Fn(u32) -> u32) -> String {
        super::canon(x, pin)
    }

    pub(crate) fn canon_set_for_test<T: Debug>(v: &[T], pin: &dyn Fn(u32) -> u32) -> Vec<String> {
        super::canon_set(v, pin)
    }
}
