//! the shared copy: the classes of the merge, the boundary set and the facts that do not
//! cross it.
//!
//! After the lowering, `sc_bit::merge::merge_equal` makes one module of each distinct content.
//! This module says what the merge may not join ([`merge_classes`]), which merged modules stay
//! shared ([`apart_modules`]) and which constants a named pin keeps out ([`port_meet_bits`]).
//!
//! Gates are counted as the stage `lower` counts them: the `And` and `Xor` nodes of a module
//! ([`gates_of`]). A content stays shared when the gates that a copy into its parents would
//! duplicate, times its occurrences less one, reach the share threshold ([`ShareRule`],
//! [`share_plan`]); a child that stays shared is not duplicated.
//!
//! Cost and parallelism: the gates of the modules of a level of the definition graph are one
//! parallel map on the pool of the kernel (every module comes after the modules it
//! instantiates); the decisions of a level are one serial pass over its modules.
//! [`port_meet_bits`] is one scan of the instances of the modules with a named pin (serial, edit-sized next
//! to the work around it). The results do not depend on the thread count.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::merge::MergeReport;
use sc_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeKind};

use crate::codes::{SYN0134, SYN0136, SYN0140};

/// The most definitions or bits a note names; the rest is counted.
const NAMED: usize = 8;

/// The modules that keep a class of their own in the merge: the `tops` and the roots of the
/// instance trees (`BitIr::roots`, every module that nothing instantiates). Ascending.
#[must_use]
pub fn roots_of(ir: &BitIr, tops: &[BModuleId]) -> Vec<BModuleId> {
    let mut roots: BTreeSet<BModuleId> = tops.iter().copied().collect();
    roots.extend(ir.roots());
    roots.into_iter().collect()
}

/// The occurrences of every live module of `ir` below the roots of its instance trees
/// (`BitIr::occurrence_counts`, one count on the definition graph): the counts that
/// `sc_bit::merge::MergeReport::occurrences` sums, so the boundaries and the report agree.
#[must_use]
pub fn occurrences_below(ir: &BitIr) -> BTreeMap<BModuleId, u64> {
    ir.occurrence_counts()
}

/// The class of each module for `sc_bit::merge::merge_equal`, indexed by module ID:
///
/// - a class of its own for each root (`roots`), so a top never merges;
/// - a class for each block definition (`blocks`), in name order from 1, so the modules of one
///   definition may merge with each other and never with a module of another definition or a
///   module that is no block;
/// - class 0 for the rest. Which modules of one class are kept apart is [`apart_modules`].
#[must_use]
pub fn merge_classes(ir: &BitIr, design: &sc_db::Design, roots: &[BModuleId]) -> Vec<u32> {
    let modules = ir.modules();
    let len = modules.iter().map(|m| m.index() + 1).max().unwrap_or(0);
    let mut keys: BTreeMap<String, u32> = BTreeMap::new();
    let hier = design.ext::<sc_db::HierRecord>(&sc_db::HIER);
    if let Some(hier) = hier {
        for d in sc_db::blocks(hier) {
            keys.insert(d.to_owned(), 0);
        }
        for &m in &modules {
            let n = ir.module_name(m);
            if hier.is_block(n) {
                keys.insert(hier.definition(n).to_owned(), 0);
            }
        }
    }
    for (k, v) in keys.values_mut().enumerate() {
        *v = u32::try_from(k + 1).unwrap_or(u32::MAX);
    }
    let block_of =
        |n: &str| -> Option<u32> { keys.get(hier.map_or(n, |h| h.definition(n))).copied() };
    let is_root: BTreeSet<BModuleId> = roots.iter().copied().collect();
    let mut class = vec![0u32; len];
    let mut next = u32::try_from(keys.len()).unwrap_or(u32::MAX);
    for &m in &modules {
        class[m.index()] = if is_root.contains(&m) {
            next = next.saturating_add(1);
            next
        } else {
            block_of(ir.module_name(m)).unwrap_or(0)
        };
    }
    class
}

/// The Word IR module names whose modules are kept as boundaries: the name of each boundary and
/// of each module merged into it. `names` are the names of the modules before the merge (by
/// module ID), `members` the pairs of `sc_bit::merge::MergeReport::members`.
#[must_use]
pub fn boundary_names(
    names: &BTreeMap<BModuleId, String>,
    boundaries: &[BModuleId],
    members: &[(BModuleId, BModuleId)],
) -> BTreeSet<String> {
    let kept: BTreeSet<BModuleId> = boundaries.iter().copied().collect();
    let mut out: BTreeSet<String> = boundaries
        .iter()
        .filter_map(|m| names.get(m).cloned())
        .collect();
    out.extend(
        members
            .iter()
            .filter(|(_, s)| kept.contains(s))
            .filter_map(|(m, _)| names.get(m).cloned()),
    );
    out
}

/// Checks that every module that took part in a merge is a boundary.
///
/// # Errors
/// `SYN0136` for the first survivor of a merge that is not in `boundaries`.
pub fn check_merged_are_boundaries(
    ir: &BitIr,
    boundaries: &[BModuleId],
    members: &[(BModuleId, BModuleId)],
) -> Result<(), Diagnostic> {
    let kept: BTreeSet<BModuleId> = boundaries.iter().copied().collect();
    match members.iter().find(|(_, s)| !kept.contains(s)) {
        None => Ok(()),
        Some((_, s)) => Err(Diagnostic::new(
            SYN0136,
            format!(
                "module {} stands for merged modules but is not a boundary",
                ir.module_name(*s)
            ),
        )),
    }
}

/// The AND and XOR nodes of module `m`: the gates, as the stage `lower` counts them.
#[must_use]
pub fn gates_of(ir: &BitIr, m: BModuleId) -> u32 {
    let n = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Whether module `m` has a tri-state or an `inout` port bit.
fn has_tri(ir: &BitIr, m: BModuleId) -> bool {
    !ir.tris_of(m).is_empty() || !ir.inouts_of(m).is_empty()
}

/// The AND and XOR gates of every live module ([`gates_of`]), by module ID (a dead module has
/// 0). One parallel map over the modules; a pass run computes it once and hands it to
/// [`apart_modules`].
#[must_use]
pub fn own_gates(ir: &BitIr) -> Vec<u64> {
    let mods = ir.modules();
    let len = mods.iter().map(|m| m.index() + 1).max().unwrap_or(0);
    let mut own = vec![0u64; len];
    let done: Vec<u64> =
        sc_kernel::rows::map_range(mods.len(), |k| u64::from(gates_of(ir, mods[k])));
    for (m, g) in mods.iter().zip(done) {
        own[m.index()] = g;
    }
    own
}

/// The modules that the list of forced definitions names ([`forced_modules`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Forced {
    /// A flag for each module ID, true for a module of a named definition that the set may copy
    /// (a block or a module with a tri-state or `inout` port is never flagged).
    pub flags: Vec<bool>,
    /// The names that no module of the design is, or is a copy of.
    pub unknown: Vec<String>,
    /// The names of a block or of a module with a tri-state or `inout` port: they stay.
    pub refused: Vec<String>,
}

/// Resolves the definition names `names` of the list of forced definitions on the modules of `ir`: a module is
/// selected by a name that is its own or that of its definition (`HierRecord::definition`, through
/// the copy and parameter-set links), so a name selects the whole content group, never one
/// occurrence. A name that selects a module in `blocks` or with a tri-state or `inout` port is
/// refused and flags nothing (with `refuse` false it flags them: a test-only fault); a name that
/// selects no module is unknown. One pass over the modules with a set lookup of the two names of
/// each, so the cost is the modules and not the modules times the names.
#[must_use]
pub fn forced_modules(
    ir: &BitIr,
    hier: Option<&sc_db::HierRecord>,
    names: &[String],
    (blocks, refuse): (&[BModuleId], bool),
) -> Forced {
    let mods = ir.modules();
    let len = mods.iter().map(|m| m.index() + 1).max().unwrap_or(0);
    let mut out = Forced {
        flags: vec![false; len],
        ..Forced::default()
    };
    let wanted: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let blocks: BTreeSet<BModuleId> = blocks.iter().copied().collect();
    let mut hits: BTreeMap<&str, Vec<BModuleId>> = BTreeMap::new();
    for &m in &mods {
        let name = ir.module_name(m);
        let def = hier.map_or(name, |h| h.definition(name));
        for key in [name, def] {
            if let Some(&w) = wanted.get(key) {
                let list = hits.entry(w).or_default();
                if list.last() != Some(&m) {
                    list.push(m);
                }
            }
        }
    }
    for &name in &wanted {
        match hits.get(name) {
            None => out.unknown.push(name.to_owned()),
            Some(ms) if refuse && ms.iter().any(|m| blocks.contains(m) || has_tri(ir, *m)) => {
                out.refused.push(name.to_owned());
            }
            Some(ms) => {
                for &m in ms {
                    out.flags[m.index()] = true;
                }
            }
        }
    }
    out
}

/// What decides that a repeated content stays shared: copying it into its parents would
/// duplicate its gates once for each occurrence but one, and it stays shared when that reaches
/// `min_gates` (the share threshold). The gates that a copy duplicates are the module's own
/// and those of the children that are no boundary; a child that is a boundary stays an
/// instance and is not copied. The flags are the test-only faults of the pass
/// `merge_modules`, one for each part of the rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShareRule {
    /// the share threshold.
    pub min_gates: u32,
    /// A test-only break of one part of the rule; none in every flow.
    pub fault: Option<RuleBreak>,
}

/// A test-only break of the share rule, by part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleBreak {
    /// The gates of the module alone, not of the gates that a copy duplicates.
    OwnGatesOnly,
    /// Every occurrence counts, not every occurrence but one.
    EveryOccurrence,
    /// The threshold is not applied.
    NoThreshold,
    /// The content of a child that is a boundary counts as copied.
    BoundaryChildrenCount,
    /// The forced copy set is not applied.
    ForcedIgnored,
    /// A forced group counts as copied for its parent, so copying it can keep the parent.
    ForcedCounted,
}

impl ShareRule {
    /// The rule of the share threshold, without a fault.
    #[must_use]
    pub fn new(min_gates: u32) -> Self {
        ShareRule {
            min_gates,
            fault: None,
        }
    }

    /// The rule with a fault.
    #[must_use]
    pub fn with_break(self, fault: Option<RuleBreak>) -> Self {
        ShareRule { fault, ..self }
    }

    /// Whether a module with `own` gates of its own and `copied` gates that a copy duplicates
    /// (its own and the children that stay no instance) used `occ` times stays shared. One
    /// place uses it: it is not repeated.
    #[must_use]
    pub fn keeps(&self, own: u64, copied: u64, occ: u64) -> bool {
        if occ <= 1 {
            return false;
        }
        let gates = if self.fault == Some(RuleBreak::OwnGatesOnly) {
            own
        } else {
            copied
        };
        let times = if self.fault == Some(RuleBreak::EveryOccurrence) {
            occ
        } else {
            occ - 1
        };
        self.fault == Some(RuleBreak::NoThreshold)
            || gates.saturating_mul(times) >= u64::from(self.min_gates)
    }
}

/// The share plan: which modules stay shared, by module ID.
///
/// `group` says which modules are one content (a group id for each module ID; modules of one
/// group have equal content, so the same height on the definition graph): the occurrences of a
/// group are the sum of the `counts` of its members, and the group stays or goes as a whole. A
/// group stays when it holds a block (`blocks`) or a module with a tri-state or `inout` port,
/// or when `rule` keeps it for the gates that a copy would duplicate: the own gates of the
/// module (`own`) and those of each child that does not stay, once for each instance.
///
/// `forced` (the list of forced definitions, a flag for each module ID, empty for none) copies a group that holds a
/// flagged module, whatever the rule says, unless it holds a block or a module with a tri-state
/// or `inout` port. The set only ever removes boundaries: `stays = keep_first && !forced`, where
/// `keep_first` is the decision of the plan without the set, and the gates that a parent counts
/// for a child read `keep_first` too. A forced child therefore never turns a parent from copied
/// to shared.
///
/// The decision of a module reads the decisions of its children, so the modules go by level of
/// the definition graph, children first. Within a level the gates of the modules are one
/// parallel map and the groups are decided in one serial pass over the level's modules (a map
/// lookup each, so the serial part is the module count). The result does not depend on the
/// thread count. Memory: four vectors of one entry for each module.
///
/// `forced` must not flag a block or a module with a tri-state or `inout` port: [`forced_modules`]
/// never does.
#[must_use]
pub fn share_plan(
    ir: &BitIr,
    (own, group): (&[u64], &[u32]),
    (blocks, counts): (&[BModuleId], &BTreeMap<BModuleId, u64>),
    rule: ShareRule,
    forced: &[bool],
) -> SharePlan {
    let blocks: BTreeSet<BModuleId> = blocks.iter().copied().collect();
    // The decision of the plan without the forced set, which the gates of the parents read.
    let mut first = vec![false; own.len()];
    let mut stays = vec![false; own.len()];
    let mut forced_out = vec![false; own.len()];
    let mut copied = vec![0u64; own.len()];
    for level in ir.modules_by_depth() {
        let gates: Vec<u64> = sc_kernel::rows::map_range(level.len(), |k| {
            let m = level[k];
            ir.insts_of(m).into_iter().fold(own[m.index()], |acc, i| {
                let c = ir.inst_callee(i).index();
                let child_stays = if rule.fault == Some(RuleBreak::ForcedCounted) {
                    stays[c]
                } else {
                    first[c]
                };
                if child_stays && rule.fault != Some(RuleBreak::BoundaryChildrenCount) {
                    acc
                } else {
                    acc.saturating_add(copied[c])
                }
            })
        });
        let mut by_group: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (k, m) in level.iter().enumerate() {
            copied[m.index()] = gates[k];
            by_group.entry(group[m.index()]).or_default().push(k);
        }
        for members in by_group.values() {
            let first_m = level[members[0]];
            let occ = members.iter().fold(0u64, |acc, &k| {
                acc.saturating_add(counts.get(&level[k]).copied().unwrap_or(0))
            });
            let hard = members
                .iter()
                .any(|&k| blocks.contains(&level[k]) || has_tri(ir, level[k]));
            let keep_first = hard || rule.keeps(own[first_m.index()], copied[first_m.index()], occ);
            let wants_copy = rule.fault != Some(RuleBreak::ForcedIgnored)
                && members
                    .iter()
                    .any(|&k| forced.get(level[k].index()).copied().unwrap_or(false));
            let keep = keep_first && !wants_copy;
            for &k in members {
                first[level[k].index()] = keep_first;
                stays[level[k].index()] = keep;
                forced_out[level[k].index()] = keep_first && !keep;
            }
        }
    }
    SharePlan {
        stays,
        forced: forced_out,
    }
}

/// The result of [`share_plan`], a flag for each module ID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SharePlan {
    /// The module stays shared (a boundary).
    pub stays: Vec<bool>,
    /// The forced set copies the module: the plan without the set keeps it, and the set names its
    /// group.
    pub forced: Vec<bool>,
}

/// The modules that the merge keeps apart: the members of each group of equal content (the
/// same class and content digest, `digests`) that the share plan does not keep ([`share_plan`]).
/// `counts` are the occurrences before the merge; the merge keeps the occurrences of a content,
/// so the sum over the members is the occurrences of the merged module. A module that is alone
/// in its group is never apart. The plan is returned with the flags: the modules that stay shared
/// after the merge are the live modules with `plan.stays` (a merged module has the decision of
/// its group), so the boundaries and the merge come from one plan and a forced group is judged
/// by the occurrences it has before the merge.
#[must_use]
pub fn apart_modules(
    ir: &BitIr,
    (own, class): (&[u64], &[u32]),
    digests: &sc_bit::ModuleDigests,
    (blocks, counts): (&[BModuleId], &BTreeMap<BModuleId, u64>),
    rule: ShareRule,
    forced: &[bool],
) -> (Vec<bool>, SharePlan) {
    let mut ids: BTreeMap<(u32, [u8; 32]), u32> = BTreeMap::new();
    let mut group = vec![0u32; own.len()];
    let mut size: BTreeMap<u32, u32> = BTreeMap::new();
    for m in ir.modules() {
        let c = class.get(m.index()).copied().unwrap_or(0);
        let next = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let g = *ids.entry((c, digests.content[m.index()])).or_insert(next);
        group[m.index()] = g;
        *size.entry(g).or_default() += 1;
    }
    let plan = share_plan(ir, (own, &group), (blocks, counts), rule, forced);
    let mut apart = vec![false; own.len()];
    for m in ir.modules() {
        apart[m.index()] = !plan.stays[m.index()] && size[&group[m.index()]] > 1;
    }
    (apart, plan)
}

/// For each module that is no top and has a bit in `pins`, the input bits of `pins` (by position
/// among its input bits, ascending) that every instance ties to the same constant: one entry for
/// each bit, in module and bit order. `ir` is the Bit IR after the propagation, so these are the
/// facts that the pins kept out. One scan of the instances of the modules; `ir` is not changed.
#[must_use]
pub fn port_meet_bits(
    ir: &BitIr,
    tops: &[BModuleId],
    pins: &crate::specialise::PinKeep,
) -> Vec<(BModuleId, u32)> {
    let wanted: BTreeSet<BModuleId> = pins
        .iter()
        .filter(|(m, out, _)| !out && !tops.contains(m))
        .map(|&(m, _, _)| m)
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    // Per boundary: the constant at each input pin, `None` once two instances differ or one
    // connects a signal.
    let mut ties: BTreeMap<BModuleId, Vec<Option<Lit>>> = BTreeMap::new();
    for p in ir.modules() {
        for i in ir.insts_of(p) {
            let c = ir.inst_callee(i);
            if !wanted.contains(&c) {
                continue;
            }
            let pins = ir.inst_inputs(i);
            match ties.get_mut(&c) {
                None => {
                    let first = pins
                        .iter()
                        .map(|&l| (l == Lit::TRUE || l == Lit::FALSE).then_some(l))
                        .collect();
                    ties.insert(c, first);
                }
                Some(t) => {
                    for (k, slot) in t.iter_mut().enumerate() {
                        if *slot != pins.get(k).copied() {
                            *slot = None;
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (m, t) in ties {
        for (k, slot) in t.iter().enumerate() {
            if slot.is_some() && pins.contains(&(m, false, k)) {
                out.push((m, u32::try_from(k).unwrap_or(u32::MAX)));
            }
        }
    }
    out
}

/// The name of the input bit at position `index` of module `m`, as `name[bit]`.
fn input_name(ir: &BitIr, m: BModuleId, index: u32) -> String {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|p| p.dir == BitPortDir::In)
        .nth(index as usize)
        .map_or_else(
            || format!("input {index}"),
            |p| format!("{}[{}]", ir.str(p.name), p.bit),
        )
}

/// The note `SYN0140` for each module of `bits` (see [`port_meet_bits`]): its count of input
/// bits and the names of the first of them.
#[must_use]
pub fn meet_notes(ir: &BitIr, bits: &[(BModuleId, u32)]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bits.len() {
        let m = bits[at].0;
        let end = bits[at..]
            .iter()
            .position(|(o, _)| *o != m)
            .map_or(bits.len(), |k| at + k);
        let group = &bits[at..end];
        let names: Vec<String> = group
            .iter()
            .take(NAMED)
            .map(|&(_, i)| input_name(ir, m, i))
            .collect();
        let more = group.len().saturating_sub(NAMED);
        let tail = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        out.push(Diagnostic::new(
            SYN0140,
            format!(
                "module {}: {} tied to the same constant at every occurrence, not used because a constraint names the pin: {}{tail}",
                ir.module_name(m),
                if group.len() == 1 {
                    "1 input bit is".to_owned()
                } else {
                    format!("{} input bits are", group.len())
                },
                names.join(", "),
            ),
        ));
        at = end;
    }
    out
}

/// The note `SYN0134` for a merge: the modules merged, the distinct contents and occurrences,
/// and for the definitions with most occurrences their contents and occurrences.
#[must_use]
pub fn shared_note(report: &MergeReport, hier: Option<&sc_db::HierRecord>) -> Diagnostic {
    let by_definition = report.by_definition(|n| hier.map_or(n, |h| h.definition(n)));
    let mut defs: Vec<&(String, u32, u64)> = by_definition.iter().collect();
    defs.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let listed: Vec<String> = defs
        .iter()
        .take(NAMED)
        .map(|(n, c, o)| format!("{n}: {c} contents, {o} occurrences"))
        .collect();
    let more = defs.len().saturating_sub(NAMED);
    let tail = if more > 0 {
        format!("; {more} more definitions")
    } else {
        String::new()
    };
    Diagnostic::new(
        SYN0134,
        format!(
            "{} modules merged: {} distinct contents for {} occurrences; {}{tail}",
            report.merged,
            report.contents,
            report.occurrences,
            listed.join("; "),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merged_module_that_is_no_boundary_is_syn0136() {
        let mut ir = BitIr::new();
        let a = ir.add_module("a");
        let b = ir.add_module("b");
        let e = check_merged_are_boundaries(&ir, &[], &[(b, a)]).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN0136");
        assert_eq!(
            e.message,
            "module a stands for merged modules but is not a boundary"
        );
        assert!(check_merged_are_boundaries(&ir, &[a], &[(b, a)]).is_ok());
    }

    /// A module with one gate: an `and` or an `xor` of its two inputs.
    fn gate_module(ir: &mut BitIr, name: &str, xor: bool) -> BModuleId {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let g = if xor {
            ir.xor(m, a, b, None)
        } else {
            ir.and(m, a, b, None)
        }
        .unwrap();
        ir.add_output(m, "y", 0, g).unwrap();
        m
    }

    #[test]
    fn a_content_stays_shared_when_the_gates_it_saves_reach_the_threshold() {
        let rule = ShareRule::new(10);
        // 5 gates used 3 times save 10: shared. Used twice they save 5: copied.
        assert!(rule.keeps(5, 5, 3));
        assert!(!rule.keeps(5, 5, 2));
        // One place uses it: nothing is repeated, whatever the threshold.
        assert!(!ShareRule::new(0).keeps(100, 100, 1));
        // The content counts, not the module alone: a wrapper with no gate of its own.
        assert!(rule.keeps(0, 10, 2));
        assert!(!rule.keeps(0, 9, 2));
        // The threshold 0 shares every repeated module.
        assert!(ShareRule::new(0).keeps(0, 0, 2));
    }

    /// `top` holds two `mid`, each holds two `leaf` of one gate and a gate of its own.
    fn tree() -> (BitIr, [BModuleId; 3]) {
        let mut ir = BitIr::new();
        let leaf = gate_module(&mut ir, "leaf", false);
        let mid = ir.add_module("mid");
        let in_a = ir.add_input(mid, "a", 0).unwrap();
        let in_b = ir.add_input(mid, "b", 0).unwrap();
        let (_, o1) = ir.inst(mid, leaf, "u0", &[in_a, in_b]).unwrap();
        let (_, o2) = ir.inst(mid, leaf, "u1", &[in_b, o1[0]]).unwrap();
        let xr = ir.xor(mid, o1[0], o2[0], None).unwrap();
        ir.add_output(mid, "y", 0, xr).unwrap();
        let top = ir.add_module("top");
        let inp = ir.add_input(top, "x", 0).unwrap();
        let (_, o) = ir.inst(top, mid, "m0", &[inp, inp]).unwrap();
        let (_, p) = ir.inst(top, mid, "m1", &[inp, o[0]]).unwrap();
        let both = ir.xor(top, o[0], p[0], None).unwrap();
        ir.add_output(top, "y", 0, both).unwrap();
        (ir, [leaf, mid, top])
    }

    /// The forced set copies the `leaf` (it would stay), and the `mid` stays copied: a forced
    /// child is not counted for its parent. With the fault the `leaf` counts as copied for the
    /// `mid`, which then saves 3 and stays; with the set ignored the `leaf` stays.
    #[test]
    fn a_forced_copy_never_turns_a_parent_from_copied_to_shared() {
        let (ir, [leaf, mid, top]) = tree();
        let counts = ir.occurrence_counts();
        let own = own_gates(&ir);
        let alone: Vec<u32> = (0..u32::try_from(own.len()).unwrap()).collect();
        let mut forced = vec![false; own.len()];
        forced[leaf.index()] = true;
        let plan = |rule| share_plan(&ir, (&own, &alone), (&[], &counts), rule, &forced).stays;
        let at = |s: &[bool]| [s[leaf.index()], s[mid.index()], s[top.index()]];
        assert_eq!(at(&plan(ShareRule::new(3))), [false, false, false]);
        // Only the leaf is a forced copy: the plan without the set keeps it.
        let forced_out = share_plan(
            &ir,
            (&own, &alone),
            (&[], &counts),
            ShareRule::new(3),
            &forced,
        )
        .forced;
        assert_eq!(at(&forced_out), [true, false, false]);
        let counted = plan(ShareRule::new(3).with_break(Some(RuleBreak::ForcedCounted)));
        assert_eq!(at(&counted), [false, true, false]);
        let ignored = plan(ShareRule::new(3).with_break(Some(RuleBreak::ForcedIgnored)));
        assert_eq!(at(&ignored), [true, false, false]);
        // The same at any thread count.
        let n = |k| sc_kernel::run_at(k, || plan(ShareRule::new(3))).unwrap();
        assert_eq!(n(1), n(4));
    }

    /// A name selects the modules of its definition; a block is refused and flags nothing, a
    /// name that no module has is unknown; with `refuse` off (a test-only fault) the block is
    /// flagged.
    #[test]
    fn a_forced_name_selects_its_modules_and_refuses_a_block() {
        let (ir, [leaf, mid, _top]) = tree();
        let names = |n: &[&str]| n.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let f = forced_modules(&ir, None, &names(&["leaf", "gone", "mid"]), (&[mid], true));
        assert!(f.flags[leaf.index()] && !f.flags[mid.index()]);
        assert_eq!(f.unknown, ["gone"]);
        assert_eq!(f.refused, ["mid"]);
        let g = forced_modules(&ir, None, &names(&["mid"]), (&[mid], false));
        assert!(g.flags[mid.index()] && g.refused.is_empty());
    }

    /// A child that stays shared is not duplicated by a copy, so it does not count for its
    /// parent: the `leaf` (4 uses of one gate) saves 3 and stays; the `mid` copies one gate of
    /// its own, saves 1 and goes. With the content of the boundary child counted the `mid`
    /// would save 3 and stay.
    #[test]
    fn a_boundary_child_is_not_counted_for_its_parent() {
        let (ir, [leaf, mid, top]) = tree();
        let counts = ir.occurrence_counts();
        assert_eq!(counts[&leaf], 4);
        let own = own_gates(&ir);
        let alone: Vec<u32> = (0..u32::try_from(own.len()).unwrap()).collect();
        let plan = |rule| share_plan(&ir, (&own, &alone), (&[], &counts), rule, &[]).stays;
        let stays = plan(ShareRule::new(3));
        assert_eq!(
            [stays[leaf.index()], stays[mid.index()], stays[top.index()]],
            [true, false, false]
        );
        let counted = plan(ShareRule::new(3).with_break(Some(RuleBreak::BoundaryChildrenCount)));
        assert!(counted[mid.index()]);
        // The same at any thread count.
        let at = |n| sc_kernel::run_at(n, || plan(ShareRule::new(3))).unwrap();
        assert_eq!(at(1), at(4));
    }

    /// The modules of a block definition share one class, whether they are content copies or
    /// other parameter sets of it; another definition and a module that is no block do not. A
    /// class only allows a merge: two parameter sets with different content stay two modules.
    #[test]
    fn copies_and_parameter_sets_of_a_block_share_a_class_and_different_content_does_not_merge() {
        let mut ir = BitIr::new();
        let leaf = gate_module(&mut ir, "leaf", false);
        let set = gate_module(&mut ir, "leaf_1", true);
        let copy = gate_module(&mut ir, "leaf_2", false);
        let other = gate_module(&mut ir, "other", false);
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        let rec = sc_db::HierRecord::default()
            .with_block("leaf")
            .with_origins(&[("leaf_2".to_owned(), "leaf".to_owned())])
            .with_parameter_sets(&[("leaf_1".to_owned(), "leaf".to_owned())]);
        t.set_extension(std::sync::Arc::new(rec)).unwrap();
        let _ = t.commit("record");
        let snap = db.snapshot();
        let class = merge_classes(&ir, &snap.design, &[]);
        let of = |m: BModuleId| class[m.index()];
        assert_eq!(of(leaf), of(set));
        assert_eq!(of(leaf), of(copy));
        assert_ne!(of(leaf), 0);
        assert_eq!(of(other), 0, "a module that is no block");
        // The copy has the content of the origin and merges; the set has other logic and stays.
        let report = sc_bit::merge::merge_equal(
            &mut ir,
            &sc_bit::flat::Serial,
            &sc_db::tables::DpRegionTable::default(),
            &class,
        );
        assert_eq!(report.merged, 1, "{report:?}");
        assert!(ir.modules().contains(&set) && ir.modules().contains(&leaf));
        assert!(!ir.modules().contains(&copy));
        // The report groups the sets and the copies under the definition.
        let h = snap.design.ext::<sc_db::HierRecord>(&sc_db::HIER);
        let by_definition = report.by_definition(|n| h.map_or(n, |h| h.definition(n)));
        let contents = by_definition.iter().find(|r| r.0 == "leaf").map(|r| r.1);
        assert_eq!(contents, Some(2));
    }
}
