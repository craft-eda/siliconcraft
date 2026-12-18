//! `hier.mode = shared`: the classes of the merge, the boundary set and the facts that do not
//! cross it.
//!
//! After the lowering, `sc_bit::merge::merge_equal` makes one module of each distinct content.
//! This module says what the merge may not join ([`merge_classes`]), which merged modules stay
//! shared ([`shared_boundaries`]) and what no longer crosses their ports ([`port_meet_bits`]).
//!
//! Gates are counted as the stage `lower` counts them: the `And` and `Xor` nodes of a module
//! ([`gates_of`]).
//!
//! Cost and parallelism: the gate count runs through the pool of the kernel, one task per
//! module that more than one place uses; the rest of the boundary set is one scan of the
//! modules, and so does the count of gates for the classes. [`port_meet_bits`] is one scan of
//! the instances of the boundaries (serial, edit-sized next to the work around it). The results
//! do not depend on the thread count.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::merge::MergeReport;
use sc_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeKind};

use crate::codes::{SYN0134, SYN0135, SYN0136};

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
/// - a class of its own for each other module with fewer than `min_gates` gates
///   ([`gates_of`], counted before the merge), so a small module never merges;
/// - class 0 for the rest.
///
/// So every merged group has two or more occurrences and at least `min_gates` gates, or is a
/// block: it is a boundary of [`shared_boundaries`].
#[must_use]
pub fn merge_classes(
    ir: &BitIr,
    design: &sc_db::Design,
    roots: &[BModuleId],
    min_gates: u32,
) -> Vec<u32> {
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
    let gates: Vec<u32> = sc_kernel::rows::map_range(modules.len(), |i| gates_of(ir, modules[i]));
    let is_root: BTreeSet<BModuleId> = roots.iter().copied().collect();
    let mut class = vec![0u32; len];
    let mut next = u32::try_from(keys.len()).unwrap_or(u32::MAX);
    let mut own = || {
        next = next.saturating_add(1);
        next
    };
    for (k, &m) in modules.iter().enumerate() {
        class[m.index()] = if is_root.contains(&m) {
            own()
        } else if let Some(c) = block_of(ir.module_name(m)) {
            c
        } else if gates[k] < min_gates {
            own()
        } else {
            0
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

/// The modules that stay shared: the `blocks`, each module with more than one occurrence (in
/// `counts`) and at least `min_gates` gates ([`gates_of`]), and each module with a tri-state or
/// `inout` port (the copy refuses those). Ascending, without repeats.
#[must_use]
pub fn shared_boundaries(
    ir: &BitIr,
    blocks: &[BModuleId],
    counts: &BTreeMap<BModuleId, u64>,
    min_gates: u32,
) -> Vec<BModuleId> {
    let mut out: BTreeSet<BModuleId> = blocks.iter().copied().collect();
    let mut many: Vec<BModuleId> = Vec::new();
    for m in ir.modules() {
        if has_tri(ir, m) {
            out.insert(m);
        } else if counts.get(&m).copied().unwrap_or(0) > 1 && !out.contains(&m) {
            many.push(m);
        }
    }
    let big: Vec<bool> =
        sc_kernel::rows::map_range(many.len(), |i| gates_of(ir, many[i]) >= min_gates);
    out.extend(
        many.into_iter()
            .zip(big)
            .filter(|(_, b)| *b)
            .map(|(m, _)| m),
    );
    out.into_iter().collect()
}

/// For each module of `boundaries` that is no top, the input bits (by position among its input
/// bits, ascending) that every instance of it ties to the same constant: one entry for each
/// bit, in module and bit order. `ir` is the Bit IR after the propagation with the boundaries
/// kept, so these are the facts that the boundaries did not use. One scan of the instances of
/// the boundaries; `ir` is not changed.
#[must_use]
pub fn port_meet_bits(
    ir: &BitIr,
    tops: &[BModuleId],
    boundaries: &[BModuleId],
) -> Vec<(BModuleId, u32)> {
    let wanted: BTreeSet<BModuleId> = boundaries
        .iter()
        .copied()
        .filter(|m| !tops.contains(m))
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
            if slot.is_some() {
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

/// The note `SYN0135` for each module of `bits` (see [`port_meet_bits`]): its count of input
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
            SYN0135,
            format!(
                "module {}: {} tied to the same constant at every occurrence, not used because the module is shared: {}{tail}",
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
        let class = merge_classes(&ir, &snap.design, &[], 0);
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
