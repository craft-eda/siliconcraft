//! The removal of registers that nothing reads, on the Bit IR.
//!
//! [`Dce`] is a pass of the runner on a [`BitSubject`]. It takes the nodes of
//! [`BitIr::unread_nodes`] (flops, latches, clock gates and the AND and XOR gates that nothing
//! reads, found by one backward walk from the module boundary, the cell and instance inputs
//! and the tri-state port nodes) and kills them in one call of [`BitIr::kill_nodes`].
//!
//! What is read is decided across the instance tree ([`BitIr::unread_nodes_across`]): the output
//! port bits of the tops (the modules that nothing instantiates, and `BitSubject::tops`) and the
//! cell and tri-state pins are read; an instance input is read when the callee reads the input
//! bit, and an output bit of a callee is read when an instance output of it is read in any
//! module. A loop through a child (parent register, child input, child register, child output,
//! parent register) is unread when nothing outside reads it. The walk is the one of
//! `synth.check`, which runs it again on the lowered Word IR.
//!
//! A module that loses a register this way loses every node the walk finds unread in it: an
//! output port bit that no instance reads and whose driver goes is driven by 0, and an instance
//! input that reads a removed node is connected to 0. The ports and the instances stay. A module
//! that loses no register loses only what nothing in it reads, as before, so its ports and
//! instance pins never change.
//!
//! [`BitRefinement`] is the self-check. The pass edits no row but the liveness of nodes, and
//! the node IDs stay, so the check pairs the two sides by node ID: the nodes that are live
//! before and dead after must be killable together on a copy of the input (no live row outside
//! the set reads one of them, which `kill_nodes` checks by its own scan of the rows and not by
//! the walk of the pass), and that copy must be equal to the result row for row. Every
//! remaining cut point of every module then has the logic cone it had before, and a removed
//! node reaches no cut point.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_bit::{BInstId, BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind};
use craft_db::DpRegionTable;
use craft_kernel::Env;

use crate::codes::{SYN0601, SYN0603, SYN0604, SYN0605, SYN0606, SYN0607};
use craft_api::knob::KnobValues;
use craft_pass::{
    Check, CheckKind, IrKind, Mismatch, OutputBy, Pass, PassMeta, SelfCheck, Subject, SubjectCodes,
};

/// A Bit IR with the datapath region table its verifier needs.
#[derive(Clone, Debug)]
pub struct BitSubject {
    /// The Bit IR.
    pub ir: BitIr,
    /// The datapath regions of the design.
    pub regions: DpRegionTable,
    /// The library set of the fixed cells, for the loops of the verifier (`craft_bit::verify_with`).
    pub libs: Option<std::sync::Arc<craft_db::LibSet>>,
    /// The modules that count as tops besides those nothing instantiates: their output port
    /// bits are read (`elaborate` records them, `tops_in`).
    pub tops: Vec<BModuleId>,
    /// The kept modules: boundaries of the pass at hand. For [`Dce`] these are the sealed modules
    /// (`sealed_in`: modules with a port bit that a constraint names): their output port bits are
    /// read and so are the pins of their instances, so no unread fact crosses them. The other
    /// passes read the boundaries of the lowering (`applied_in`).
    pub kept: Vec<BModuleId>,
}

/// The live sequential nodes of `ir`.
fn registers(ir: &BitIr) -> u32 {
    let mut n = 0u32;
    for i in 0..ir.node_count() {
        let id = NodeId::new(i);
        if ir.is_alive(id) && ir.node_kind(id).is_seq() {
            n += 1;
        }
    }
    n
}

impl Subject for BitSubject {
    fn verify(&self) -> Vec<Diagnostic> {
        craft_bit::verify_with(&self.ir, &self.regions, self.libs.as_deref()).diags
    }

    fn metrics(&self) -> Vec<(&'static str, f64)> {
        let mut nodes = 0u32;
        for i in 0..self.ir.node_count() {
            nodes += u32::from(self.ir.is_alive(NodeId::new(i)));
        }
        vec![
            ("nodes", f64::from(nodes)),
            ("registers", f64::from(registers(&self.ir))),
        ]
    }

    fn work(&self) -> u64 {
        u64::from(self.ir.node_count()).max(1)
    }

    /// The chunks of the Bit IR that differ ([`BitIr::changed_units`]). The verifier also reads
    /// the region table, the library set, the tops and the kept modules: when one of them
    /// differs the units are not known.
    fn touched(&self, since: &Self) -> Option<Vec<u32>> {
        let same_libs = match (&self.libs, &since.libs) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_libs
            || self.tops != since.tops
            || self.kept != since.kept
            || self.regions.changed_since(&since.regions)
        {
            return None;
        }
        let units = self.ir.changed_units(&since.ir);
        // The full diff of the plan: no unit means the same rows.
        debug_assert!(
            !units.is_empty() || self.ir.content_eq(&since.ir),
            "a column is missing from changed_units"
        );
        Some(units)
    }

    fn codes() -> SubjectCodes {
        crate::passes::runner_codes()
    }

    fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
        crate::passes::self_check(knobs)
    }
}

/// What the pass removed from one module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleRemoval {
    /// The module name.
    pub module: String,
    /// The register bits removed: flops, latches and clock gates.
    pub registers: u32,
    /// The AND and XOR gates removed, which fed nothing else.
    pub gates: u32,
}

/// A fault of [`Dce`] for the pass tests (the test-only hook of this pass).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DceFault {
    /// The first register that something reads is removed too, and its readers read 0.
    ReadRegister,
    /// The keep flag is ignored: a kept register that nothing reads is removed.
    IgnoreKeep,
    /// An output bit that one instance of a module reads and another does not counts as read
    /// at none: its driver is removed, and the instance that reads it reads 0.
    ReadAtOneInstance,
    /// What the walk across the instance tree finds unread is removed only in a module that
    /// loses a register that way (the rule before it covered every module).
    RegisterFilter,
    /// The blocks are no boundary: the walk crosses them, so a block output that no instance
    /// reads is removed with its cone.
    CrossesBlock,
}

/// The pass that removes what nothing reads.
#[derive(Debug, Default)]
pub struct Dce {
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<DceFault>,
    /// What the last run removed, by module in ID order, only modules that lost something.
    pub removed: Vec<ModuleRemoval>,
}

impl Dce {
    /// The register bits removed by the last run, over all modules.
    #[must_use]
    pub fn registers(&self) -> u32 {
        self.removed.iter().map(|r| r.registers).sum()
    }

    /// The notes of the last run: `SYN0601` for each module that lost register bits.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        self.removed
            .iter()
            .filter(|r| r.registers > 0)
            .map(|r| {
                Diagnostic::new(
                    SYN0601,
                    format!(
                        "module {}: removed {} register bits that nothing reads, and {} gates that fed only unread nodes",
                        r.module, r.registers, r.gates
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": r.module,
                    "registers": r.registers,
                    "gates": r.gates,
                }))
            })
            .collect()
    }
}

impl Dce {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "dce",
        "Remove the registers, latches and clock gates that nothing reads, and the gates that fed only them",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&["synth", "run.self_check"])
    .with_codes(&["SYN0601", "SYN0603", "SYN0604", "SYN0605", "SYN0606", "SYN0607"])
    .with_phases(&["unread", "unread_check"])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_after(&["seq_constprop", "scorr"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<BitSubject> for Dce {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        env.job.check()?;
        let _phase = env.live.phase("unread");
        self.removed.clear();
        // The fault takes the blocks for ordinary modules.
        let kept: &[BModuleId] = if self.fault == Some(DceFault::CrossesBlock) {
            &[]
        } else {
            &subject.kept
        };
        let mut unread = unread_to_remove(
            &subject.ir,
            &subject.tops,
            kept,
            (
                self.fault != Some(DceFault::IgnoreKeep),
                self.fault == Some(DceFault::RegisterFilter),
            ),
        )?;
        if self.fault == Some(DceFault::ReadAtOneInstance) {
            read_at_one_instance(&subject.ir, &mut unread);
        }
        if self.fault == Some(DceFault::ReadRegister) {
            let victim = (0..subject.ir.node_count()).map(NodeId::new).find(|n| {
                subject.ir.is_alive(*n) && subject.ir.node_kind(*n).is_seq() && !unread.contains(n)
            });
            if let Some(v) = victim {
                subject.ir.replace_uses(Lit::new(v, false), Lit::FALSE)?;
                unread.push(v);
                unread.sort();
            }
        }
        blank_dead(&mut subject.ir, &unread, &subject.tops, kept)?;
        let mut by_module: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
        for &n in &unread {
            let Some(m) = subject.ir.node_module(n) else {
                continue;
            };
            let e = by_module.entry(m.raw()).or_default();
            if subject.ir.node_kind(n) == NodeKind::And || subject.ir.node_kind(n) == NodeKind::Xor
            {
                e.1 += 1;
            } else {
                e.0 += 1;
            }
        }
        subject.ir.kill_nodes(&unread)?;
        for m in subject.ir.modules() {
            if let Some(&(registers, gates)) = by_module.get(&m.raw()) {
                self.removed.push(ModuleRemoval {
                    module: subject.ir.module_name(m).to_owned(),
                    registers,
                    gates,
                });
            }
        }
        Ok(())
    }
}

/// Kills the nodes of `among` that nothing reads: the one walk of [`BitIr::unread_nodes`], with
/// the nodes `roots` counted as read (what a caller holds outside the rows), cut to the
/// candidates. The callers that build logic and drop what lost use this instead of a walk of
/// their own. With `registers_read` every register, latch and clock gate outside `among` counts as read, so
/// what one of them reads stays whether or not anything reads the register; without it a
/// register that nothing reads is dead and so is what only it reads. Returns the number of
/// nodes killed.
///
/// # Errors
/// `BIT0101` as for [`BitIr::unread_nodes_with_roots`], and the errors of [`BitIr::kill_nodes`].
pub fn kill_unread_among(
    ir: &mut BitIr,
    roots: &[NodeId],
    registers_read: bool,
    among: &BTreeSet<NodeId>,
) -> Result<usize, Diagnostic> {
    let mut roots = roots.to_vec();
    if registers_read {
        for m in ir.modules() {
            roots.extend(
                ir.nodes_of(m)
                    .into_iter()
                    .filter(|&n| ir.node_kind(n).is_seq() && !among.contains(&n)),
            );
        }
    }
    let dead: Vec<NodeId> = ir
        .unread_nodes_with_roots(&roots)?
        .into_iter()
        .filter(|n| among.contains(n))
        .collect();
    ir.kill_nodes(&dead)?;
    Ok(dead.len())
}

/// The nodes the pass removes: what [`BitIr::unread_nodes`] finds, and everything that the walk
/// across the instance tree finds unread. A shared module is read when any instance of it reads
/// the bit (the meet over its occurrences), so what is unread at every instance goes with its
/// cone; the modules `kept` are sealed.
fn unread_to_remove(
    ir: &BitIr,
    tops: &[BModuleId],
    kept: &[BModuleId],
    (use_keep, register_filter): (bool, bool),
) -> Result<Vec<NodeId>, Diagnostic> {
    let roots = if use_keep {
        crate::keep_mark::kept_roots(ir)
    } else {
        Vec::new()
    };
    let local = ir.unread_nodes_with_roots(&roots)?;
    let across = ir.unread_nodes_across_kept(&roots, tops, kept)?;
    let mut out: BTreeSet<NodeId> = local.into_iter().collect();
    if register_filter {
        // The fault: only the modules in which the walk finds a register unread.
        let with_register: BTreeSet<u32> = across
            .iter()
            .filter(|&&n| ir.node_kind(n).is_seq())
            .filter_map(|&n| ir.node_module(n).map(BModuleId::raw))
            .collect();
        out.extend(across.into_iter().filter(|&n| {
            ir.node_module(n)
                .is_some_and(|m| with_register.contains(&m.raw()))
        }));
    } else {
        out.extend(across);
    }
    Ok(out.into_iter().collect())
}

/// The fault [`DceFault::ReadAtOneInstance`]: the driver of an output bit that some instance
/// of its module leaves unread (nothing in the parent reads that instance output) joins
/// `unread`, though another instance reads it.
fn read_at_one_instance(ir: &BitIr, unread: &mut Vec<NodeId>) {
    let mut extra = BTreeSet::new();
    for m in ir.modules() {
        let mut read: BTreeSet<NodeId> = BTreeSet::new();
        for n in ir.nodes_of(m) {
            if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                read.extend(ir.fanins(n).map(Lit::node));
            }
        }
        for i in ir.insts_of(m) {
            read.extend(ir.inst_inputs(i).into_iter().map(Lit::node));
        }
        for p in ir.ports_of(m) {
            let info = ir.port_info(p);
            if info.dir == BitPortDir::Out {
                read.insert(Lit::from_raw(info.driver).node());
            }
        }
        for n in ir.nodes_of(m) {
            if ir.node_kind(n) != NodeKind::InstOut || read.contains(&n) {
                continue;
            }
            let [inst, pin] = ir.fanins(n).map(Lit::raw);
            let callee = ir.inst_callee(BInstId::new(inst));
            let driver = ir
                .ports_of(callee)
                .into_iter()
                .map(|p| ir.port_info(p))
                .filter(|p| p.dir == BitPortDir::Out)
                .nth(pin as usize)
                .map(|p| Lit::from_raw(p.driver).node());
            if let Some(d) = driver {
                extra.insert(d);
            }
        }
    }
    unread.extend(extra);
    unread.sort();
    unread.dedup();
}

/// Connects to 0 what still reads a node of `dead` from outside the set: the instance inputs
/// and the output port drivers. The walk that found `dead` reads neither (an instance input is
/// read only through its callee, an output port bit only through an instance output), so
/// nothing observable changes. Rows that are not in `dead` and read one of its nodes are left;
/// `BitIr::kill_nodes` refuses them. An output port bit of a top is never connected: it is read.
fn blank_dead(
    ir: &mut BitIr,
    dead: &[NodeId],
    tops: &[BModuleId],
    kept: &[BModuleId],
) -> Result<(), Diagnostic> {
    if dead.is_empty() {
        return Ok(());
    }
    let set: BTreeSet<u32> = dead.iter().map(|n| n.raw()).collect();
    // The output port bits of a top are read; one that reads a removed node is not ours to cut.
    let mut instantiated: BTreeSet<u32> = BTreeSet::new();
    for m in ir.modules() {
        for i in ir.insts_of(m) {
            instantiated.insert(ir.inst_callee(i).raw());
        }
    }
    for m in ir.modules() {
        let top = !instantiated.contains(&m.raw()) || tops.contains(&m) || kept.contains(&m);
        for p in ir.ports_of(m) {
            let info = ir.port_info(p);
            if !top
                && info.dir == BitPortDir::Out
                && set.contains(&Lit::from_raw(info.driver).node().raw())
            {
                ir.set_port_driver(m, p, Lit::FALSE)?;
            }
        }
        for i in ir.insts_of(m) {
            for (k, l) in ir.inst_inputs(i).into_iter().enumerate() {
                if set.contains(&l.node().raw()) {
                    ir.set_inst_input(i, u32::try_from(k).unwrap_or(u32::MAX), Lit::FALSE)?;
                }
            }
        }
    }
    Ok(())
}

/// The refinement check of [`Dce`], by node ID as the module docs say.
#[derive(Debug, Default, Clone, Copy)]
pub struct BitRefinement;

impl Check<BitSubject> for BitRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        (): &(),
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let _phase = env.live.phase("unread_check");
        let (b, a) = (&before.ir, &after.ir);
        if b.node_count() != a.node_count() {
            return Err(Diagnostic::new(
                SYN0604,
                format!(
                    "the Bit IR after the pass has {} nodes instead of {}, so the result cannot be compared with the input",
                    a.node_count(),
                    b.node_count()
                ),
            ));
        }
        let mut removed = Vec::new();
        for i in 0..b.node_count() {
            let n = NodeId::new(i);
            match (b.is_alive(n), a.is_alive(n)) {
                (true, false) => removed.push(n),
                (false, true) => {
                    return Err(Diagnostic::new(
                        SYN0605,
                        format!("{n} is dead before the pass and live after it"),
                    ));
                }
                _ => {}
            }
        }
        let mut expect = b.clone();
        blank_dead(&mut expect, &removed, &before.tops, &before.kept)?;
        if let Err(e) = expect.kill_nodes(&removed) {
            return Err(Diagnostic::new(
                SYN0603,
                format!(
                    "the nodes removed by the pass cannot be removed from the input together: {}",
                    e.message
                ),
            ));
        }
        // Soundness: whatever the pass removed, the walk across the instance tree, run again
        // on the input, finds unread. An instance input or output port bit that is connected
        // to 0 afterwards is read by nobody then, so connecting it changes nothing observable.
        let across = b.unread_nodes_across_kept(
            &crate::keep_mark::kept_roots(b),
            &before.tops,
            &before.kept,
        )?;
        if let Some(n) = removed.iter().find(|n| across.binary_search(n).is_err()) {
            return Err(Diagnostic::new(
                SYN0607,
                format!("{n} is removed by the pass but read through the instance tree"),
            ));
        }
        if !expect.content_eq(a) {
            return Err(Diagnostic::new(
                SYN0606,
                "the pass changed more than which nodes are live",
            ));
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod touched_tests {
    use std::sync::Arc;

    use craft_core::id::NameId;
    use craft_pass::Subject;

    use super::*;

    fn subject() -> BitSubject {
        BitSubject {
            ir: BitIr::new(),
            regions: DpRegionTable::default(),
            libs: None,
            tops: Vec::new(),
            kept: Vec::new(),
        }
    }

    #[test]
    fn a_clone_touched_nothing_and_an_edit_names_its_units() {
        let mut s = subject();
        let since = s.clone();
        assert_eq!(s.touched(&since), Some(vec![]));
        let m = s.ir.add_module("top");
        s.ir.add_input(m, "a", 0).unwrap();
        let units = s.touched(&since).unwrap();
        assert!(units.len() > 1, "{units:?}");
    }

    #[test]
    fn what_the_verifier_reads_besides_the_ir_makes_the_units_unknown() {
        let since = subject();
        let mut s = since.clone();
        s.tops.push(BModuleId::new(0));
        assert_eq!(s.touched(&since), None, "tops");
        let mut s = since.clone();
        s.kept.push(BModuleId::new(0));
        assert_eq!(s.touched(&since), None, "kept");
        let mut s = since.clone();
        s.regions.name.push(NameId::new(0));
        assert_eq!(s.touched(&since), None, "regions");
        let mut s = since.clone();
        s.libs = Some(Arc::new(craft_db::LibSet {
            corner: "c".to_owned(),
            libs: vec![],
        }));
        assert_eq!(s.touched(&since), None, "libs");
    }
}
