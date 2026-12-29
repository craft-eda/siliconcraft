//! The pass test host of `datapath`: [`run_datapath`] runs `word(lower),bit(datapath)` on a Word
//! IR text: the lowering marks the adders, and the pass chooses their architecture with the trial
//! map against the library set of the case and the constraints of its `SDC:` file.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BitIr;
use sc_db::{Db, LibSet};
use sc_pass::{IrKind, Item, PassSpec, Pipeline, run_transition};
use sc_synth::codes::{SYN1501, SYN1503, SYN1504, SYN1507, SYN1510};

use crate::sdc;
use sc_synth::host::{WordText, host_env};
use sc_synth::{
    DatapathKnobs, DontUse, Lower, LowerOpts, LowerRefinement, MapKnobs, MatchLib, WordSubject,
};

use sc_opt::datapath::{Datapath, DatapathOut, choose_architectures};

/// What [`run_datapath`] made: the Bit IR as lowered and as the pass left it, the database that
/// holds its regions, and what the pass reported.
pub(crate) struct Datapathed {
    /// The Bit IR the lowering made.
    pub(crate) before: BitIr,
    /// The Bit IR after the pass.
    pub(crate) after: BitIr,
    /// The database of the run: the regions, the library set and the constraints.
    pub(crate) db: Db,
    /// The notes of the pass and one line for each adder region, as comment lines.
    pub(crate) lines: Vec<String>,
    /// What the pass reported: the times each region read and how its candidates ranked.
    pub(crate) out: DatapathOut,
}

impl Datapathed {
    /// The canonical text of the Bit IR after the pass, then the lines of the run as `// ` comments.
    #[must_use]
    pub(crate) fn print(&self) -> String {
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
pub(crate) fn datapath_env() -> sc_kernel::Env {
    let mut env = host_env("pass.datapath");
    for d in MapKnobs::defs()
        .into_iter()
        .chain(sc_timing::TimingKnobs::defs())
        .chain(sc_timing::WireKnobs::defs())
        .chain(sc_opt::OptRemapTimingKnobs::defs())
        .chain(sc_opt::OptRepairTimingKnobs::defs())
        .chain(sc_synth::SynthKnobs::defs())
        .chain(sc_synth::LogicOptKnobs::defs())
    {
        env.knobs.insert(d.name, d.default);
    }
    env
}

/// What a `RUN:` line says besides the pipeline: the `block=<module>` words (each marks a module
/// as a block, `design.block`), the `knob=<name>:<value>` words (a knob of the run, of the
/// type of its default) and the word `prune`.
pub(crate) struct Extras {
    pub(crate) blocks: Vec<String>,
    pub(crate) knobs: Vec<(String, String)>,
    /// The word `prune`: the nodes that nothing reads are removed after the lowering and the
    /// roles on them are taken off their regions, as the stage `dce` does.
    pub(crate) prune: bool,
}

/// The pipeline text of `run` without its extra words, and the words.
pub(crate) fn split_extras(run: &str) -> (String, Extras) {
    let mut extras = Extras {
        blocks: Vec::new(),
        knobs: Vec::new(),
        prune: false,
    };
    let mut rest = Vec::new();
    for w in run.split_whitespace() {
        if let Some(name) = w.strip_prefix("block=") {
            extras.blocks.push(name.to_owned());
        } else if let Some((k, v)) = w.strip_prefix("knob=").and_then(|x| x.split_once(':')) {
            extras.knobs.push((k.to_owned(), v.to_owned()));
        } else if w == "prune" {
            extras.prune = true;
        } else {
            rest.push(w);
        }
    }
    (rest.join(" "), extras)
}

/// Sets the knob `name` to the text `v`, read as the type of its default. A knob of the `RUN:`
/// line that is none of this host's, or a value that does not read, is an error of the case.
///
/// # Panics
/// On such a knob or value.
pub(crate) fn set_knob(env: &mut sc_kernel::Env, name: &str, v: &str) {
    use sc_api::knob::KnobValue;
    let bad = || -> ! {
        panic!("`knob={name}:{v}` of the RUN line: no such knob, or the value does not read")
    };
    let value = match env.knobs.get(name) {
        Some(KnobValue::Float(_)) => KnobValue::Float(v.parse().unwrap_or_else(|_| bad())),
        Some(KnobValue::Int(_)) => KnobValue::Int(v.parse().unwrap_or_else(|_| bad())),
        Some(KnobValue::Bool(_)) => KnobValue::Bool(v.parse().unwrap_or_else(|_| bad())),
        Some(KnobValue::Str(_)) => KnobValue::Str(v.to_owned()),
        _ => bad(),
    };
    env.knobs.insert(name.to_owned(), value);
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
    if lower.name != "lower" || spec.name != Datapath::META.name {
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
fn report_lines(env: &mut sc_kernel::Env, out: &DatapathOut) -> Vec<String> {
    let (emitted, _) = env.events.take_sorted();
    let mut lines: Vec<String> = emitted
        .into_iter()
        .filter(|(_, _, d)| {
            let c = d.code().as_str();
            c.starts_with("SYN14")
                || matches!(
                    c,
                    "OPT0154"
                        | "OPT0155"
                        | "OPT0235"
                        | "OPT0236"
                        | "OPT0237"
                        | "OPT0289"
                        | "OPT0290"
                )
        })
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
        if let Some(d) = &r.skip_detail {
            lines.push(format!(
                "skipped {}: {} ({d})",
                r.region,
                r.skip.as_deref().unwrap_or("-")
            ));
        }
        if r.foreign_gates > 0 || r.lent_gates > 0 {
            lines.push(format!(
                "shared gates of {}: reads {} of other adder regions, lends {}",
                r.region, r.foreign_gates, r.lent_gates
            ));
        }
        if r.pruned_operands > 0 {
            lines.push(format!(
                "operands of {}: {} positions with no role",
                r.region, r.pruned_operands
            ));
        }
        if !r.candidates.is_empty() {
            let names: Vec<&str> = r.candidates.iter().map(|c| c.arch.as_str()).collect();
            lines.push(format!("candidates of {}: {}", r.region, names.join(" ")));
        }
        if let Some(g) = &r.profile_graph {
            lines.push(format!(
                "profile graph of {}: {} cells, {} levels",
                r.region, g.cells, g.levels
            ));
        }
    }
    lines.push(format!(
        "profile: {} regions, {} graphs",
        out.profile_sites, out.profile_graphs
    ));
    lines
}

/// One line for each live region with a record: its name, kind and parent, so a case can check
/// the parent link of a final adder to its sum region, and the number of gates that carry its tag
/// in the Bit IR after the pass.
fn record_lines(db: &Db) -> Vec<String> {
    use sc_core::names::NameLookup as _;
    let snap = db.snapshot();
    let d = &snap.design;
    let bit = d.ext::<BitIr>(&sc_bit::BIT);
    let mut lines = Vec::new();
    for r in 0..d.dp_regions.len() {
        let id = sc_core::id::DpRegionId::new(r);
        let Some(rec) = d.dp_regions.record(id) else {
            continue;
        };
        let name = |x: sc_core::id::DpRegionId| d.name(*d.dp_regions.name.get(x.raw())).to_owned();
        let tagged = bit.map_or(0, |b| {
            b.modules()
                .into_iter()
                .flat_map(|m| b.nodes_of(m))
                .filter(|&n| b.node_dp_region(n) == Some(id))
                .count()
        });
        lines.push(format!(
            "record {} {:?} parent {} addends {} gates {}",
            name(id),
            rec.kind,
            rec.parent.map_or_else(|| "-".to_owned(), name),
            d.dp_regions.addends(id).len(),
            tagged
        ));
    }
    lines
}

/// The Bit IR of the lowering of `word` with the arithmetic marks, and the database of the run:
/// the regions of the text, then those of the lowering, the library set `libs`, the Bit IR, the
/// blocks named in `blocks` and the constraints `sdc` (the text and its name).
///
/// # Errors
/// `SYN1509` for the constraints, `SYN1510` for the library set, and what the lowering raises.
pub(crate) fn lower_into_db(
    env: &mut sc_kernel::Env,
    word: &WordText,
    sdc: Option<(&str, &str)>,
    libs: &Arc<LibSet>,
    blocks: &[String],
) -> Result<(BitIr, Db), Diagnostic> {
    let dp = DatapathKnobs::from_values(&env.knobs)?;
    let dont_use = DontUse::from_knobs(&env.knobs)
        .map_err(|d| sc_kernel::fail_in(env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| sc_kernel::fail_in(env, d, "reading the usable library"))?;
    let from = WordSubject {
        ir: word.ir.clone(),
        regions: word.regions(),
        onehot_conflicts: 1000,
    };
    let base = from.regions.len();
    let opts = LowerOpts::in_flow(dp, base);
    let mut lower = Lower::new(libs, &lib, &from.regions, base, opts);
    let refinement = LowerRefinement::default();
    let made = run_transition(env, &mut lower, &from, &refinement);
    for d in refinement.take_rest() {
        env.emit(d);
    }
    let (lowered, _) = made?;
    let before = lowered.ir.clone();
    let mut db = Db::from_snapshot(&word.db().snapshot());
    {
        let mut t = db.begin();
        t.set_libs((**libs).clone())
            .map_err(|e| Diagnostic::new(SYN1510, format!("the library set does not set: {e}")))?;
        for (k, (name, record)) in lower.rest.regions.iter().enumerate() {
            let id = t.add_dp_region_with(name, *record);
            if let Some(a) = lower.rest.region_addends.get(k).filter(|a| !a.is_empty()) {
                t.set_dp_addends(id, a.clone()).map_err(Diagnostic::from)?;
            }
        }
        t.set_extension(Arc::new(before.clone()))
            .map_err(Diagnostic::from)?;
        for name in blocks {
            sc_db::set_block(&mut t, name).map_err(Diagnostic::from)?;
        }
        if let Some((text, name)) = sdc {
            let cmds = sdc::read(text, name)?;
            t.add_constraints(name, "default", cmds)
                .map_err(Diagnostic::from)?;
        }
        let _ = t.commit("pass.datapath");
    }
    Ok((before, db))
}

/// Removes the nodes of `ir` that nothing reads and takes the roles on them off their regions
/// (`sc_synth::arith`: the unread outputs, then the operands on dead nodes), as the stage `dce`
/// does, and stores the result as the Bit IR of `db`. The notes of the prune are not printed.
fn prune_unread(db: &mut Db, mut ir: BitIr) -> Result<BitIr, Diagnostic> {
    let dead = ir.unread_nodes()?;
    ir.kill_nodes(&dead)?;
    let _ = sc_synth::arith::prune_unread_outputs(&mut ir);
    let _ = sc_synth::arith::prune_unread_operands(&mut ir);
    let mut t = db.begin();
    t.set_extension(Arc::new(ir.clone()))
        .map_err(Diagnostic::from)?;
    let _ = t.commit("pass.datapath.prune");
    Ok(ir)
}

/// Runs `word(lower),bit(datapath)` (the pass takes the options of the knobs `datapath.*`) on
/// the Word IR `word`: the lowering marks the adders, the constraints `sdc` (the text and its
/// name; none if `None`) and the library set `libs` are in the database the pass reads, and the
/// architecture it chooses is in the Bit IR and the region records of the result.
///
/// # Errors
/// `SYN1501` to `SYN1505` and `SYN1507` for the pipeline (`SYN1504` for an option that is no knob
/// of `datapath`; a `block=<module>` word of the line marks that module as a block), `SYN1509` and the codes of the SDC reader for the constraints, `SYN1510` for
/// the library set, and whatever the runner, the lowering and the pass raise.
pub(crate) fn run_datapath(
    word: &WordText,
    pipeline: &str,
    sdc: Option<(&str, &str)>,
    libs: &Arc<LibSet>,
) -> Result<Datapathed, Diagnostic> {
    let (pipeline, extras) = split_extras(pipeline);
    let blocks = extras.blocks;
    let spec = datapath_spec(&pipeline)?;
    let mut env = datapath_env();
    for (k, v) in &extras.knobs {
        set_knob(&mut env, k, v);
    }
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
    let (mut before, mut db) = lower_into_db(&mut env, word, sdc, libs, &blocks)?;
    if extras.prune {
        before = prune_unread(&mut db, before)?;
    }
    // The body of the stage `datapath`.
    let out = choose_architectures(&mut env, &mut db)?;
    let after = db
        .snapshot()
        .design
        .ext::<BitIr>(&sc_bit::BIT)
        .cloned()
        .unwrap_or_else(|| before.clone());
    let mut lines = report_lines(&mut env, &out);
    lines.extend(record_lines(&db));
    Ok(Datapathed {
        before,
        after,
        db,
        lines,
        out,
    })
}
