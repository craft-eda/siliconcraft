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
use sc_synth::host::{WordText, host_env};
use sc_synth::netlist::with_subject;
use sc_synth::{
    BitSubject, DatapathKnobs, DontUse, Lower, LowerOpts, LowerRefinement, MapKnobs, MatchLib,
    WordSubject,
};

use crate::datapath_pass::Datapath as DatapathPass;
use crate::uniquify::Uniquify;

/// The netlist passes of this crate that can run on a text.
pub const NETLIST_PASSES: &[sc_pass::PassMeta] = &[Uniquify::META];

fn refuse(pipeline: &str, why: &str) -> Diagnostic {
    Diagnostic::new(
        sc_synth::codes::SYN1503,
        format!("pipeline `{pipeline}`: {why}"),
    )
}

/// Runs the netlist pipeline `pipeline` (`netlist(uniquify)`) on `db`. Each pass runs through the
/// runner with its self-check; a failed pass takes its commit back.
///
/// # Errors
/// `SYN1501` to `SYN1503` for the pipeline, and whatever the runner and the pass raise.
pub fn run_netlist(db: &mut Db, pipeline: &str) -> Result<(), Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            sc_synth::codes::SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    if parsed.anchor != IrKind::Netlist || !parsed.next.is_empty() {
        return Err(Diagnostic::new(
            sc_synth::codes::SYN1502,
            format!("pipeline `{pipeline}` is not one segment on `netlist`"),
        ));
    }
    let mut names = Vec::new();
    for item in &parsed.items {
        match item {
            Item::Pass(p) if p.name == Uniquify::META.name && p.options.is_empty() => {
                names.push(p.name.clone());
            }
            Item::Pass(p) => {
                return Err(refuse(
                    pipeline,
                    &format!(
                        "`{}` is no pass of this crate that runs here, or has options (it has none); the pass is uniquify",
                        p.name
                    ),
                ));
            }
            Item::Nest(_) => return Err(refuse(pipeline, "a nest is not run here")),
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
    use sc_synth::codes::{SYN1501, SYN1502};
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    let segments = parsed.segments();
    let [(IrKind::Word, first), (IrKind::Bit, second)] = &segments[..] else {
        return Err(Diagnostic::new(
            SYN1502,
            format!("pipeline `{pipeline}` is not `word(lower),bit(datapath)`"),
        ));
    };
    let lower_only = matches!(first, [Item::Pass(p)] if p.name == "lower" && p.options.is_empty());
    let [Item::Pass(spec)] = second else {
        return Err(refuse(
            pipeline,
            "the Bit segment is the one pass `datapath`",
        ));
    };
    if !lower_only || spec.name != DatapathPass::META.name {
        return Err(refuse(
            pipeline,
            "the pipeline is `word(lower),bit(datapath)`",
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
/// `SYN1501` to `SYN1505` for the pipeline, `SYN1504` for an option that is no knob of
/// `datapath`, `SDC` and `DB` codes for the constraints, and whatever the runner, the lowering
/// and the pass raise.
pub fn run_datapath(
    word: &WordText,
    pipeline: &str,
    sdc: Option<(&str, &str)>,
    libs: &Arc<LibSet>,
) -> Result<Datapathed, Diagnostic> {
    use sc_synth::codes::{SYN0110, SYN1503, SYN1504};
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
    let opts = LowerOpts {
        arith_regions: dp.arith_marks.then_some(base),
        adders: dp.arith_marks,
        ..LowerOpts::for_flow(dp, false, &lib)
    };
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
            .map_err(|e| Diagnostic::new(SYN0110, format!("the library set does not set: {e}")))?;
        for (name, record) in &lower.rest.regions {
            t.add_dp_region_with(name, *record);
        }
        t.set_extension(Arc::new(before.clone()))
            .map_err(Diagnostic::from)?;
        if let Some((text, name)) = sdc {
            let (cmds, _) = sc_io::sdc::read(text.as_bytes(), name).map_err(|ds| {
                ds.into_iter().next().unwrap_or_else(|| {
                    Diagnostic::new(SYN1503, format!("the constraints `{name}` do not read"))
                })
            })?;
            t.add_constraints(name, "default", cmds)
                .map_err(Diagnostic::from)?;
        }
        let _ = t.commit("pass.datapath");
    }
    // As in the stage: with `datapath.select` off the pass does not run and nothing changes.
    if !DatapathKnobs::from_values(&env.knobs)?.select {
        return Ok(Datapathed {
            after: before.clone(),
            before,
            db,
            lines: Vec::new(),
        });
    }
    let mut subject = BitSubject {
        ir: before.clone(),
        regions: db.snapshot().design.dp_regions.clone(),
        libs: Some(libs.clone()),
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let mut pass = DatapathPass::new(&db);
    run_pass(&mut env, &mut pass, &mut subject, &NoCheck)?;
    let (out, picks) = (
        std::mem::take(&mut pass.out),
        std::mem::take(&mut pass.picks),
    );
    drop(pass);
    if !picks.is_empty() {
        let mut t = db.begin();
        for (region, code) in picks {
            t.set_dp_arch(region, code).map_err(Diagnostic::from)?;
        }
        let _ = t.commit("pass.datapath");
    }
    let lines = report_lines(&mut env, &out);
    Ok(Datapathed {
        before,
        after: subject.ir,
        db,
        lines,
    })
}
