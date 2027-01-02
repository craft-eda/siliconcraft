//! The clock roots of the constraints for the trace of `clock_gating`.
//!
//! [`constraint_roots`] is the one function that turns the clock definitions of every mode of the
//! constraints into the nodes that end the trace: the objects of `create_clock` and the targets
//! of `create_generated_clock` (never `-source`), found by the lookup of the timer
//! (`sc_timing::cons::clock_sources`, one definition) through the object index of the flat Bit
//! IR (`BitObjects`). The stage and the pass test host call it. What the Bit IR cannot resolve is
//! a note with its sources, never a silent gap.
//!
//! Cost: one `BitObjects` for all modes (parallel, see its module), then one serial walk over the
//! commands of each mode (the lookup memoises, its budget is `lookup_budget`); the number of
//! roots follows the clock definitions, not the design.

use std::collections::BTreeMap;

use craft_api::diag::{Diagnostic, Location};
use craft_bit::{BModuleId, BitIr, Lit, NodeId};
use craft_db::LibSet;
use craft_db::constraints::{Cmd, Constraints};
use sc_timing::cons::{ClockSources, IssueKind, clock_sources};
use sc_timing::delay::PackedLib;
use sc_timing::source::{ObjRef, SrcPin};

use super::ClockGateFault;
use crate::bit_objects::{BitObjects, IndexTestSwitch};
use crate::codes::{SYN1232, SYN1233, SYN1234, SYN1235, SYN1236, SYN1237, SYN1238};
use sc_timing::codes::INVARIANT;
use sc_timing::source::QueryKind;

/// What [`constraint_roots`] reads.
pub struct RootsIn<'a> {
    /// The Bit IR.
    pub ir: &'a BitIr,
    /// Its top module (the flat body).
    pub top: BModuleId,
    /// The libraries, for the pins of the fixed cells.
    pub libs: &'a LibSet,
    /// The packed libraries of the lookup.
    pub packed: &'a PackedLib,
    /// The constraints of the design.
    pub cons: &'a Constraints,
    /// The number of constraint files that the stage `lower` saw (`Tops::pin_files`).
    pub pin_files: Option<u32>,
    /// The glob steps of the lookup of one mode (`sc_timing::cons::lookup_budget`).
    pub budget: u64,
}

/// The roots and the notes of the sources that give none.
#[derive(Debug, Default)]
pub struct ConstraintRoots {
    /// The root nodes, ascending and once each.
    pub roots: Vec<NodeId>,
    /// The notes, in mode order and then code order.
    pub notes: Vec<Diagnostic>,
}

/// Whether `cons` defines a clock: a design with none needs no lookup.
#[must_use]
pub fn defines_clocks(cons: &Constraints) -> bool {
    cons.cmds.iter().any(|k| {
        matches!(
            k.cmd,
            Cmd::CreateClock { .. } | Cmd::CreateGeneratedClock { .. }
        )
    })
}

/// Where a command is, as the stored constraints give it: the file and the byte of its start
/// (the stored form keeps no line table).
fn at_text(cons: &Constraints, file: u32, start: u32) -> String {
    let name = cons.files.get(file as usize).map_or("?", String::as_str);
    format!("{name}@{start}")
}

/// The roots of the clock definitions of every mode of `inp.cons`, and the notes of the sources
/// that give none. `fault` is the test fault of the pass (`clock_gating.*`).
///
/// # Errors
/// `SYN1021` when the object index cannot be made, and the lookup's own error when its budget
/// runs out (`TIM0107`).
pub fn constraint_roots(
    inp: &RootsIn<'_>,
    fault: Option<ClockGateFault>,
) -> Result<ConstraintRoots, Diagnostic> {
    let mut out = ConstraintRoots::default();
    if !defines_clocks(inp.cons) {
        return Ok(out);
    }
    let ix = BitObjects::new_faulty(
        inp.ir,
        inp.top,
        inp.libs,
        inp.pin_files,
        match fault {
            Some(ClockGateFault::PortBitName) => Some(IndexTestSwitch::PortBitName),
            Some(ClockGateFault::BlockCellsDropped) => Some(IndexTestSwitch::NoBlockCells),
            _ => None,
        },
    )?;
    let mut modes = inp.cons.modes();
    if fault == Some(ClockGateFault::FirstModeOnly) {
        modes.truncate(1);
    }
    let mut roots: Vec<NodeId> = Vec::new();
    for mode in modes {
        let cons = inp.cons.of_mode(mode);
        ix.use_files(files_of_mode(inp.cons, mode));
        let found = clock_sources(
            &cons,
            &ix,
            &ix,
            None,
            inp.packed,
            Some(inp.libs),
            inp.budget,
        );
        // A spent budget and a broken invariant of the lookup are errors, never a note.
        if let Some(issue) = found
            .issues
            .iter()
            .find(|i| i.kind == IssueKind::Budget || i.diag.code() == INVARIANT)
        {
            return Err(issue.diag.clone());
        }
        roots.extend(nodes_of(&ix, &found, fault));
        notes_of(&mut out.notes, &ix, &cons, mode, &found);
    }
    roots.sort_unstable();
    roots.dedup();
    out.roots = roots;
    Ok(out)
}

/// The indices in the stored constraints of the files of `mode`, in order: the lookup of the mode
/// counts its own files from 0.
fn files_of_mode(cons: &Constraints, mode: &str) -> Vec<u32> {
    cons.file_modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.as_str() == mode)
        .map(|(i, _)| u32::try_from(i).unwrap_or(u32::MAX))
        .collect()
}

/// The nodes of the definitions of one mode.
fn nodes_of(ix: &BitObjects, found: &ClockSources, fault: Option<ClockGateFault>) -> Vec<NodeId> {
    let mut out = Vec::new();
    for d in &found.defs {
        if d.generated && fault == Some(ClockGateFault::GeneratedTargetDropped) {
            continue;
        }
        if fault == Some(ClockGateFault::HierRootDriverSide) {
            // The near side of a kept pin: the node on the parent side of its border, and none of
            // the objects on its far side.
            let far: Vec<SrcPin> = d
                .hier
                .iter()
                .flat_map(|h| h.sinks.iter().copied())
                .collect();
            let objs: Vec<ObjRef> = d
                .objects
                .iter()
                .copied()
                .filter(|o| !matches!(o, ObjRef::Port(p) | ObjRef::Pin(p) if far.contains(p)))
                .collect();
            out.extend(ix.roots(&objs, &[]));
            out.extend(d.hier.iter().map(|h| Lit::from_raw(h.pin.net).node()));
            continue;
        }
        let hier: Vec<_> = d.hier.iter().map(|h| h.pin.clone()).collect();
        out.extend(ix.roots(&d.objects, &hier));
    }
    out
}

/// The notes of one mode: a note per code with the sources it names, in file order.
fn notes_of(
    out: &mut Vec<Diagnostic>,
    ix: &BitObjects,
    cons: &Constraints,
    mode: &str,
    found: &ClockSources,
) {
    let mut by_code: BTreeMap<String, (craft_api::diag::Code, Vec<String>)> = BTreeMap::new();
    let mut lookup: Vec<serde_json::Value> = Vec::new();
    let mut add = |code: craft_api::diag::Code, text: String| {
        by_code
            .entry(code.as_str().to_owned())
            .or_insert_with(|| (code, Vec::new()))
            .1
            .push(text);
    };
    for i in &found.issues {
        let at = i
            .diag
            .locations
            .first()
            .map_or_else(String::new, |l| match l {
                Location::Span { file, start, .. } => format!("{file}@{start}"),
                Location::Object { .. } => String::new(),
            });
        let name = i.source.as_deref().unwrap_or("a query");
        let text = format!("`{name}` at {at}");
        match i.kind {
            IssueKind::Empty
                if i.asked == Some(QueryKind::Pin)
                    && i.source
                        .as_deref()
                        .is_some_and(|t| ix.names_input_pin_of_fixed_cell(t)) =>
            {
                add(SYN1235, text);
            }
            IssueKind::Empty => add(SYN1232, text),
            IssueKind::NeedsConnectivity => add(SYN1233, text),
            IssueKind::WrongKind => {
                let kind = i.asked.map_or_else(String::new, |k| format!("{k:?}"));
                add(SYN1234, format!("a query for {kind} objects at {at}"));
            }
            IssueKind::LateFile => add(SYN1236, text),
            // The lookup could not resolve the source: the timer's code and message say why.
            IssueKind::ConstantPin | IssueKind::Other => {
                lookup.push(serde_json::json!({
                    "code": i.diag.code().as_str(),
                    "message": i.diag.message,
                    "at": at,
                }));
                add(
                    SYN1238,
                    format!("{} at {at}: {}", i.diag.code().as_str(), i.diag.message),
                );
            }
            // Returned as an error before the notes are made.
            IssueKind::Budget => {}
        }
    }
    for k in &cons.cmds {
        if matches!(k.cmd, Cmd::SetSense { .. }) {
            add(SYN1237, format!("at {}", at_text(cons, k.file, k.at.start)));
        }
    }
    for (code, texts) in by_code.into_values() {
        let what = match code.as_str() {
            "SYN1232" => {
                "name no object of the Bit IR (a register or latch pin is none before the mapping)"
            }
            "SYN1233" => "need the connectivity of the netlist (`-of_objects`, `-filter`)",
            "SYN1234" => "name an object of a kind a clock cannot be defined on (a net or a cell)",
            "SYN1235" => "name an input pin of a fixed cell, which has no node",
            "SYN1236" => {
                "are in a constraint file stored after the stage `lower`, on a pin of a scope it dissolved"
            }
            "SYN1238" => "could not be resolved by the lookup of the timer",
            _ => "set the sense of a clock, which the trace does not apply",
        };
        let n = texts.len();
        let list = texts.join(", ");
        let msg = if code.as_str() == "SYN1237" {
            format!("mode `{mode}`: {n} `set_sense` or `set_clock_sense` commands {what}: {list}")
        } else {
            format!(
                "mode `{mode}`: {n} clock sources {what}, so they are no roots of the clock trace: {list}"
            )
        };
        let mut payload = serde_json::json!({"mode": mode, "count": n, "sources": texts});
        if code.as_str() == "SYN1238" {
            payload["lookup"] = serde_json::Value::Array(lookup.clone());
        }
        out.push(Diagnostic::new(code, msg).with_payload(payload));
    }
}

/// [`constraint_roots`] for a design: the top is the one root module of the Bit IR, the packed
/// libraries are built here, and the budget of the lookup is that of a design of as many
/// vertices as the Bit IR has nodes (`BitIr::node_count`, an upper bound: no vector of the nodes
/// is made). The stage and the pass test host call this and nothing else,
/// so both resolve the roots the same way. A design whose constraints define no clock gives no
/// root and builds nothing.
///
/// # Errors
/// `SYN1002` for a design that has no single top, and the errors of [`constraint_roots`] and of
/// the packing of the libraries.
pub fn roots_of_design(
    ir: &BitIr,
    cons: &Constraints,
    libs: &LibSet,
    pin_files: Option<u32>,
    job: &craft_kernel::Job,
    fault: Option<ClockGateFault>,
) -> Result<ConstraintRoots, Diagnostic> {
    if !defines_clocks(cons) {
        return Ok(ConstraintRoots::default());
    }
    let top = crate::inline::single_top(&ir.roots())?;
    // The packed libraries cost one pass over the cells of the library set (the work of the
    // timer's own build of them); the stage keeps none to reuse.
    let (packed, _) = PackedLib::build_with_job(libs, job)?;
    let budget = sc_timing::cons::lookup_budget(ir.node_count() as usize);
    constraint_roots(
        &RootsIn {
            ir,
            top,
            libs,
            packed: &packed,
            cons,
            pin_files,
            budget,
        },
        fault,
    )
}
