//! The inlining of the stage `lower`: the commit of what the passes `inline` made and the
//! search for the hierarchy pins that the constraints name.
//!
//! The passes (`merge_modules`, `port_constants`, `inline`, `sc-synth`) run on the Bit IR
//! subject of the stage; this file adds the regions of the copy to the transaction of the
//! stage, sets the record of the copy and reports the counts, so one undo takes back the
//! lowering and the copy together.

use sc_api::diag::Diagnostic;
use sc_bit::BitIr;
use sc_core::id::DpRegionId;
use sc_kernel::Env;
use sc_synth::codes::{SYN0001, SYN1017};
use sc_synth::{BoundaryPins, InlineOut, MatchLib, PlanRegions, boundary_pins};
use sc_timing::cons::{LOOKUP_STEPS, LOOKUP_STEPS_PER_VERTEX};
use schemars::JsonSchema;
use serde::Serialize;

/// What the stage `lower` reports about the inlining.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct Inlining {
    /// Whether the Bit IR was replaced by its copy (`hier.mode = flat`: one module; `shared`: the
    /// top and the boundaries that had an instance to copy).
    pub inlined: bool,
    /// The occurrences of modules copied, the top included; 0 when nothing was copied. Each is
    /// one origin of the flat body.
    pub occurrences: u64,
    /// The datapath regions the copy created: one for each region tag of each occurrence.
    pub regions: u32,
    /// The buffers on hierarchy pins in the result: one for each port bit a constraint names, at
    /// each place its content stands.
    pub pins_kept: u32,
    /// The area of those buffers, in square microns.
    pub pins_area_um2: f64,
    /// The modules of the Bit IR before the copy.
    pub modules_before: u32,
    /// The modules of the Bit IR after the copy.
    pub modules_after: u32,
    /// The nodes of the Bit IR before the copy.
    pub nodes_before: u32,
    /// The nodes of the Bit IR after the copy.
    pub nodes_after: u32,
}

fn n32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Creates one region for each tag of each occurrence of one plan, so that two occurrences of
/// one module stay two regions, named by the path and the old name. Returns the first id (none
/// without a tag) and the count; the ids follow each other.
fn add_regions(
    t: &mut sc_db::Txn<'_>,
    regions: &sc_db::DpRegionTable,
    plan: &PlanRegions,
    hwm: u32,
) -> Result<(Option<u32>, u32), Diagnostic> {
    let mut names = Vec::with_capacity(plan.rows.len());
    for (_, old, path) in &plan.rows {
        if old.raw() >= regions.len() {
            return Err(Diagnostic::new(
                SYN0001,
                format!(
                    "the result of pass stage `lower` carries the region tag {}, which the design does not have",
                    old.raw()
                ),
            ));
        }
        let region = t.name(*regions.name.get(old.raw())).to_owned();
        names.push(sc_core::hier_name::object_parts(path, &region).concat());
    }
    // The record of an arithmetic region goes to each copy of it; the parent is the copy of the
    // parent region in the same occurrence, when it has one.
    let index: std::collections::HashMap<(u32, DpRegionId), u32> = plan
        .rows
        .iter()
        .enumerate()
        .map(|(i, (occ, old, _))| ((*occ, *old), u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    let base = t.design().dp_regions.len().max(hwm);
    let mut first: Option<u32> = None;
    let mut made = 0u32;
    for (k, name) in names.iter().enumerate() {
        let (occ, old, _) = plan.rows[k];
        let id = match regions.record(old) {
            Some(rec) => {
                let parent = rec.parent.and_then(|p| index.get(&(occ, p)).copied());
                // The new ids follow each other from the first one, so the parent is known.
                let parent_id = parent.map(|i| DpRegionId::new(base + i));
                t.add_dp_region_with(
                    name,
                    sc_db::ArithRecord {
                        parent: parent_id,
                        ..*rec
                    },
                )
            }
            None => t.add_dp_region(name),
        };
        // The addends go with the record to the copy; the roles name them.
        let addends = regions.addends(old);
        if !addends.is_empty()
            && let Err(e) = t.set_dp_addends(id, addends.to_vec())
        {
            return Err(Diagnostic::from(e));
        }
        if *first.get_or_insert(id.raw()) + made != id.raw() {
            return Err(Diagnostic::new(
                SYN0001,
                "the result of pass lower has regions that do not follow each other",
            ));
        }
        made += 1;
    }
    Ok((first, made))
}

/// Finds the pins of scopes that the stored constraints name, on the tree of the Bit IR before
/// the propagation of the constants. `None` when no pin query of the constraints names a port
/// bit of a scope; then the copy is the copy without pins, byte for byte. The notes of the
/// search are emitted here (the warnings and errors are those of
/// [`sc_synth::boundary_pins`]).
///
/// # Errors
/// As [`sc_synth::boundary_pins`], and `SYN1002` for a design with no single top.
pub(super) fn find_boundary_pins(
    env: &mut Env,
    bit: &BitIr,
    tops: &[sc_bit::BModuleId],
    design: &sc_db::Design,
    kept: &[sc_bit::BModuleId],
    lib: &MatchLib,
) -> Result<Option<BoundaryPins>, Diagnostic> {
    let wanted = sc_timing::cons::pin_patterns(&design.constraints);
    if wanted.skipped > 0 {
        env.emit(Diagnostic::new(
            SYN1017,
            format!(
                "{} pin {} of the constraints {} a shape (-regexp, -filter, -of_objects) that cannot name a pin of a dissolved scope",
                wanted.skipped,
                if wanted.skipped == 1 { "query" } else { "queries" },
                if wanted.skipped == 1 { "has" } else { "have" },
            ),
        ));
    }
    if wanted.patterns.is_empty() {
        return Ok(None);
    }
    let _phase = env.live.phase("pins");
    let top = sc_synth::inline::single_top(tops)?;
    // The budget of one lookup of the timer, sized by the design the same way: a base and an
    // allowance for each node.
    let budget = LOOKUP_STEPS + LOOKUP_STEPS_PER_VERTEX * u64::from(bit.node_count());
    boundary_pins(
        env,
        bit,
        top,
        design.libs.as_deref(),
        &wanted.patterns,
        kept,
        lib,
        budget,
    )
}

/// The port bits of the instances of the boundaries `kept` that a constraint names: they take no
/// fact of the ports (no buffer is made, the instances stay). A bit named at any occurrence is
/// kept for the whole module.
///
/// # Errors
/// `SYN1002` for a design with no single top (only when a constraint names a pin) and `SYN1019`
/// when the matching ran over its budget.
pub(super) fn find_surviving_pins(
    bit: &BitIr,
    tops: &[sc_bit::BModuleId],
    design: &sc_db::Design,
    kept: &[sc_bit::BModuleId],
) -> Result<sc_synth::PinKeep, Diagnostic> {
    let wanted = sc_timing::cons::pin_patterns(&design.constraints);
    if wanted.patterns.is_empty() || kept.is_empty() {
        return Ok(sc_synth::PinKeep::new());
    }
    let top = sc_synth::inline::single_top(tops)?;
    let budget = LOOKUP_STEPS + LOOKUP_STEPS_PER_VERTEX * u64::from(bit.node_count());
    sc_synth::inline::surviving_pin_keep(bit, top, kept, &wanted.patterns, budget)
}

/// Adds the regions of the copy that `out` lists to `t` (after the regions of the lowering and
/// the merge are in it), then sets what the copy made: the regions whose boundary signals did
/// not all come across are dissolved with their note, never kept half. `ir` is the Bit IR after
/// the copy, `pins` the pins that it keeps. Returns the counts and the notes.
///
/// # Errors
/// `SYN0001` for a region tag that the design does not have or regions that do not follow each
/// other.
pub(super) fn add_copy_regions(
    t: &mut sc_db::Txn<'_>,
    out: &InlineOut,
    hwm: u32,
) -> Result<u32, Diagnostic> {
    if out.copied.is_empty() {
        return Ok(0);
    }
    // The regions as they are in the transaction: the arithmetic regions of the lowering are
    // in. A copy of the table, because `add_regions` needs the transaction mutably while it
    // reads the old regions (one clone for each run, sized by the regions of the design).
    let regions = t.design().dp_regions.clone();
    let mut regions_made = 0u32;
    for (c, plan) in out.copied.iter().zip(&out.plans) {
        let (first, made) = add_regions(t, &regions, plan, hwm)?;
        if first != c.first || made != c.made {
            return Err(Diagnostic::new(
                SYN0001,
                "the regions of the copy do not follow the numbering that the pass `inline` gave them",
            ));
        }
        regions_made += made;
    }
    Ok(regions_made)
}

/// Sets what the copy made after the Bit IR `ir` is in the transaction: the counts, and the
/// regions whose boundary signals did not all come across are dissolved with their note, never
/// kept half (the dissolve clears their tags in the Bit IR of the transaction).
///
/// # Errors
/// The refusal of the dissolve.
pub(super) fn finish_inline(
    t: &mut sc_db::Txn<'_>,
    ir: &BitIr,
    out: &InlineOut,
    regions_made: u32,
    pins: Option<&BoundaryPins>,
) -> Result<(Inlining, Vec<Diagnostic>), Diagnostic> {
    let before = (out.modules_before, out.nodes_before);
    if out.copied.is_empty() {
        return Ok((
            Inlining {
                modules_before: before.0,
                modules_after: before.0,
                nodes_before: before.1,
                nodes_after: before.1,
                ..Inlining::default()
            },
            Vec::new(),
        ));
    }
    let report = Inlining {
        inlined: true,
        occurrences: out.copied.iter().map(|c| c.occurrences).sum(),
        regions: regions_made,
        pins_kept: pins.map_or(0, |p| n32(p.buffers())),
        pins_area_um2: pins.map_or(0.0, |p| p.area_um2 * f64::from(n32(p.buffers()))),
        modules_before: before.0,
        modules_after: n32(ir.modules().len()),
        nodes_before: before.1,
        nodes_after: ir.node_count(),
    };
    // An arithmetic region of a copy whose boundary signals did not all come across has no
    // ports: it is dissolved with its note, never kept half.
    let mut bad_regions = Vec::new();
    for c in &out.copied {
        let (first, count, owner) = (c.first, c.made, c.parent);
        let Some(first) = first else { continue };
        for k in 0..count {
            let r = DpRegionId::new(first + k);
            if t.design().dp_regions.record(r).is_some() && ir.arith_ports(owner, r).is_empty() {
                bad_regions.push(r);
            }
        }
    }
    let notes = t
        .dissolve_dp_regions(&bad_regions)
        .map_err(Diagnostic::from)?;
    Ok((report, notes))
}
