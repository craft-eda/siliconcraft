//! The passes of this crate that the pass tests run on IR text.
//!
//! [`run_netlist`] runs the netlist passes of this crate (`uniquify`) on a database that holds a
//! netlist, through the runner of `sc-pass` on a [`sc_synth::NetlistSubject`], as
//! `sc_synth::host::run_netlist` does for the passes of `sc-synth`: the same environment
//! ([`sc_synth::host::host_env`], self-checks on), the database lent for the call and back in
//! place on every exit. The text of a netlist is read by `sc_libbuild::netlist_text`, because
//! this crate takes no file reader; the cases of `tests/passes/` are read and printed there.
//!
//! [`run_datapath`] runs `word(lower),bit(datapath)` on a Word IR text: the lowering marks the
//! adders, and the pass `datapath` chooses their architecture with the trial map against the
//! library set of the case and the constraints of its `SDC:` file.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BitIr;
use sc_db::{Db, LibSet};
use sc_pass::{IrKind, Item, NoCheck, PassSpec, Pipeline, run_pass, run_transition};
use sc_synth::codes::{SYN1501, SYN1502, SYN1503, SYN1504, SYN1505, SYN1507, SYN1509, SYN1510};
use sc_synth::host::{WordText, host_env};
use sc_synth::netlist::with_subject;
use sc_synth::{
    DatapathKnobs, DontUse, Lower, LowerOpts, LowerRefinement, MapKnobs, MatchLib, Uniquify,
    WordSubject,
};

use crate::datapath::choose_architectures;
use crate::datapath_pass::Datapath as DatapathPass;

/// The netlist passes of this crate that can run on a text.
pub const NETLIST_PASSES: &[sc_pass::PassMeta] = &[Uniquify::META];

/// Runs the netlist pipeline `pipeline` (`netlist(uniquify)`) on `db`. Each pass runs through the
/// runner with its self-check; a failed pass takes its commit back.
///
/// # Errors
/// `SYN1501` to `SYN1505` and `SYN1507` for the pipeline, and whatever the runner and the pass
/// raise.
pub fn run_netlist(db: &mut Db, pipeline: &str) -> Result<(), Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            sc_synth::codes::SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    if parsed.anchor != IrKind::Netlist {
        return Err(Diagnostic::new(
            SYN1502,
            format!(
                "pipeline `{pipeline}` is anchored on `{}`, but the command works on `netlist`",
                parsed.anchor.anchor()
            ),
        ));
    }
    if let Some(next) = parsed.next.first() {
        return Err(Diagnostic::new(
            SYN1507,
            format!(
                "pipeline `{pipeline}`, column {}: the segment on `{}` follows the one segment on `netlist` that the command runs",
                next.column,
                next.anchor.anchor()
            ),
        ));
    }
    let mut names = Vec::new();
    for item in &parsed.items {
        match item {
            Item::Pass(p) if p.name != Uniquify::META.name => {
                return Err(Diagnostic::new(
                    SYN1503,
                    format!(
                        "pipeline `{pipeline}`, column {}: `{}` is no pass that runs here; the pass is uniquify",
                        p.column, p.name
                    ),
                ));
            }
            Item::Pass(p) if !p.options.is_empty() => {
                return Err(Diagnostic::new(
                    SYN1504,
                    format!(
                        "pipeline `{pipeline}`, column {}: `uniquify` has no options",
                        p.column
                    ),
                ));
            }
            Item::Pass(p) => names.push(p.name.clone()),
            Item::Nest(n) => {
                return Err(Diagnostic::new(
                    SYN1505,
                    format!(
                        "pipeline `{pipeline}`, column {}: the passes here take no `{}(..)` nest",
                        n.column, n.unit
                    ),
                ));
            }
        }
    }
    with_subject(db, |subject| {
        for _ in &names {
            let mut env = sc_synth::host::host_env("pass.netlist");
            run_pass(&mut env, &mut Uniquify::default(), subject, &NoCheck)?;
        }
        Ok(())
    })
}

/// What [`run_datapath`] made: the Bit IR as lowered and as the pass left it, the database that
/// holds its regions, and what the pass reported.
pub struct Datapathed {
    /// The Bit IR the lowering made.
    pub before: BitIr,
    /// The Bit IR after the pass.
    pub after: BitIr,
    /// The database of the run: the regions, the library set and the constraints.
    pub db: Db,
    /// The notes of the pass and one line for each adder region, as comment lines.
    pub lines: Vec<String>,
}

impl Datapathed {
    /// The canonical text of the Bit IR after the pass, then the lines of the run as `// ` comments.
    #[must_use]
    pub fn print(&self) -> String {
        let mut out = sc_bit::text::print(&self.after, &self.db.snapshot().design);
        for l in &self.lines {
            out.push_str("// ");
            out.push_str(l);
            out.push('\n');
        }
        out
    }
}

/// The environment of a datapath run: the hosted defaults and the knobs that the trial map and
/// the timer read.
fn datapath_env() -> sc_kernel::Env {
    let mut env = host_env("pass.datapath");
    for d in MapKnobs::defs()
        .into_iter()
        .chain(sc_timing::TimingKnobs::defs())
        .chain(sc_timing::WireKnobs::defs())
        .chain(sc_opt::OptRemapTimingKnobs::defs())
        .chain(sc_synth::SynthKnobs::defs())
    {
        env.knobs.insert(d.name, d.default);
    }
    env
}

/// The `datapath` pass of `pipeline`, which has to be `word(lower),bit(datapath)`.
fn datapath_spec(pipeline: &str) -> Result<PassSpec, Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    let shape = || {
        Diagnostic::new(
            SYN1507,
            format!("pipeline `{pipeline}` is not `word(lower),bit(datapath)`"),
        )
    };
    let segments = parsed.segments();
    let [(IrKind::Word, first), (IrKind::Bit, second)] = &segments[..] else {
        return Err(shape());
    };
    let ([Item::Pass(lower)], [Item::Pass(spec)]) = (first, second) else {
        return Err(shape());
    };
    if lower.name != "lower" || spec.name != DatapathPass::META.name {
        let wrong = if lower.name == "lower" { spec } else { lower };
        return Err(Diagnostic::new(
            SYN1503,
            format!(
                "pipeline `{pipeline}`, column {}: `{}` is no pass of this pipeline, which is `word(lower),bit(datapath)`",
                wrong.column, wrong.name
            ),
        ));
    }
    if let Some((k, _)) = lower.options.first() {
        return Err(Diagnostic::new(
            SYN1504,
            format!("column {}: `lower` has no option `{k}`", lower.column),
        ));
    }
    Ok(spec.clone())
}

/// The lines of the report: the notes of the pass (`SYN14xx`; the trial map and the timer note
/// their own things) and one line for each region.
fn report_lines(env: &mut sc_kernel::Env, out: &crate::datapath::Datapath) -> Vec<String> {
    let (emitted, _) = env.events.take_sorted();
    let mut lines: Vec<String> = emitted
        .into_iter()
        .filter(|(_, _, d)| d.code().as_str().starts_with("SYN14"))
        .map(|(_, _, d)| format!("{}: {}", d.code().as_str(), d.message.replace('\n', " ")))
        .collect();
    for r in &out.report {
        lines.push(format!(
            "region {} width {} {}: {} -> {}",
            r.region,
            r.width,
            r.status,
            r.base.as_deref().unwrap_or("-"),
            r.chosen.as_deref().unwrap_or("-"),
        ));
    }
    lines
}

/// Runs `word(lower),bit(datapath)` (the pass takes the options of the knobs `datapath.*`) on
/// the Word IR `word`: the lowering marks the adders, the constraints `sdc` (the text and its
/// name; none if `None`) and the library set `libs` are in the database the pass reads, and the
/// architecture it chooses is in the Bit IR and the region records of the result.
///
/// # Errors
/// `SYN1501` to `SYN1505` and `SYN1507` for the pipeline (`SYN1504` for an option that is no knob
/// of `datapath`), `SYN1509` and the codes of the SDC reader for the constraints, `SYN1510` for
/// the library set, and whatever the runner, the lowering and the pass raise.
pub fn run_datapath(
    word: &WordText,
    pipeline: &str,
    sdc: Option<(&str, &str)>,
    libs: &Arc<LibSet>,
) -> Result<Datapathed, Diagnostic> {
    let spec = datapath_spec(pipeline)?;
    let mut env = datapath_env();
    for (k, v) in &spec.options {
        let knob = format!("datapath.{k}");
        if !DatapathKnobs::defs().iter().any(|d| d.name == knob) {
            return Err(Diagnostic::new(
                SYN1504,
                format!("column {}: `datapath` has no option `{k}`", spec.column),
            ));
        }
        env.knobs.insert(knob, v.clone());
    }
    let dp = DatapathKnobs::from_values(&env.knobs)?;
    let dont_use = DontUse::from_knobs(&env.knobs)
        .map_err(|d| sc_kernel::fail_in(&mut env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| sc_kernel::fail_in(&mut env, d, "reading the usable library"))?;
    let from = WordSubject {
        ir: word.ir.clone(),
        regions: word.regions(),
        onehot_conflicts: 1000,
    };
    let base = from.regions.len();
    let opts = LowerOpts::in_flow(dp, false, &lib, base, false);
    let mut lower = Lower::new(libs, &lib, &from.regions, base, false, opts);
    let refinement = LowerRefinement::default();
    let made = run_transition(&mut env, &mut lower, &from, &refinement);
    for d in refinement.take_rest() {
        env.emit(d);
    }
    let (lowered, _) = made?;
    let before = lowered.ir.clone();
    // The database of the run: the regions of the text, then those of the lowering, the library
    // set, the Bit IR and the constraints.
    let mut db = Db::from_snapshot(&word.db().snapshot());
    {
        let mut t = db.begin();
        t.set_libs((**libs).clone())
            .map_err(|e| Diagnostic::new(SYN1510, format!("the library set does not set: {e}")))?;
        for (name, record) in &lower.rest.regions {
            t.add_dp_region_with(name, *record);
        }
        t.set_extension(Arc::new(before.clone()))
            .map_err(Diagnostic::from)?;
        if let Some((text, name)) = sdc {
            let (cmds, _) = sc_io::sdc::read(text.as_bytes(), name).map_err(|ds| {
                let why = ds.first().map_or_else(String::new, |d| {
                    format!(": {} {}", d.code().as_str(), d.message)
                });
                Diagnostic::new(
                    SYN1509,
                    format!("the constraints `{name}` do not read{why}"),
                )
            })?;
            t.add_constraints(name, "default", cmds)
                .map_err(Diagnostic::from)?;
        }
        let _ = t.commit("pass.datapath");
    }
    // The body of the stage `datapath`.
    let out = choose_architectures(&mut env, &mut db)?;
    let after = db
        .snapshot()
        .design
        .ext::<BitIr>(&sc_bit::BIT)
        .cloned()
        .unwrap_or_else(|| before.clone());
    let lines = report_lines(&mut env, &out);
    Ok(Datapathed {
        before,
        after,
        db,
        lines,
    })
}
