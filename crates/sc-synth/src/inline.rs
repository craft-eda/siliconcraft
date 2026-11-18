//! The inline of flat synthesis (`hier.mode = flat`): the design as one body.
//!
//! [`plan_flat`] and [`build_flat`] are `sc_bit::flat::FlatPlan` behind the refusals of the step:
//! a kept module below the top ([`SYN1003`]) and, as a code of its own, each case that the copy
//! refuses ([`FlatRefusal`]). [`inline_flat`] is both in one call, with no region tags. The
//! copy runs on the pool of the kernel ([`KernelPar`]); its result does not depend on the number
//! of threads. `synth.inline` and `synth.check` (which inlines the golden Bit IR) use the same
//! copy, so both sides of the check are the same function.
//!
//! The copy is parallel by block of rows, and carries the origin (the occurrence) and, when the
//! caller gives the first id of the regions it created, the region tags; see `sc_bit::flat`
//! for the layout, the memory bound and the parts that are not parallel.

use std::collections::BTreeSet;

use sc_api::diag::{Code, Diagnostic};
use sc_bit::flat::{FlatError, FlatPlan, FlatRefusal, FlatStats, Par};
use sc_bit::{BModuleId, BitIr};
use sc_db::LibSet;

/// The parallel map of the flat copy: the one of the kernel, on the pool the caller runs in.
#[derive(Copy, Clone, Debug, Default)]
pub struct KernelPar;

impl Par for KernelPar {
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R> {
        sc_kernel::rows::map_range(n, f)
    }
}

use crate::codes::{
    SYN1002, SYN1003, SYN1004, SYN1005, SYN1006, SYN1007, SYN1008, SYN1009, SYN1011, SYN1012,
    SYN1013,
};

/// The code of a refusal of the copy.
#[must_use]
pub fn refusal_code(r: FlatRefusal) -> Code {
    match r {
        FlatRefusal::TriState => SYN1004,
        FlatRefusal::PortCount => SYN1005,
        FlatRefusal::Unbound => SYN1006,
        FlatRefusal::Name => SYN1007,
        FlatRefusal::NoOutputs => SYN1008,
        FlatRefusal::Loop => SYN1009,
        FlatRefusal::Wire => SYN1011,
        FlatRefusal::Segment => SYN1013,
    }
}

/// The one module of `tops` to inline into.
///
/// # Errors
/// `SYN1002` unless `tops` has exactly one module.
pub fn single_top(tops: &[BModuleId]) -> Result<BModuleId, Diagnostic> {
    match tops {
        [t] => Ok(*t),
        _ => Err(Diagnostic::new(
            SYN1002,
            format!(
                "the design has {} top modules, inlining needs exactly one",
                tops.len()
            ),
        )),
    }
}

/// The modules instantiated, at any depth, below `top`.
fn below(ir: &BitIr, top: BModuleId) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![top];
    while let Some(m) = stack.pop() {
        for i in ir.insts_of(m) {
            let c = ir.inst_callee(i);
            if seen.insert(c.raw()) {
                stack.push(c);
            }
        }
    }
    seen
}

fn diag(e: FlatError) -> Diagnostic {
    match e {
        FlatError::Refused(kind, message) => Diagnostic::new(refusal_code(kind), message),
        FlatError::Build(d) => d,
    }
}

/// The layout and checks of the copy of `top` of `ir`.
///
/// `kept` are the keep boundaries (`applied_in`); one that is instantiated below `top` is
/// refused, because the copy cannot leave it as an instance. A kept top is copied as any top.
/// `libs` gives the combinational arcs of the fixed cells to every loop check of the copy (an
/// output reads the inputs that have an arc to it; without data it reads every input, see
/// [`arc_notes`]).
///
/// # Errors
/// `SYN1003` for a kept module below the top; `SYN1004` to `SYN1009` for what the copy refuses;
/// the diagnostic of a builder (for example `BIT0002`, the node limit) as it is.
pub fn plan_flat<'a>(
    ir: &'a BitIr,
    top: BModuleId,
    kept: &[BModuleId],
    libs: Option<&LibSet>,
) -> Result<FlatPlan<'a>, Diagnostic> {
    let tree = below(ir, top);
    for &k in kept {
        if tree.contains(&k.raw()) {
            return Err(Diagnostic::new(
                SYN1003,
                format!(
                    "the module {} is a keep boundary and is instantiated below the top {}",
                    ir.module_name(k),
                    ir.module_name(top)
                ),
            ));
        }
    }
    FlatPlan::new_with(ir, top, &KernelPar, libs).map_err(diag)
}

/// One note `SYN1012` for each library cell of the fixed cells in the tree of `top` that has an
/// output the loop checks of the copy take as reading every input, in library cell order, with
/// the reasons. It looks at the tree, not at a plan, so a refused plan has its notes too.
#[must_use]
pub fn arc_notes(ir: &BitIr, top: BModuleId, libs: Option<&LibSet>) -> Vec<Diagnostic> {
    sc_bit::flat::cells_without_arcs(ir, top, libs)
        .into_iter()
        .map(|(id, n, whys)| {
            let what = match libs {
                Some(l) if id.raw() < l.cell_count() => format!("`{}`", l.master(id).name),
                _ => format!("#{}", id.raw()),
            };
            let why: Vec<&str> = whys.iter().map(|w| w.reason()).collect();
            Diagnostic::new(
                SYN1012,
                format!(
                    "the library cell {what} of a fixed cell has outputs that read every input in the loop checks: {} (fixed cells of it in the modules of the tree: {n})",
                    why.join("; ")
                ),
            )
        })
        .collect()
}

/// The flat body of a plan, with the region tags carried as the regions from `region_base` on,
/// or with none.
///
/// # Errors
/// As [`plan_flat`], for what only the rows show.
pub fn build_flat(plan: &FlatPlan<'_>, region_base: Option<u32>) -> Result<BitIr, Diagnostic> {
    plan.build(&KernelPar, region_base).map_err(diag)
}

/// The module `top` of `ir` with every instance copied into it, as a value of one module, with
/// the origins and no region tags.
///
/// # Errors
/// As [`plan_flat`].
pub fn inline_flat(
    ir: &BitIr,
    top: BModuleId,
    kept: &[BModuleId],
) -> Result<(BitIr, FlatStats), Diagnostic> {
    let plan = plan_flat(ir, top, kept, None)?;
    let flat = build_flat(&plan, None)?;
    Ok((
        flat,
        FlatStats {
            occurrences: plan.occurrences(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::diag::Severity;

    #[test]
    fn each_refusal_has_its_own_error_code() {
        let all = [
            (FlatRefusal::TriState, "SYN1004"),
            (FlatRefusal::PortCount, "SYN1005"),
            (FlatRefusal::Unbound, "SYN1006"),
            (FlatRefusal::Name, "SYN1007"),
            (FlatRefusal::NoOutputs, "SYN1008"),
            (FlatRefusal::Loop, "SYN1009"),
            (FlatRefusal::Wire, "SYN1011"),
            (FlatRefusal::Segment, "SYN1013"),
        ];
        for (r, code) in all {
            let c = refusal_code(r);
            assert_eq!(c.as_str(), code, "{r:?}");
            assert_eq!(Diagnostic::new(c, "x").severity(), Severity::Error);
        }
    }

    #[test]
    fn a_fixed_cell_with_no_library_data_is_a_note_with_its_count() {
        let mut ir = BitIr::new();
        let top = ir.add_module("top");
        let a = ir.add_input(top, "a", 0).unwrap();
        let cell = sc_core::id::LibCellId::new(7);
        let (_, q) = ir
            .fixed_cell(top, cell, "f", &[(0, a)], &[1], None)
            .unwrap();
        ir.add_output(top, "y", 0, q[0]).unwrap();
        let notes = arc_notes(&ir, top, None);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].code().as_str(), "SYN1012");
        assert_eq!(notes[0].severity(), Severity::Note);
        assert_eq!(
            notes[0].message,
            "the library cell #7 of a fixed cell has outputs that read every input in the loop checks: the library set has no data for the cell (fixed cells of it in the modules of the tree: 1)"
        );
    }

    #[test]
    fn a_kept_module_below_the_top_is_named() {
        let mut ir = BitIr::new();
        let leaf = ir.add_module("leaf");
        let a = ir.add_input(leaf, "a", 0).unwrap();
        ir.add_output(leaf, "y", 0, a).unwrap();
        let top = ir.add_module("top");
        let x = ir.add_input(top, "x", 0).unwrap();
        let (_, o) = ir.inst(top, leaf, "u", &[x]).unwrap();
        ir.add_output(top, "y", 0, o[0]).unwrap();
        assert!(inline_flat(&ir, top, &[]).is_ok());
        // A kept top is copied as any top.
        assert!(inline_flat(&ir, top, &[top]).is_ok());
        let e = inline_flat(&ir, top, &[leaf]).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1003");
        assert!(
            e.message.contains("leaf") && e.message.contains("top"),
            "{}",
            e.message
        );
    }
}
