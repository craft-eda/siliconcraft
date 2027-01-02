//! The objects the stored constraints name, found with the rules of the timer.
//!
//! A pass that edits the netlist must keep what a constraint names. [`Timer::named_objects`]
//! resolves every object argument of every command through the resolver of the timer
//! (`Cx::object_list`), so `-hierarchical`, `-of_objects`, `-filter`, a query with no
//! pattern, hierarchy pins and `all_registers` follow the same rules as in the timing. Each
//! argument is read once for each kind a buffer can be (cell, pin, net), since a bare name
//! takes the kind it finds and a command may take several. A query that cannot be resolved
//! (`-regexp`, `-nocase`, a spent budget) is an [`Unresolved`], never a guess.
//!
//! The match on commands in `specs_of` has no wildcard arm: a new command must be classified.
//!
//! Memory: the objects the arguments resolve to, per command.

use craft_api::diag::Severity;
use craft_db::Snapshot;
use craft_db::constraints::{Cmd, Constraints, ObjSpec, PathSpec, SrcSpan};

use super::query::{Obj, Want};
use super::{Env, make_cx, units};
use crate::codes::{QUERY_EMPTY, WRONG_KIND};
use crate::source::{ObjRef, SrcPin};
use crate::timer::Timer;

/// The objects of one constraint command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedBy {
    /// The SDC command.
    pub command: &'static str,
    /// The index into `Constraints::files`.
    pub file: u32,
    /// Where the command is in its file.
    pub at: SrcSpan,
    /// The flat nets of the source, ascending (a hierarchy pin is its net).
    pub nets: Vec<u32>,
    /// The pins of the source, ascending.
    pub pins: Vec<SrcPin>,
    /// The cells of the source, ascending.
    pub cells: Vec<u32>,
}

/// A query of a command that the resolver could not answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unresolved {
    /// The SDC command.
    pub command: &'static str,
    /// The index into `Constraints::files`.
    pub file: u32,
    /// Where the command is in its file.
    pub at: SrcSpan,
    /// What the resolver said.
    pub message: String,
}

impl Timer {
    /// The objects every command of the constraints of `snap` names, one entry for each command
    /// that names any.
    ///
    /// # Errors
    /// [`Unresolved`] for the first query the resolver of the timer reports as an error
    /// other than that it finds nothing.
    pub fn named_objects(&self, snap: &Snapshot) -> Result<Vec<NamedBy>, Unresolved> {
        let cons: &Constraints = &snap.design.constraints;
        let lib = &self.sv[self.cur].lib;
        let topo = self.src.input(lib, &craft_kernel::Job::new(None)).ok();
        let rec = super::log::Recording::new(self.src.objects(), topo.as_ref());
        let e = Env {
            cons,
            src: &rec,
            g: &self.graph,
            nets: &self.graph,
            lib,
            libs: snap.design.libs.as_deref(),
        };
        let mut scan = Vec::new();
        let u = units::Units::scan(cons, &mut scan);
        let mut cx = make_cx(e, Some(&self.clk), false, false, Vec::new(), u);
        // The clocks the timer resolved, so a clock filter (`all_registers -clock`) finds them.
        cx.clocks.clone_from(&self.res.clocks);
        let full_budget = cx.budget;
        let mut out = Vec::new();
        for k in &cons.cmds {
            if let Cmd::CurrentDesign { name } = &k.cmd {
                cx.design = Some(name.clone());
            }
            let Some((command, specs)) = specs_of(&k.cmd) else {
                continue;
            };
            let fail = |message: String| Unresolved {
                command,
                file: k.file,
                at: k.at,
                message,
            };
            let mut hit = NamedBy {
                command,
                file: k.file,
                at: k.at,
                nets: Vec::new(),
                pins: Vec::new(),
                cells: Vec::new(),
            };
            for spec in specs {
                // The lookups of one argument have the budget of the whole walk of the timer.
                cx.budget = full_budget;
                let is_query = matches!(spec, ObjSpec::Query(_));
                for w in [Want::Cell, Want::Pin, Want::Net] {
                    let before = cx.diags.len();
                    let found =
                        cx.object_list(std::slice::from_ref(spec), k.file, command, &[&[w]]);
                    let new: Vec<_> = cx.diags.drain(before..).collect();
                    // A kind the argument does not give is no problem, and a bare name may find
                    // nothing of one kind; a query that finds nothing is an error, as in the
                    // timer, and so is every other one.
                    let bad = new.iter().find(|d| {
                        let code = d.code().as_str();
                        d.severity() == Severity::Error
                            && code != WRONG_KIND.as_str()
                            && (is_query || code != QUERY_EMPTY.as_str())
                    });
                    if let Some(d) = bad {
                        return Err(fail(format!("{} ({})", d.message, d.code().as_str())));
                    }
                    for o in found.unwrap_or_default() {
                        match o {
                            Obj::Src(ObjRef::Pin(p)) => hit.pins.push(p),
                            Obj::Src(ObjRef::Cell(c)) => hit.cells.push(c),
                            Obj::Src(ObjRef::Net(n)) => hit.nets.push(n),
                            Obj::Hier(i) => {
                                if let Some(h) = cx.hiers.get(i as usize) {
                                    hit.nets.push(h.net);
                                }
                            }
                            Obj::Src(ObjRef::Port(_)) | Obj::Clock(_) | Obj::Design => {}
                        }
                    }
                }
            }
            hit.nets.sort_unstable();
            hit.nets.dedup();
            hit.pins.sort_unstable();
            hit.pins.dedup();
            hit.cells.sort_unstable();
            hit.cells.dedup();
            if !(hit.nets.is_empty() && hit.pins.is_empty() && hit.cells.is_empty()) {
                out.push(hit);
            }
        }
        Ok(out)
    }
}

/// The name of a command and its object arguments, `None` for a command that names no object
/// a buffer could be. The match has no wildcard arm on purpose.
#[allow(clippy::too_many_lines, reason = "one arm per command")]
fn specs_of(cmd: &Cmd) -> Option<(&'static str, Vec<&ObjSpec>)> {
    fn flat<'a>(lists: impl IntoIterator<Item = &'a Vec<ObjSpec>>) -> Vec<&'a ObjSpec> {
        lists.into_iter().flatten().collect()
    }
    fn path(p: &PathSpec) -> Vec<&ObjSpec> {
        p.from
            .iter()
            .chain(&p.to)
            .chain(p.through.iter().flatten())
            .collect()
    }
    Some(match cmd {
        // Not objects: names of clocks, ports or the design, and records that are no
        // command (`set_dont_touch` is read apart, by the marks of the timer).
        Cmd::CurrentDesign { .. }
        | Cmd::SetUnits { .. }
        | Cmd::SetClockGroups { .. }
        | Cmd::SetDrivingCell { .. }
        | Cmd::SetInputTransition { .. }
        | Cmd::SetIoLatency { .. }
        | Cmd::SetClockTransition { .. }
        | Cmd::SetDontTouch { .. }
        | Cmd::KnownMissing { .. } => return None,
        // The ports of the delay cannot be buffers (a net with a port stays); the reference
        // pin can be a pin of any cell.
        Cmd::SetIoDelay { reference_pin, .. } => (
            "set_input_delay/set_output_delay",
            reference_pin.iter().collect(),
        ),
        Cmd::CreateClock { sources, .. } => ("create_clock", sources.iter().collect()),
        Cmd::CreateGeneratedClock {
            source, targets, ..
        } => ("create_generated_clock", flat([source, targets])),
        Cmd::SetClockLatency { objects, .. } => ("set_clock_latency", objects.iter().collect()),
        Cmd::SetClockUncertainty { objects, .. } => {
            ("set_clock_uncertainty", objects.iter().collect())
        }
        Cmd::SetLoad { objects, .. } | Cmd::SetLoadOf { objects, .. } => {
            ("set_load", objects.iter().collect())
        }
        Cmd::SetFalsePath { path: p, .. } => ("set_false_path", path(p)),
        Cmd::SetMulticyclePath { path: p, .. } => ("set_multicycle_path", path(p)),
        Cmd::SetMaxDelay { path: p, .. } => ("set_max_delay", path(p)),
        Cmd::SetIdealNetwork { objects, .. } => ("set_ideal_network", objects.iter().collect()),
        Cmd::SetMaxTransition { objects, .. } => ("set_max_transition", objects.iter().collect()),
        Cmd::SetMaxCapacitance { objects, .. } => ("set_max_capacitance", objects.iter().collect()),
        Cmd::SetMaxFanout { objects, .. } => ("set_max_fanout", objects.iter().collect()),
        Cmd::SetCaseAnalysis { objects, .. } => ("set_case_analysis", objects.iter().collect()),
        Cmd::SetPropagatedClock { objects } => ("set_propagated_clock", objects.iter().collect()),
        Cmd::SetSense { pins, .. } => ("set_sense", pins.iter().collect()),
        Cmd::SetDisableClockGatingCheck { objects } => {
            ("set_disable_clock_gating_check", objects.iter().collect())
        }
    })
}
