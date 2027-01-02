//! Optimisation jobs: the logic between a set of literals and another, exported as an AIG.
//!
//! A job names a module, an optional datapath region, input literals and output literals.
//! [`export_job`] writes the `and` and `xor` nodes between them as an AIG in binary order,
//! with each `xor` as three ANDs, and a sidecar that lists the literals in AIGER order.

use std::collections::{HashMap, HashSet};

use craft_api::diag::Diagnostic;
use craft_core::id::DpRegionId;

use super::convert::Export;
use crate::codes::BIT0406;
use crate::ids::BModuleId;
use crate::ir::BitIr;
use crate::kind::NodeKind;
use crate::lit::Lit;
use craft_aiger::Aig;

/// An optimisation job: the logic of one module between its input and output literals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSpec {
    /// The module.
    pub module: BModuleId,
    /// The datapath region tag of the job.
    pub region: Option<DpRegionId>,
    /// The input literals, in AIGER input order. Their nodes are distinct.
    pub inputs: Vec<Lit>,
    /// The output literals, in AIGER output order.
    pub outputs: Vec<Lit>,
}

fn not_exportable(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(BIT0406, msg)
}

/// Checks the literals of a job before anything is read or changed.
///
/// Every input literal is a live node of the module, none is the constant, no two share a
/// node, every output literal is the constant or a live node of the module, and no input
/// reads an output through logic (the job would then make a loop).
fn validate(ir: &BitIr, job: &JobSpec) -> Result<(), Diagnostic> {
    let m = job.module;
    if !ir.modules().contains(&m) {
        return Err(not_exportable(format!("{m} is not a live module")));
    }
    let count = ir.node_count();
    let mut seen_in: HashSet<u32> = HashSet::new();
    for &l in &job.inputs {
        let node = l.node();
        if node.raw() == 0
            || node.raw() >= count
            || !ir.is_alive(node)
            || ir.node_module(node) != Some(m)
        {
            return Err(not_exportable(format!(
                "job input {node} is the constant, not live or not in {m}"
            )));
        }
        if !seen_in.insert(node.raw()) {
            return Err(not_exportable(format!(
                "{node} is listed twice in the job inputs"
            )));
        }
    }
    let mut is_out: HashSet<u32> = HashSet::new();
    for &l in &job.outputs {
        let node = l.node();
        if node.raw() != 0
            && (node.raw() >= count || !ir.is_alive(node) || ir.node_module(node) != Some(m))
        {
            return Err(not_exportable(format!(
                "job output {node} is not live or not in {m}"
            )));
        }
        is_out.insert(node.raw());
    }
    // The logic below an input must not hold an output.
    let mut seen: HashSet<u32> = HashSet::new();
    for &l in &job.inputs {
        let mut stack = vec![l.node()];
        let mut first = true;
        while let Some(n) = stack.pop() {
            if !first && is_out.contains(&n.raw()) && !seen_in.contains(&n.raw()) {
                return Err(not_exportable(format!(
                    "job input {} reads the job output {n}; the job would make a loop",
                    l.node()
                )));
            }
            if !first && !seen.insert(n.raw()) {
                continue;
            }
            first = false;
            if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                stack.extend(ir.fanins(n).iter().map(|f| f.node()));
            }
        }
    }
    Ok(())
}

/// The AIG of a job and its sidecar.
///
/// The AIG has one input per input literal and one output per output literal, in the order of
/// the job, in binary order. An input literal that is complemented gives an input that
/// carries the complemented signal. The sidecar is compact JSON with the keys `module`,
/// `module_id`, `region`, `inputs` and `outputs`; the last two list the raw literals of the
/// job in AIGER order. The same job on the same value gives the same bytes.
///
/// # Errors
/// `BIT0406` for a module that is not live, an input literal that is the constant, not live
/// or of another module, two input literals of one node, an input that reads an output
/// through logic, an output literal that is not live, or logic between the literals that
/// is not an `and` or `xor` node of the module (it reads a source that is not an input of
/// the job) or that has a loop.
pub fn export_job(ir: &BitIr, job: &JobSpec) -> Result<(Aig, Vec<u8>), Diagnostic> {
    validate(ir, job)?;
    let m = job.module;
    let mut e = Export {
        ir,
        m,
        lit_of: HashMap::new(),
        ands: Vec::new(),
        next_var: 1,
    };
    let mut aig = Aig::default();
    for &l in &job.inputs {
        let var = 2 * e.next_var;
        e.next_var += 1;
        e.lit_of
            .insert(l.node().raw(), var ^ u32::from(l.is_compl()));
        aig.inputs.push(var);
    }
    for &l in &job.outputs {
        aig.outputs
            .push(e.export(l).map_err(|d| not_exportable(d.message.clone()))?);
    }
    aig.max_var = e.next_var - 1;
    aig.ands = e.ands;
    let aig = aig.reencode();
    let sidecar = serde_json::json!({
        "module": ir.module_name(m),
        "module_id": m.raw(),
        "region": job.region.map(DpRegionId::raw),
        "inputs": job.inputs.iter().map(|l| l.raw()).collect::<Vec<_>>(),
        "outputs": job.outputs.iter().map(|l| l.raw()).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&sidecar)
        .map_err(|e| not_exportable(format!("the sidecar cannot be written: {e}")))?;
    Ok((aig, bytes))
}

/// The job of a whole module: every source that is not logic (input bits, register, cell and
/// instance outputs) is an input, every literal that something other than a gate reads (output
/// ports, register pins, cell and instance inputs, three-state pins) is an output. Constants
/// and repeated literals are left out of the outputs. The AIG of [`export_job`] on it holds all
/// the logic that those sinks read, with each `xor` as three ANDs.
///
/// # Errors
/// `BIT0406` when `m` is not a live module.
pub fn module_job(ir: &BitIr, m: BModuleId) -> Result<JobSpec, Diagnostic> {
    if !ir.modules().contains(&m) {
        return Err(not_exportable(format!("{m} is not a live module")));
    }
    let nodes = ir.nodes_of(m);
    let mut inputs = Vec::new();
    for &n in &nodes {
        if !matches!(
            ir.node_kind(n),
            NodeKind::Const0 | NodeKind::And | NodeKind::Xor
        ) {
            inputs.push(Lit::new(n, false));
        }
    }
    let mut sinks: Vec<Lit> = Vec::new();
    for p in ir.ports_of(m) {
        if ir.ports.dir.get(p.raw()) != &crate::kind::BitPortDir::In {
            sinks.push(Lit::from_raw(*ir.ports.driver.get(p.raw())));
        }
    }
    for &n in &nodes {
        if let Some(s) = ir.seq_of(n) {
            let i = ir.seq_info(s);
            sinks.extend(
                [i.clk, i.en, Some(i.data)]
                    .into_iter()
                    .flatten()
                    .chain(i.async_ctrl.map(|c| c.0))
                    .chain(i.sync_ctrl.map(|c| c.0)),
            );
        }
    }
    for c in ir.cells_of(m) {
        sinks.extend(ir.cell_inputs(c));
    }
    for i in ir.insts_of(m) {
        sinks.extend(ir.inst_inputs(i));
    }
    for t in ir.tris_of(m) {
        sinks.push(ir.tri_en(t));
        sinks.push(ir.tri_data(t));
    }
    // Membership only, never iterated.
    let mut seen: HashSet<u32> = HashSet::new();
    let outputs = sinks
        .into_iter()
        .filter(|l| l.raw() > 1 && seen.insert(l.raw()))
        .collect();
    Ok(JobSpec {
        module: m,
        region: None,
        inputs,
        outputs,
    })
}
