//! The clock roots of `synth.report_clock_gating`: the sources of the constraints, as pins of
//! the model.
//!
//! A clock source is a `create_clock` source or a `create_generated_clock` target. A top port
//! needs nothing here (the tracer ends at every top input). When some source is not a port, the
//! sources of every mode are resolved by the lookup of the timer (`sc_timing::cons::clock_sources`)
//! over the netlist source and its `GraphInput`: no graph, no wire model, no update. Every source
//! comes back as a pin row of the database (`SrcPin`, `HierPin::pin`), so the map to the model is
//! typed and no name is read:
//! - an output pin of a cell: that pin;
//! - a pin of a module instance (a hierarchy pin that stays): that pin, never the flat net and
//!   never the sinks the lookup lists behind it (`HierSource::sinks`), so the driver-side pins
//!   inside a kept block are no roots;
//! - a top port: no root, the tracer stops there.
//!
//! The union over the modes of the stored files is the root set. A failed lookup is the error of
//! the timer itself (`TIM0201` a source that names nothing, `TIM0243`, `TIM0107`, `TIM0216`,
//! `TIM0234`, ...), as the timer gives it; there is no fallback to the top ports. A netlist with
//! shared modules has no flat source (`DB0225`): the roots are then unknown and the report
//! counts every flop as not analysed (`APP1480`).
//!
//! Serial: one walk over the commands of each mode's files, memoised by the lookup; its cost is
//! the work of the lookup, and the source and its input are built in parallel by `sc-timing`.

use std::collections::BTreeSet;

use craft_api::diag::{Diagnostic, Severity};
use craft_core::id::PinId;
use craft_db::{LibSet, Snapshot};
use craft_kernel::Ctx;
use sc_netlist_logic::trace::Roots;
use sc_timing::TimingSource as _;
use sc_timing::cons::{
    ClockSourceDef, InputNets, IssueKind, clock_sources, clock_sources_are_ports, lookup_budget,
};
use sc_timing::delay::PackedLib;
use sc_timing::source::netlist::NetlistSource;
use sc_timing::source::{GraphInput, Names, ObjRef, PinKind, SrcPin};

use crate::codes::CLOCK_REPORT_SOURCE_NO_ROOT;

/// What the constraints say about the roots of the clock trace.
pub(crate) enum ClockRoots {
    /// The root pins, over every mode; empty with no source built when every clock source is a
    /// top port.
    Known(Roots),
    /// The sources are not ports and the netlist has no flat view (`DB0225`, a module that
    /// several instances share): where the traces end is unknown.
    SharedModules,
}

/// The root pins that the constraints of the design define, over every mode. Empty, with no
/// source built, when every clock source is a top port. [`ClockRoots::SharedModules`] when the
/// sources are not ports and the netlist source cannot be built for shared modules.
///
/// # Errors
/// The errors of the packing of the library, of the netlist source (but `DB0225`) and of its input,
/// as they are (`KRN0003` when cancelled); the error of the timer for a clock source that its
/// lookup cannot find (`TIM0201`, `TIM0243`, `TIM0107`, `TIM0216`, `TIM0234`, ...).
pub(crate) fn constraint_roots(
    ctx: &mut Ctx,
    snap: &Snapshot,
    libs: &LibSet,
) -> Result<ClockRoots, Diagnostic> {
    let design = &snap.design;
    if clock_sources_are_ports(&design.constraints) {
        return Ok(ClockRoots::Known(Roots::none()));
    }
    let _phase = ctx.env.live.phase("clock_sources");
    let job = &ctx.env.job;
    let (lib, _) = {
        let _p = ctx.env.live.phase("packed_lib");
        PackedLib::build_with_job(libs, job)?
    };
    let src = {
        let _p = ctx.env.live.phase("source");
        match NetlistSource::new_with_job(snap, job) {
            Ok(s) => s,
            Err(d) if d.code().as_str() == craft_db::error::DB0225.as_str() => {
                return Ok(ClockRoots::SharedModules);
            }
            Err(d) => return Err(d),
        }
    };
    let input = {
        let _p = ctx.env.live.phase("input");
        src.input(&lib, job)?
    };
    let nets = InputNets::new(&input, &lib);
    let budget = lookup_budget(input.pins.len());
    let mut roots = Roots::none();
    let mut notes = Vec::new();
    for mode in design.constraints.modes() {
        job.check()?;
        let cons = design.constraints.of_mode(mode);
        let _p = ctx.env.live.phase("lookup");
        let found = clock_sources(
            &cons,
            src.objects(),
            &nets,
            Some(&input),
            &lib,
            Some(libs),
            budget,
        );
        for issue in &found.issues {
            // The error of the lookup is the error of the report. The notes and warnings of the
            // lookup (`TIM0242`, a constant pin) are given as the timer gives them.
            if issue.kind != IssueKind::ConstantPin || issue.diag.severity() == Severity::Error {
                return Err(issue.diag.clone());
            }
            notes.push(issue.diag.clone());
        }
        for def in &found.defs {
            roots_of(def, mode, &input, src.names(), &mut roots, &mut notes);
        }
    }
    for n in notes {
        ctx.env.emit(n);
    }
    Ok(ClockRoots::Known(roots))
}

/// Adds the roots of one clock definition to `roots`; a source that is no root is a note.
fn roots_of(
    def: &ClockSourceDef,
    mode: &str,
    input: &GraphInput,
    names: &dyn Names,
    roots: &mut Roots,
    notes: &mut Vec<Diagnostic>,
) {
    let no_root = |what: String, notes: &mut Vec<Diagnostic>| {
        let mut d = Diagnostic::new(
            CLOCK_REPORT_SOURCE_NO_ROOT,
            format!("mode `{mode}`, clock `{}`: {what}", def.name),
        );
        d.locations.push(def.at.clone());
        notes.push(d);
    };
    // The pins behind a hierarchy pin are what the lookup reads across the border, not roots.
    let behind: BTreeSet<SrcPin> = def
        .hier
        .iter()
        .flat_map(|h| h.sinks.iter().copied())
        .collect();
    for h in &def.hier {
        if h.pin.pin == u32::MAX {
            no_root(
                format!(
                    "`{}` is a pin of a hierarchy that a flatten removed",
                    h.pin.name
                ),
                notes,
            );
        } else {
            roots.insert(PinId::new(h.pin.pin));
        }
    }
    for o in &def.objects {
        match *o {
            ObjRef::Port(p) => {
                // The trace ends at every top input port. An output or bidirectional port is no
                // start of a clock.
                let kind = input
                    .pins
                    .binary_search_by_key(&p, |r| r.id)
                    .ok()
                    .map(|i| input.pins[i].kind);
                if kind != Some(PinKind::InPort) {
                    no_root(format!("`{}` is not an input port", names.pin(p)), notes);
                }
            }
            ObjRef::Pin(p) if behind.contains(&p) => {}
            ObjRef::Pin(p) => {
                let kind = input
                    .pins
                    .binary_search_by_key(&p, |r| r.id)
                    .ok()
                    .map(|i| input.pins[i].kind);
                if kind == Some(PinKind::CellOut) {
                    roots.insert(PinId::new(p.0));
                } else {
                    no_root(
                        format!("`{}` is not an output pin of a cell", names.pin(p)),
                        notes,
                    );
                }
            }
            ObjRef::Cell(_) | ObjRef::Net(_) => {
                no_root("the source is a cell or a net".to_owned(), notes);
            }
        }
    }
}
