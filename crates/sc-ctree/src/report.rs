//! `cts.report`: the figures of the record, per tree. Computed per tree in parallel, in tree
//! order. Latency and skew come from the timer and are added by `cts.report` in `sc-app`.

use craft_api::diag::Diagnostic;
use craft_core::id::PinId;
use craft_db::Design;

use crate::netlist::obj_name;
use crate::record::{ClockTreeRecord, Obj, Role, Tree};
use crate::remove::no_tree;

/// The figures of one tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeReport {
    /// The root by name.
    pub root: String,
    /// The clocks of the tree.
    pub clocks: Vec<String>,
    /// The gate of the tree above, by its input pin, if any.
    pub parent_gate: Option<String>,
    /// The builder or `adopted`.
    pub builder: String,
    /// The most repeaters and gates on a path from the root to a leaf, the leaf's gate
    /// included.
    pub levels: u32,
    /// Leaves of role sink.
    pub sinks: u64,
    /// Leaves of role gate.
    pub gates: u64,
    /// Buffers.
    pub buffers: u64,
    /// Inverters.
    pub inverters: u64,
    /// Repeaters that `cts.remove` takes out.
    pub owned: u64,
    /// Nets the tree drives.
    pub nets: u64,
    /// The planned wire of the tree in DBU: rectilinear distances plus detours.
    pub wire_dbu: i64,
    /// The longest planned wire from the root to a leaf, in DBU.
    pub max_path_dbu: i64,
    /// The shortest planned wire from the root to a leaf, in DBU.
    pub min_path_dbu: i64,
}

/// The nodes handled together by one task of the figures pass.
const UNIT: u32 = 1024;

/// The runs of nodes of the subtree of `root` by depth, in order: the first is `root` alone, and
/// the nodes of the next depth are the children of the run before. The record is breadth-first, so
/// the nodes of one depth below a node are one run of it, and so is every depth of a whole tree. A
/// walk of the depths, not of the nodes.
#[must_use]
pub fn depth_ranges(t: &Tree, root: u32) -> Vec<std::ops::Range<u32>> {
    let mut out = Vec::new();
    out.push(root..root + 1);
    while let Some(last) = out.last() {
        let (a, b) = (t.children(last.start).start, t.children(last.end - 1).end);
        if a >= b {
            break;
        }
        out.push(a..b);
    }
    out
}

/// A run cut into units of [`UNIT`] nodes.
fn units(r: &std::ops::Range<u32>) -> Vec<std::ops::Range<u32>> {
    (r.start..r.end)
        .step_by(UNIT as usize)
        .map(|lo| lo..r.end.min(lo.saturating_add(UNIT)))
        .collect()
}

/// The counts and extremes of the nodes of a unit; the sum of two is the one of both.
#[derive(Clone, Copy)]
struct Acc {
    sinks: u64,
    gates: u64,
    buffers: u64,
    inverters: u64,
    owned: u64,
    nets: u64,
    wire: i64,
    levels: u32,
    max_path: i64,
    min_path: i64,
}

impl Acc {
    fn zero() -> Acc {
        Acc {
            sinks: 0,
            gates: 0,
            buffers: 0,
            inverters: 0,
            owned: 0,
            nets: 0,
            wire: 0,
            levels: 0,
            max_path: 0,
            min_path: i64::MAX,
        }
    }

    fn add(a: Acc, b: Acc) -> Acc {
        Acc {
            sinks: a.sinks + b.sinks,
            gates: a.gates + b.gates,
            buffers: a.buffers + b.buffers,
            inverters: a.inverters + b.inverters,
            owned: a.owned + b.owned,
            nets: a.nets + b.nets,
            wire: a.wire + b.wire,
            levels: a.levels.max(b.levels),
            max_path: a.max_path.max(b.max_path),
            min_path: a.min_path.min(b.min_path),
        }
    }
}

fn own_level(role: Role) -> u32 {
    u32::from(matches!(role, Role::Buffer | Role::Inverter | Role::Gate))
}

fn report_tree(d: &Design, t: &Tree) -> Result<TreeReport, Diagnostic> {
    report_ranges(d, t, &depth_ranges(t, 0))
}

/// The figures of the nodes in `ranges` (from [`depth_ranges`]): the levels and the paths count
/// from the first node. The levels and paths are filled one depth at a time, the units of a depth
/// in parallel (a node reads its parent in the depth before), and the counts and extremes are a
/// reduction over fixed units, so the result does not depend on the thread count. What is serial
/// is the loop over the depths and the copy of one unit's values into its depth, a few words per
/// node. Memory: a level and a path per node of the scope.
///
/// # Errors
/// The error of the parallel map.
pub fn report_ranges(
    d: &Design,
    t: &Tree,
    ranges: &[std::ops::Range<u32>],
) -> Result<TreeReport, Diagnostic> {
    let first = ranges.first().map_or(0, |r| r.start);
    let mut lp: Vec<Vec<(u32, i64)>> = Vec::with_capacity(ranges.len());
    for (di, r) in ranges.iter().enumerate() {
        let prev = lp.last();
        let prev_start = if di > 0 { ranges[di - 1].start } else { 0 };
        let parts = craft_kernel::try_map(&units(r), |_, u| {
            Ok(u.clone()
                .map(|i| match (prev, t.parent(i)) {
                    (Some(pv), Some(p)) => {
                        let (pl, pp) = pv[(p - prev_start) as usize];
                        (pl + own_level(t.role(i)), pp + t.wire(i))
                    }
                    _ => (0, 0),
                })
                .collect::<Vec<_>>())
        })?;
        lp.push(parts.concat());
    }
    let cells: Vec<(usize, std::ops::Range<u32>)> = ranges
        .iter()
        .enumerate()
        .flat_map(|(di, r)| units(r).into_iter().map(move |u| (di, u)))
        .collect();
    let acc = craft_kernel::tree_reduce(
        &cells,
        4,
        |chunk| {
            let mut a = Acc::zero();
            for (di, u) in chunk {
                for i in u.clone() {
                    let (level, path) = lp[*di][(i - ranges[*di].start) as usize];
                    let role = t.role(i);
                    // The first node of the scope has no wire to a parent in the scope.
                    if i != first {
                        a.wire += t.wire(i);
                    }
                    match role {
                        Role::Sink => a.sinks += 1,
                        Role::Gate => a.gates += 1,
                        Role::Buffer => a.buffers += 1,
                        Role::Inverter => a.inverters += 1,
                        Role::Root | Role::Steiner => {}
                    }
                    a.owned += u64::from(t.owned(i));
                    a.nets += u64::from(role.drives() && t.net(i).is_some());
                    if matches!(role, Role::Sink | Role::Gate) {
                        a.levels = a.levels.max(level);
                        a.max_path = a.max_path.max(path);
                        a.min_path = a.min_path.min(path);
                    }
                }
            }
            a
        },
        Acc::add,
    )
    .unwrap_or_else(Acc::zero);
    Ok(TreeReport {
        root: obj_name(d, t.obj(first)),
        clocks: t.meta().clocks.clone(),
        parent_gate: if first == 0 {
            t.meta()
                .parent_gate
                .map(|g| obj_name(d, Obj::Pin(PinId::new(g))))
        } else {
            None
        },
        builder: t.meta().builder.clone(),
        levels: acc.levels,
        sinks: acc.sinks,
        gates: acc.gates,
        buffers: acc.buffers,
        inverters: acc.inverters,
        owned: acc.owned,
        nets: acc.nets,
        wire_dbu: acc.wire,
        max_path_dbu: acc.max_path,
        min_path_dbu: if acc.min_path == i64::MAX {
            0
        } else {
            acc.min_path
        },
    })
}

/// Checks that the record holds live trees.
///
/// # Errors
/// `CTR0201` when it does not.
pub fn require_live(rec: &ClockTreeRecord) -> Result<(), Diagnostic> {
    if rec.is_live() {
        Ok(())
    } else {
        Err(no_tree(rec))
    }
}

/// Tree `tree` of `rec`.
///
/// # Errors
/// `CTR0307` for a tree that does not exist.
pub fn scoped_tree(rec: &ClockTreeRecord, tree: u32) -> Result<&Tree, Diagnostic> {
    rec.tree(tree).map(AsRef::as_ref).ok_or_else(|| {
        Diagnostic::new(
            crate::codes::REPORT_SCOPE,
            format!("the record has {} trees, no tree {tree}", rec.trees().len()),
        )
    })
}

/// The figures of every tree of `rec`, in tree order.
///
/// # Errors
/// `CTR0201` when the record holds no live trees.
pub fn report(d: &Design, rec: &ClockTreeRecord) -> Result<Vec<TreeReport>, Diagnostic> {
    if !rec.is_live() {
        return Err(no_tree(rec));
    }
    craft_kernel::try_map(rec.trees(), |_, t| report_tree(d, t))
}
