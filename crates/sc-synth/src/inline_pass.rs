//! The pass `inline` of the stage `lower`: the instances copied into their parents.
//!
//! [`Inline`] reads the scope plan from its fields and its [`BitSubject`]: `shared` says whether
//! the instances of the boundaries in [`BitSubject::kept`] stay (`hier.mode = shared`) or every
//! instance is copied (`flat`), `tops` has the one top, and [`BoundaryPins`] says which port
//! bits of the scopes a constraint names and keep as buffers. The copy is `sc_bit::flat` (parallel
//! by block of rows, the same at any thread count); the pass adds no region itself, because
//! the regions of the copy are rows of the design that a transaction makes: it numbers them
//! from the end of [`BitSubject::regions`], in the order of the plans, and lists in
//! [`InlineOut::plans`] the (occurrence, old region, path) of each, for the caller to add as
//! regions of the same ids in its transaction.
//!
//! Its check is [`crate::inline_check::InlineRefinement`]: a hierarchical simulation against
//! the copy on the cut points.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_bit::flat::{FlatPlan, PinBuffer};
use sc_bit::{BModuleId, BitIr};
use sc_core::id::DpRegionId;
use sc_db::LibSet;
use sc_kernel::Env;
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::dce::BitSubject;
use crate::inline::{
    Copied, ParentPins, PinFault, PinHold, arc_notes, build_flat, copy_shared, find_shared_pins,
    pin_buffer, plan_flat, reaches_boundary, single_top,
};
use crate::matchlib::MatchLib;
use crate::specialise::PinKeep;

/// The hierarchy pins that the stored constraints name and the copy keeps: for each parent
/// content of the copy the port bits that hold a buffer, the buffer that holds each and the port
/// bits that take no fact.
#[derive(Clone, Debug)]
pub struct BoundaryPins {
    /// The parents that hold buffers, with their port bits (by occurrence of the plan of the
    /// parent and row of the port), in module order.
    pub parents: Vec<ParentPins>,
    /// The buffer cell.
    pub buffer: PinBuffer,
    /// The port bits that take no fact of the propagation of constants.
    pub keep: PinKeep,
    /// The area of one buffer, in square microns.
    pub area_um2: f64,
}

impl BoundaryPins {
    /// The buffers the copy makes in the netlist: each port bit of a parent that stands at
    /// several places has one buffer for each of them once the shared content is expanded.
    #[must_use]
    pub fn buffers(&self) -> usize {
        self.parents
            .iter()
            .map(|p| {
                p.picks
                    .len()
                    .saturating_mul(usize::try_from(p.copies).unwrap_or(usize::MAX))
            })
            .fold(0, usize::saturating_add)
    }
}

/// Finds the pins of scopes that `patterns` name, on the tree of `ir` below `top` before the
/// propagation of the constants (the plan of the copy numbers the occurrences the same way
/// before and after it). `None` when no pattern names a port bit of a scope the copy dissolves;
/// then the copy is the copy without pins, byte for byte. The warnings of the search are emitted
/// here. The instances of the boundaries `kept` stay, so only the pins of the scopes that the
/// copy dissolves are looked at: in the top, and in the content of each boundary
/// ([`crate::inline::find_shared_pins`]).
///
/// # Errors
/// The refusals of the plan (`SYN1002` to `SYN1013`), `SYN1015` when the library has no usable
/// buffer and `SYN1019` when the matching ran over `budget` glob steps.
#[allow(
    clippy::too_many_arguments,
    reason = "the environment, the Bit IR, its top and libraries, the patterns, the boundaries and the budget of one search"
)]
pub fn boundary_pins(
    env: &mut Env,
    ir: &BitIr,
    top: BModuleId,
    libs: Option<&LibSet>,
    patterns: &[String],
    kept: &[BModuleId],
    lib: &MatchLib,
    budget: u64,
) -> Result<Option<BoundaryPins>, Diagnostic> {
    let found = find_shared_pins(ir, top, kept, libs, patterns, budget)?;
    for w in found.inouts {
        env.emit(w);
    }
    if found.parents.is_empty() {
        return Ok(None);
    }
    let (buffer, area_um2) = pin_buffer(lib)?;
    Ok(Some(BoundaryPins {
        parents: found.parents,
        buffer,
        keep: found.keep,
        area_um2,
    }))
}

/// The regions of the copy of one plan, in the order of their ids: the occurrence, the region
/// of the callee that the new region copies, and the path of the occurrence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanRegions {
    /// One row for each region, in ID order.
    pub rows: Vec<(u32, DpRegionId, String)>,
}

/// What the last run of [`Inline`] made besides the Bit IR.
#[derive(Clone, Debug, Default)]
pub struct InlineOut {
    /// The parents whose body was replaced, in order; empty when there was nothing to copy.
    pub copied: Vec<Copied>,
    /// The regions of each entry of `copied`, in the same order.
    pub plans: Vec<PlanRegions>,
    /// The modules before the copy.
    pub modules_before: u32,
    /// The nodes before the copy.
    pub nodes_before: u32,
}

/// The copy of the instances into their parents.
#[derive(Default)]
pub struct Inline {
    /// The hierarchy pins to keep as buffers.
    pub pins: Option<Arc<BoundaryPins>>,
    /// A fault for the tests; `None` in every flow.
    pub fault: Option<PinFault>,
    /// What the last run made.
    pub out: InlineOut,
}

impl Inline {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "inline",
        "Copy the instances into their parents, keeping a buffer on each hierarchy pin that a constraint names",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&["run.self_check", "synth", "hier"])
    .with_codes(&[
        "SYN1002", "SYN1004", "SYN1005", "SYN1006", "SYN1007", "SYN1008", "SYN1009",
        "SYN1011", "SYN1012", "SYN1013", "SYN1014", "SYN1015", "SYN1016", "SYN1019", "SYN1020",
    ])
    .with_phases(&[
        "inline_plan",
        "inline_build",
        "inline_check_sides",
        "inline_check_hash",
        "inline_check_cones",
    ])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

/// A copy of `ir` whose first instance with two different inputs has them the other way round.
fn swap_first_inputs(ir: &BitIr) -> Result<BitIr, Diagnostic> {
    let mut out = ir.clone();
    for m in ir.modules() {
        for i in ir.insts_of(m) {
            let ins = ir.inst_inputs(i);
            if ins.len() >= 2 && ins[0] != ins[1] {
                out.set_inst_input(i, 0, ins[1])?;
                out.set_inst_input(i, 1, ins[0])?;
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// The buffers to put into the plan of each parent that holds some.
fn holds_of(pins: Option<&BoundaryPins>, fault: Option<PinFault>) -> Vec<(BModuleId, PinHold<'_>)> {
    pins.map(|p| {
        p.parents
            .iter()
            .map(|q| {
                (
                    q.module,
                    PinHold {
                        picks: &q.picks,
                        buffer: p.buffer,
                        wrong_side: fault == Some(PinFault::BufferOnTheWrongSide),
                    },
                )
            })
            .collect()
    })
    .unwrap_or_default()
}

impl Pass<BitSubject> for Inline {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        env.job.check()?;
        self.out = InlineOut {
            modules_before: u32::try_from(subject.ir.modules().len()).unwrap_or(u32::MAX),
            nodes_before: subject.ir.node_count(),
            ..InlineOut::default()
        };
        let top = single_top(&subject.tops)?;
        let kept = subject.kept.clone();
        let libs_set = subject.libs.clone();
        let libs = libs_set.as_deref();
        let phase = env.live.phase("inline_plan");
        // The notes and un-arced loop warnings come first: a plan that is refused for a definite
        // loop has them too, and the warnings do not depend on `run.self_check`.
        for note in arc_notes(&subject.ir, top, libs) {
            env.emit(note);
        }
        for warn in sc_bit::no_arc_loop_warnings(&subject.ir, libs) {
            env.emit(warn);
        }
        let base = subject.regions.len();
        let mut plans: Vec<PlanRegions> = Vec::new();
        let mut cursor = 0u32;
        let mut take = |plan: &FlatPlan<'_>| -> Result<(Option<u32>, u32), Diagnostic> {
            let mut rows = Vec::with_capacity(plan.region_count() as usize);
            plan.for_each_region(|occ, old| rows.push((occ, old, plan.path(occ))));
            let made = u32::try_from(rows.len()).unwrap_or(u32::MAX);
            let first = (made > 0).then_some(base + cursor);
            cursor += made;
            plans.push(PlanRegions { rows });
            Ok((first, made))
        };
        // The fault of a wrong binding is made on a copy of the input, so the copy of the plan
        // binds the wrong literal.
        let wrong = if self.fault == Some(PinFault::PortBoundWrong) {
            Some(swap_first_inputs(&subject.ir)?)
        } else {
            None
        };
        let source = wrong.as_ref().unwrap_or(&subject.ir);
        let reaches = reaches_boundary(source, top, &kept);
        let pins = self
            .pins
            .as_deref()
            .filter(|_| self.fault != Some(PinFault::BufferNotMade));
        let mut holds = holds_of(pins, self.fault);
        if self.fault == Some(PinFault::HoldsOnlyAtTop) {
            holds.retain(|(m, _)| *m == top);
        }
        let (mut flat, copied) = if reaches {
            // With a boundary below the top (a block, or a shared content) the copy keeps its
            // instances. The buffers of the hierarchy pins go into the plan of the parent whose
            // content has the scope.
            drop(phase);
            let _build = env.live.phase("inline_build");
            copy_shared(source, top, &kept, libs, &holds, &mut take)?
        } else {
            let mut plan = plan_flat(source, top, &[], libs)?;
            if let Some((_, h)) = holds.iter().find(|(m, _)| *m == top) {
                plan = h.apply(plan, libs)?;
            }
            drop(phase);
            let _build = env.live.phase("inline_build");
            let (first, made) = take(&plan)?;
            let flat = build_flat(&plan, first)?;
            let copied = vec![Copied {
                parent: BModuleId::new(0),
                occurrences: plan.occurrences(),
                first,
                made,
            }];
            (flat, copied)
        };
        if copied.is_empty() {
            // Nothing to copy: the Bit IR stays.
            return Ok(());
        }
        match self.fault {
            Some(PinFault::OriginNotCarried) => {
                for i in 0..flat.node_count() {
                    let n = sc_bit::NodeId::new(i);
                    if flat.is_alive(n) {
                        flat.set_node_origin(n, 0)?;
                    }
                }
            }
            Some(PinFault::TagDropped) => {
                for c in &copied {
                    for k in 0..c.made {
                        if let Some(first) = c.first {
                            flat.clear_dp_region(DpRegionId::new(first + k));
                        }
                    }
                }
            }
            _ => {}
        }
        subject.ir = flat;
        subject.regions = subject.regions.extended_to(base + cursor);
        self.out.copied = copied;
        self.out.plans = plans;
        Ok(())
    }
}
