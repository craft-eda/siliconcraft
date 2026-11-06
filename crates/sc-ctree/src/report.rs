//! `cts.report`: the figures of the record, per tree. Computed per tree in parallel, in tree
//! order. Latency and skew come from the timer and are added by `cts.report` in `sc-app`.

use sc_api::diag::Diagnostic;
use sc_core::id::PinId;
use sc_db::Design;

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

fn report_tree(d: &Design, t: &Tree) -> TreeReport {
    let levels = t.levels();
    let mut path = vec![0i64; t.len() as usize];
    let mut r = TreeReport {
        root: obj_name(d, t.root()),
        clocks: t.meta().clocks.clone(),
        parent_gate: t
            .meta()
            .parent_gate
            .map(|g| obj_name(d, Obj::Pin(PinId::new(g)))),
        builder: t.meta().builder.clone(),
        levels: 0,
        sinks: 0,
        gates: 0,
        buffers: 0,
        inverters: 0,
        owned: 0,
        nets: 0,
        wire_dbu: 0,
        max_path_dbu: 0,
        min_path_dbu: i64::MAX,
    };
    for i in 0..t.len() {
        let ix = i as usize;
        let wire = t.wire(i);
        r.wire_dbu += wire;
        if let Some(q) = t.parent(i) {
            path[ix] = path[q as usize] + wire;
        }
        let role = t.role(i);
        match role {
            Role::Sink => r.sinks += 1,
            Role::Gate => r.gates += 1,
            Role::Buffer => r.buffers += 1,
            Role::Inverter => r.inverters += 1,
            Role::Root | Role::Steiner => {}
        }
        r.owned += u64::from(t.owned(i));
        r.nets += u64::from(role.drives() && t.net(i).is_some());
        if matches!(role, Role::Sink | Role::Gate) {
            r.levels = r.levels.max(levels[ix]);
            r.max_path_dbu = r.max_path_dbu.max(path[ix]);
            r.min_path_dbu = r.min_path_dbu.min(path[ix]);
        }
    }
    if r.min_path_dbu == i64::MAX {
        r.min_path_dbu = 0;
    }
    r
}

/// The figures of every tree of `rec`, in tree order.
///
/// # Errors
/// `CTR0201` when the record holds no live trees.
pub fn report(d: &Design, rec: &ClockTreeRecord) -> Result<Vec<TreeReport>, Diagnostic> {
    if !rec.is_live() {
        return Err(no_tree(rec));
    }
    sc_kernel::try_map(rec.trees(), |_, t| Ok(report_tree(d, t)))
}
