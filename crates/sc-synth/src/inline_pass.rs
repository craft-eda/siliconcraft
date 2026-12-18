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
use sc_bit::flat::{FlatPlan, PinBuffer, PinPick};
use sc_bit::{BModuleId, BitIr};
use sc_core::id::DpRegionId;
use sc_db::LibSet;
use sc_kernel::Env;
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::codes::SYN1018;
use crate::dce::BitSubject;
use crate::inline::{
    Copied, PinFault, PinHold, arc_notes, build_flat, copy_shared, find_pins, inout_warnings,
    pin_buffer, pin_keep, plan_flat, reaches_boundary, single_top,
};
use crate::matchlib::MatchLib;
use crate::specialise::PinKeep;

/// The hierarchy pins that the stored constraints name and the copy keeps (flat copy only): the
/// port bits of the occurrences, the buffer that holds each and the port bits that take no fact.
#[derive(Clone, Debug)]
pub struct BoundaryPins {
    /// The port bits, by occurrence of the tree and row of the port.
    pub picks: Vec<PinPick>,
    /// The buffer cell.
    pub buffer: PinBuffer,
    /// The port bits that take no fact of the propagation of constants.
    pub keep: PinKeep,
    /// The area of one buffer, in square microns.
    pub area_um2: f64,
}

/// Finds the pins of scopes that `patterns` name, on the tree of `ir` below `top` before the
/// propagation of the constants (the plan of the copy numbers the occurrences the same way
/// before and after it). `None` when no pattern names a port bit of a scope; then the copy is
/// the copy without pins, byte for byte. The warnings of the search are emitted here. With
/// `flat` false (`hier.mode = shared`) a pin that is found is an error: the shared copy keeps
/// no pin.
///
/// # Errors
/// The refusals of the plan (`SYN1002` to `SYN1013`), `SYN1015` when the library has no usable
/// buffer, `SYN1018` for a pin that the shared copy cannot keep and `SYN1019` when the matching
/// ran over `budget` glob steps.
#[allow(
    clippy::too_many_arguments,
    reason = "the environment, the Bit IR, its top and libraries, the patterns, the mode and the budget of one search"
)]
pub fn boundary_pins(
    env: &mut Env,
    ir: &BitIr,
    top: BModuleId,
    libs: Option<&LibSet>,
    patterns: &[String],
    flat: bool,
    kept: &[BModuleId],
    lib: &MatchLib,
    budget: u64,
) -> Result<Option<BoundaryPins>, Diagnostic> {
    // The shared copy keeps the instances of its boundaries: they are the stops of the plan, so
    // only the pins of the scopes that the copy dissolves are looked at.
    let plan = plan_flat(ir, top, kept, libs)?;
    let found = find_pins(&plan, patterns, budget)?;
    for w in inout_warnings(&plan, &found) {
        env.emit(w);
    }
    if found.picks.is_empty() {
        return Ok(None);
    }
    if !flat {
        return Err(Diagnostic::new(
            SYN1018,
            format!(
                "hier.mode = shared keeps no hierarchy pin, and the constraints name {} pin{}, the first is {}",
                found.picks.len(),
                if found.picks.len() == 1 { "" } else { "s" },
                plan.pin_label(&found.picks[0])
            ),
        ));
    }
    let (buffer, area_um2) = pin_buffer(lib)?;
    let keep = pin_keep(&plan, &found.picks);
    Ok(Some(BoundaryPins {
        picks: found.picks,
        buffer,
        keep,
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
    /// The hierarchy pins to keep as buffers (flat copy only).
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
        "SYN1011", "SYN1012", "SYN1013", "SYN1014", "SYN1015", "SYN1016", "SYN1019",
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
        let hold = pins.map(|p| PinHold {
            picks: &p.picks,
            buffer: p.buffer,
            wrong_side: self.fault == Some(PinFault::BufferOnTheWrongSide),
        });
        let (mut flat, copied) = if reaches {
            // With a boundary below the top (a block, or a shared content) the copy keeps its
            // instances. The flat policy puts the buffers of the hierarchy pins into the plan
            // of the top; the shared policy has none (`SYN1018`).
            drop(phase);
            let _build = env.live.phase("inline_build");
            copy_shared(source, top, &kept, libs, hold.as_ref(), &mut take)?
        } else {
            let mut plan = plan_flat(source, top, &[], libs)?;
            if let Some(h) = &hold {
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
