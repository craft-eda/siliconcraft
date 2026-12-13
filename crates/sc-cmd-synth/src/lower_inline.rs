//! The inlining of the stage `lower`: with `hier.mode = flat` (the default) every instance copied into
//! the top, so that the later steps see one body; with `shared` every instance copied except
//! those of the boundaries, once for each parent content.
//!
//! The copy runs inside the transaction of the stage `lower`, on the Bit IR it has just set, so one
//! undo takes back the lowering and the copy together, and a refusal leaves the design as it was.

use std::sync::Arc;

use sc_api::diag::{Diagnostic, Severity};
use sc_bit::BitIr;
use sc_bit::flat::{PinBuffer, PinPick};
use sc_core::id::DpRegionId;
use sc_kernel::Env;
use sc_synth::codes::{SYN0001, SYN1017, SYN1018};
use sc_synth::inline::{
    Copied, arc_notes, build_flat, copy_shared, find_pins, hold_pins, inout_warnings, pin_buffer,
    pin_keep, plan_flat, reaches_boundary, single_top,
};
use sc_synth::{CopyMode, HierKnobs, MatchLib, PinKeep, Tops, applied_in, tops_in};
use sc_timing::cons::{LOOKUP_STEPS, LOOKUP_STEPS_PER_VERTEX};
use sc_word::WordIr;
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
    /// The port bits of scopes that a constraint names and the copy keeps as buffers.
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

/// Creates one region for each tag of each occurrence, so that two occurrences of one module
/// stay two regions, named by the path and the old name. Returns the first id (none without a
/// tag) and the count; the ids follow each other.
fn add_regions(
    t: &mut sc_db::Txn<'_>,
    regions: &sc_db::DpRegionTable,
    plan: &sc_bit::flat::FlatPlan<'_>,
    hwm: u32,
) -> Result<(Option<u32>, u32), Diagnostic> {
    let mut missing: Option<u32> = None;
    let mut names = Vec::with_capacity(plan.region_count() as usize);
    plan.for_each_region(|occ, old| {
        let region = if old.raw() < regions.len() {
            t.name(*regions.name.get(old.raw())).to_owned()
        } else {
            missing.get_or_insert(old.raw());
            String::new()
        };
        let path = plan.path(occ);
        names.push(sc_core::hier_name::object_parts(&path, &region).concat());
    });
    if let Some(r) = missing {
        return Err(Diagnostic::new(
            SYN0001,
            format!(
                "the result of pass stage `lower` carries the region tag {r}, which the design does not have"
            ),
        ));
    }
    // The record of an arithmetic region goes to each copy of it; the parent is the copy of the
    // parent region in the same occurrence, when it has one.
    let mut listed: Vec<(u32, DpRegionId)> = Vec::with_capacity(names.len());
    plan.for_each_region(|occ, old| listed.push((occ, old)));
    let index: std::collections::HashMap<(u32, DpRegionId), u32> = listed
        .iter()
        .enumerate()
        .map(|(i, &key)| (key, u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    let base = t.design().dp_regions.len().max(hwm);
    let mut first: Option<u32> = None;
    let mut made = 0u32;
    for (k, name) in names.iter().enumerate() {
        let (occ, old) = listed[k];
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

/// The hierarchy pins that the stored constraints name and the copy keeps (flat copy only): the
/// port bits of the occurrences, the buffer that holds each and the port bits that take no fact.
pub(super) struct BoundaryPins {
    /// The port bits, by occurrence of the tree and row of the port.
    pub picks: Vec<PinPick>,
    /// The buffer cell.
    pub buffer: PinBuffer,
    /// The port bits that take no fact of the propagation of constants.
    pub keep: PinKeep,
    /// The area of one buffer, in square microns.
    pub area_um2: f64,
}

/// Finds the pins of scopes that the stored constraints name, on the tree of the Bit IR before
/// the propagation of the constants (the plan of the copy numbers the occurrences the same way
/// before and after it). `None` when no pin query of the constraints names a port bit of a
/// scope; then the copy is the copy without pins, byte for byte. The notes and warnings of the
/// search are emitted here. With `flat` false (`hier.mode = shared`) a pin that is found is an
/// error: the shared copy keeps no pin.
///
/// # Errors
/// The refusals of the plan (`SYN1002` to `SYN1013`), `SYN1015` when the library has no usable
/// buffer, `SYN1018` for a pin that the shared copy cannot keep and `SYN1019` when the matching
/// ran over its budget.
pub(super) fn find_boundary_pins(
    env: &mut Env,
    bit: &BitIr,
    design: &sc_db::Design,
    word: &WordIr,
    flat: bool,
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
    let tops_rec = design.ext::<Tops>(&sc_synth::TOPS);
    let top = single_top(&tops_in(bit, word, tops_rec))?;
    // The shared copy keeps the instances of its boundaries: they are the stops of the plan, so
    // only the pins of the scopes that the copy dissolves are looked at.
    let (kept, stop) = if flat {
        (kept, &[][..])
    } else {
        (&[][..], kept)
    };
    let plan = plan_flat(bit, top, kept, stop, design.libs.as_deref())?;
    // The budget of one lookup of the timer, sized by the design the same way: a base and an
    // allowance for each node.
    let budget = LOOKUP_STEPS + LOOKUP_STEPS_PER_VERTEX * u64::from(bit.node_count());
    let found = find_pins(&plan, &wanted.patterns, budget)?;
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

/// What the inlining needs of the stage `lower`, besides the transaction.
pub(super) struct InlineIn<'a> {
    pub word: &'a WordIr,
    pub hier: &'a HierKnobs,
    pub libs: Option<&'a sc_db::LibSet>,
    /// The high-water mark of the region IDs, before the transaction began.
    pub hwm: u32,
    /// The hierarchy pins to keep as buffers (flat copy only).
    pub pins: Option<&'a BoundaryPins>,
}

/// Copies the instances of the Bit IR `bit` (set in `t` by the caller) into their parents as
/// `hier.mode` says, sets the copy and the record of it in `t` and reports the counts. On an
/// error `t` is left to the caller, who drops it.
///
/// # Errors
/// The refusals of the copy (`SYN1002` to `SYN1013`) and `SYN0001` when the copy fails the
/// verifier.
#[allow(
    clippy::too_many_lines,
    reason = "plan, build, verify and set in order"
)]
pub(super) fn inline_in(
    env: &mut Env,
    t: &mut sc_db::Txn<'_>,
    bit: &BitIr,
    tops_rec: &Tops,
    inp: &InlineIn<'_>,
) -> Result<Inlining, Diagnostic> {
    let InlineIn {
        word,
        hier,
        libs,
        hwm,
        pins,
    } = *inp;
    env.job.check()?;
    let before = (n32(bit.modules().len()), bit.node_count());
    let top_ids = tops_in(bit, word, Some(tops_rec));
    let top = single_top(&top_ids)?;
    let kept = applied_in(bit, word, Some(tops_rec));
    let phase = env.live.phase("inline_plan");
    // The notes and un-arced loop warnings come first: a plan that is refused for a definite loop
    // has them too, and the warnings do not depend on `run.self_check`.
    for note in arc_notes(bit, top, libs) {
        env.emit(note);
    }
    for warn in sc_bit::no_arc_loop_warnings(bit, libs) {
        env.emit(warn);
    }
    // The regions as they are in the transaction: the arithmetic regions of the lowering and
    // what the merge dissolved are in. A copy of the table, because `add_regions` needs the
    // transaction mutably while it reads the old regions (one clone for each run, sized by the
    // regions of the design).
    let regions = t.design().dp_regions.clone();
    // Flat (and shared with no boundary below the top, which copies everything): one plan for
    // the top, a boundary below it is refused. Shared with a boundary: the shared copy, one plan
    // for each parent content (the top and each boundary with an instance) in waves, the
    // instances of the boundaries stay.
    let shared = hier.mode != "flat" && reaches_boundary(bit, top, &kept);
    let (flat, copied) = if shared {
        drop(phase);
        let _build = env.live.phase("inline_build");
        copy_shared(bit, top, &kept, libs, |plan| {
            add_regions(t, &regions, plan, hwm)
        })?
    } else {
        let mut plan = plan_flat(bit, top, &kept, &[], libs)?;
        if let Some(p) = pins {
            plan = hold_pins(plan, &p.picks, p.buffer, libs)?;
        }
        drop(phase);
        let _build = env.live.phase("inline_build");
        let (first, made) = add_regions(t, &regions, &plan, hwm)?;
        let flat = build_flat(&plan, first)?;
        let copied = vec![Copied {
            parent: sc_bit::BModuleId::new(0),
            occurrences: plan.occurrences(),
            first,
            made,
        }];
        (flat, copied)
    };
    let copy_mode = if hier.mode == "flat" {
        CopyMode::Flat
    } else {
        CopyMode::Shared
    };
    if copied.is_empty() {
        // Nothing to copy: the Bit IR stays, but the record says that the copy ran, so the
        // check makes the same (empty) copy.
        t.set_extension(Arc::new(tops_rec.with_copied(CopyMode::Shared)))
            .map_err(Diagnostic::from)?;
        return Ok(Inlining {
            modules_before: before.0,
            modules_after: before.0,
            nodes_before: before.1,
            nodes_after: before.1,
            ..Inlining::default()
        });
    }
    let regions_made: u32 = copied.iter().map(|x| x.made).sum();
    let phase = env.live.phase("inline_verify");
    let bad: Vec<Diagnostic> = if sc_synth::self_check_on(&env.knobs)? {
        sc_bit::verify_with(&flat, &t.design().dp_regions, libs)
            .diags
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect()
    } else {
        Vec::new()
    };
    if !bad.is_empty() {
        let n = bad.len();
        for d in bad {
            env.emit(d);
        }
        return Err(Diagnostic::new(
            SYN0001,
            format!("the result of pass stage `lower` fails the verifier with {n} errors"),
        ));
    }
    drop(phase);
    let out = Inlining {
        inlined: true,
        occurrences: copied.iter().map(|c| c.occurrences).sum(),
        regions: regions_made,
        pins_kept: pins.map_or(0, |p| n32(p.picks.len())),
        pins_area_um2: pins.map_or(0.0, |p| p.area_um2 * f64::from(n32(p.picks.len()))),
        modules_before: before.0,
        modules_after: n32(flat.modules().len()),
        nodes_before: before.1,
        nodes_after: flat.node_count(),
    };
    let flat = Arc::new(flat);
    t.set_extension(flat.clone() as Arc<dyn sc_db::Extension>)
        .map_err(Diagnostic::from)?;
    // The record that `synth.check` and the golden side read to make the same copy.
    t.set_extension(Arc::new(tops_rec.with_copied(copy_mode)))
        .map_err(Diagnostic::from)?;
    // An arithmetic region of a copy whose boundary signals did not all come across has no
    // ports: it is dissolved with its note, never kept half.
    let mut bad_regions = Vec::new();
    for c in &copied {
        let (first, count, owner) = (c.first, c.made, c.parent);
        let Some(first) = first else { continue };
        for k in 0..count {
            let r = DpRegionId::new(first + k);
            if t.design().dp_regions.record(r).is_some() && flat.arith_ports(owner, r).is_empty() {
                bad_regions.push(r);
            }
        }
    }
    for n in t
        .dissolve_dp_regions(&bad_regions)
        .map_err(Diagnostic::from)?
    {
        env.emit(n);
    }
    Ok(out)
}
