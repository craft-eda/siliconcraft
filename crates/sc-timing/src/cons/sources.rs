//! The clock sources of the constraints of one mode, found without a timing graph.
//!
//! [`clock_sources`] walks the clock definitions (`create_clock` and `create_generated_clock`)
//! with the lookup of the resolution ([`super::Cx`]): the same object queries, the same hierarchy
//! rule (a hierarchy pin is the sinks of its net across its border) and the same diagnostics.
//! It returns the objects instead of vertices, and makes no waveform, no period and no
//! derivation, so a caller with no graph (the Bit IR of synthesis) reads the same sources as
//! `Resolved::clocks[*].sources`. The lookup reads net facts through [`LookupNets`]. The tie flag
//! of a view over a [`GraphInput`] is the rule of the graph build (a net tied in the design or
//! driven by a tie cell). The timer's graph also holds the constants that
//! `constants::propagate` settles from case analysis (`settle_net` writes `nets.tie`, before
//! the resolution runs), so a boundary buffer held only by `set_case_analysis` gives `TIM0242`
//! on the graph and not on the view.

use craft_api::diag::{Diagnostic, Location};
use craft_db::LibSet;
use craft_db::constraints::{Constraint, Constraints};

use super::query::Obj;
use super::{
    Cx, Env, LOOKUP_STEPS, LOOKUP_STEPS_PER_VERTEX, LookupNets, log::Recording, make_cx, units,
};
use crate::codes::{
    CONNECTIVITY_REQUIRED, LOOKUP_BUDGET, PIN_CONSTANT, PIN_LATE, QUERY_EMPTY, WRONG_KIND,
};
use crate::delay::PackedLib;
use crate::graph::Graph;
use crate::source::{GraphInput, HierPin, ObjRef, ObjectIndex, QueryKind, SrcPin};

/// The glob steps a resolution may spend on a design of `vertices` vertices: the one definition
/// of the budget, for the resolution and for [`clock_sources`].
#[must_use]
pub fn lookup_budget(vertices: usize) -> u64 {
    LOOKUP_STEPS + LOOKUP_STEPS_PER_VERTEX * vertices as u64
}

/// Whether every clock source of `cons` (the objects of each `create_clock` and the targets of
/// each `create_generated_clock`, in every mode) is a top port the file names by a port query.
/// One pass over the stored commands: no lookup, no source, no graph. `false` when any source is
/// a bare name, a query of another kind, or a port query that reads connectivity (`-of_objects`,
/// `-filter`, joined objects), since only the lookup tells what such a source is. A design with
/// no clock definition is `true`.
#[must_use]
pub fn clock_sources_are_ports(cons: &Constraints) -> bool {
    use craft_db::constraints::{Cmd, ObjSpec, QueryKind};
    let port = |o: &ObjSpec| match o {
        ObjSpec::Query(q) => {
            matches!(
                q.kind,
                QueryKind::Ports | QueryKind::AllInputs | QueryKind::AllOutputs
            ) && q.of_objects.is_empty()
                && q.objects.is_empty()
                && q.filter.is_none()
        }
        ObjSpec::Name { .. } => false,
    };
    cons.cmds.iter().all(|k| match &k.cmd {
        Cmd::CreateClock { sources, .. } => sources.iter().all(port),
        Cmd::CreateGeneratedClock { targets, .. } => targets.iter().all(port),
        _ => true,
    })
}

/// One clock definition of a mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockSourceDef {
    /// The name of the clock: its `-name`, or the name of its first object.
    pub name: String,
    /// A `create_generated_clock`; its objects are its targets, never its `-source`.
    pub generated: bool,
    /// The ports and pins the clock is on, sorted without repeats. A hierarchy pin is here as
    /// the pins of its net across its border. No object for a clock with no source.
    pub objects: Vec<ObjRef>,
    /// The hierarchy pins among the objects, each with its far-side sinks (which are in
    /// `objects`), sorted by pin. The pin tells where the clock crosses a kept border.
    pub hier: Vec<HierSource>,
    /// The command in the constraint file.
    pub at: Location,
}

/// A hierarchy pin that a clock definition names, with what it stands for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HierSource {
    /// The pin: its name, its flat net, its row in the design (or in the record of the
    /// hierarchy) and the direction of its port.
    pub pin: HierPin,
    /// The pins of its net across its border, sorted.
    pub sinks: Vec<SrcPin>,
}

/// What the lookup of a clock definition could not do, for the caller to give a code of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueKind {
    /// A query or name found no object (`TIM0201`).
    Empty,
    /// An object of a kind the command does not take (`TIM0216`).
    WrongKind,
    /// `-of_objects` or `-filter` without the connectivity of the netlist (`TIM0234`).
    NeedsConnectivity,
    /// The glob steps of the lookup ran out (`TIM0107`).
    Budget,
    /// Every match was a kept hierarchy pin that a constant drives (`TIM0242`).
    ConstantPin,
    /// A pin of a scope that was dissolved before the file was stored (`TIM0243`).
    LateFile,
    /// Any other diagnostic of the lookup, by its own code.
    Other,
}

/// A diagnostic of the lookup of the clock definitions, with what it is.
#[derive(Clone, Debug)]
pub struct ClockSourceIssue {
    /// What went wrong.
    pub kind: IssueKind,
    /// The diagnostic as the resolution gives it, with its location.
    pub diag: Diagnostic,
    /// The text of the query or name that found nothing (`Empty`), when the lookup has it.
    pub source: Option<String>,
    /// The kind of object the query asks for: for `Empty` the kind of the query when it is a
    /// pin query, for `WrongKind` the kind the query gives.
    pub asked: Option<QueryKind>,
}

/// The clock definitions of a mode, in file order, and what the lookup reported.
#[derive(Clone, Debug, Default)]
pub struct ClockSources {
    /// A definition for each command whose objects were found.
    pub defs: Vec<ClockSourceDef>,
    /// The diagnostics of the lookup, in file order.
    pub issues: Vec<ClockSourceIssue>,
}

fn classify(d: &Diagnostic) -> IssueKind {
    let c = d.code();
    if c == QUERY_EMPTY {
        IssueKind::Empty
    } else if c == WRONG_KIND {
        IssueKind::WrongKind
    } else if c == CONNECTIVITY_REQUIRED {
        IssueKind::NeedsConnectivity
    } else if c == LOOKUP_BUDGET {
        IssueKind::Budget
    } else if c == PIN_CONSTANT {
        IssueKind::ConstantPin
    } else if c == PIN_LATE {
        IssueKind::LateFile
    } else {
        IssueKind::Other
    }
}

/// The clock sources of the constraints `cons` of one mode: the objects of every `create_clock`
/// and the targets of every `create_generated_clock`.
///
/// `src` finds the objects, `nets` answers for the nets (the graph, or [`super::InputNets`] over
/// `input`), `input` is the flat connectivity that `-of_objects` and `-filter` read (without
/// it such a query is an issue), `lib` and `libs` are those of the resolution, and `budget` is
/// the glob steps the whole walk may spend ([`lookup_budget`]). It builds no graph. Serial: one
/// walk over the commands of the file, which the lookup memoises.
#[must_use]
pub fn clock_sources(
    cons: &Constraints,
    src: &dyn ObjectIndex,
    nets: &dyn LookupNets,
    input: Option<&GraphInput>,
    lib: &PackedLib,
    libs: Option<&LibSet>,
    budget: u64,
) -> ClockSources {
    let rec = Recording::new(src, input);
    // The lookup of a clock definition reads no vertex: the graph of the resolution is not
    // there, and an empty one stands in for the field of the lookup. `Cx::g` is the only
    // reader of that field and trips a debug assertion on this path.
    let g = Graph::default();
    let env = Env {
        cons,
        src: &rec,
        g: &g,
        nets,
        lib,
        libs,
    };
    let mut cx: Cx<'_> = make_cx(env, None, true, false, Vec::new(), units::Units::default());
    cx.budget = budget;
    cx.defs = Some(Vec::new());
    let mut scratch = super::Resolved::default();
    for k in &cons.cmds {
        cx.command(k, &mut scratch);
        cx.after_command(k);
    }
    ClockSources {
        defs: cx.defs.take().unwrap_or_default(),
        issues: cx
            .diags
            .into_iter()
            .enumerate()
            .map(|(i, diag)| {
                let (source, asked) = cx
                    .issue_src
                    .iter()
                    .find(|e| e.0 == i)
                    .map_or((None, None), |e| (e.1.clone(), e.2));
                ClockSourceIssue {
                    kind: classify(&diag),
                    diag,
                    source,
                    asked,
                }
            })
            .collect(),
    }
}

impl Cx<'_> {
    /// Records the definition `k` of a clock on `objs` (`clock_sources`). Nothing after a
    /// diagnostic of the lookup.
    pub(super) fn record_definition(
        &mut self,
        k: &Constraint,
        name: Option<&str>,
        objs: Option<Vec<Obj>>,
        generated: bool,
    ) {
        let mut hier = std::mem::take(&mut self.hier_seen);
        let Some(objs) = objs else { return };
        hier.sort();
        hier.dedup();
        let Some(name) = self.clock_name_of(k, name, &objs) else {
            return;
        };
        let objects = objs
            .into_iter()
            .filter_map(|o| match o {
                Obj::Src(r) => Some(r),
                Obj::Clock(_) | Obj::Design | Obj::Hier(_) => None,
            })
            .collect();
        let at = self.loc_of(k);
        if let Some(defs) = &mut self.defs {
            defs.push(ClockSourceDef {
                name,
                generated,
                objects,
                hier,
                at,
            });
        }
    }
}
