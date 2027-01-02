//! The pass test host of `datapath` and `tree_arrival`: [`run_datapath`] runs
//! `word(lower),bit(datapath)`, `word(lower),bit(tree_arrival)` or
//! `word(lower),bit(tree_arrival,datapath)` on a Word IR text: the lowering marks the adders and
//! the sum regions, `tree_arrival` builds the counter trees again from the arrival times of a
//! trial map and `datapath` chooses the architecture of the adders, against the library set of
//! the case and the constraints of its `SDC:` file.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_bit::BitIr;
use craft_db::{Db, LibSet};
use craft_pass::{IrKind, Item, PassSpec, Pipeline, run_transition};
use sc_synth::codes::{SYN1501, SYN1503, SYN1504, SYN1507, SYN1510};

use crate::sdc;
use sc_synth::host::{WordText, host_env};
use sc_synth::{
    DatapathKnobs, DontUse, Lower, LowerOpts, LowerRefinement, MapKnobs, MatchLib, WordSubject,
};

use sc_opt::datapath::tree::{TreeArrival, TreeOut, rebuild_trees_of};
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
        let mut out = craft_bit::text::print(&self.after, &self.db.snapshot().design);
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
pub(crate) fn datapath_env() -> craft_kernel::Env {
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
pub(crate) fn set_knob(env: &mut craft_kernel::Env, name: &str, v: &str) {
    use craft_api::knob::KnobValue;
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

/// The passes of the Bit IR segment of `pipeline`, which has to be `word(lower),bit(datapath)`,
/// `word(lower),bit(tree_arrival)` or `word(lower),bit(tree_arrival,datapath)`.
fn datapath_spec(pipeline: &str) -> Result<Vec<PassSpec>, Diagnostic> {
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
    let [Item::Pass(lower)] = &first[..] else {
        return Err(shape());
    };
    let mut specs: Vec<&PassSpec> = Vec::new();
    let second: &[Item] = second;
    for item in second {
        let Item::Pass(spec) = item else {
            return Err(shape());
        };
        specs.push(spec);
    }
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    let known = [
        &[Datapath::META.name][..],
        &[TreeArrival::META.name][..],
        &[TreeArrival::META.name, Datapath::META.name][..],
    ];
    if lower.name != "lower" || !known.contains(&&names[..]) {
        let wrong = if lower.name == "lower" {
            specs
                .iter()
                .find(|s| s.name != Datapath::META.name && s.name != TreeArrival::META.name)
                .or(specs.last())
                .copied()
                .unwrap_or(lower)
        } else {
            lower
        };
        return Err(Diagnostic::new(
            SYN1503,
            format!(
                "pipeline `{pipeline}`, column {}: `{}` is no pass of this pipeline, which is `word(lower),bit(datapath)`, `word(lower),bit(tree_arrival)` or `word(lower),bit(tree_arrival,datapath)`",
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
    Ok(specs.into_iter().cloned().collect())
}

/// The lines of the report: the notes of the pass (`SYN14xx`; the trial map and the timer note
/// their own things) and one line for each region.
fn report_lines(
    env: &mut craft_kernel::Env,
    out: &DatapathOut,
    tree: Option<&TreeOut>,
) -> Vec<String> {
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
    if let Some(t) = tree {
        let skipped: Vec<String> = t.skipped.iter().map(|(k, v)| format!("{v} {k}")).collect();
        lines.push(format!(
            "tree: {} regions, {} sites, {} rebuilt, {} kept_no_gain, {} checked, {} open, {} full adders, {} half adders, skipped: {}",
            t.regions,
            t.sites,
            t.rebuilt,
            t.kept_no_gain,
            t.checked,
            t.check_open,
            t.full_adders,
            t.half_adders,
            if skipped.is_empty() {
                "none".to_owned()
            } else {
                skipped.join(", ")
            }
        ));
        for r in &t.report {
            lines.push(format!(
                "tree {}: dadda {:.1} ps, planned {:.1} ps, {}",
                r.region,
                r.dadda_ps,
                r.planned_ps,
                if r.rebuilt { "rebuilt" } else { "kept" }
            ));
        }
    }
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
    use craft_core::names::NameLookup as _;
    let snap = db.snapshot();
    let d = &snap.design;
    let bit = d.ext::<BitIr>(&craft_bit::BIT);
    let mut lines = Vec::new();
    for r in 0..d.dp_regions.len() {
        let id = craft_core::id::DpRegionId::new(r);
        let Some(rec) = d.dp_regions.record(id) else {
            continue;
        };
        let name =
            |x: craft_core::id::DpRegionId| d.name(*d.dp_regions.name.get(x.raw())).to_owned();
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
    env: &mut craft_kernel::Env,
    word: &WordText,
    sdc: Option<(&str, &str)>,
    libs: &Arc<LibSet>,
    blocks: &[String],
) -> Result<(BitIr, Db), Diagnostic> {
    let dp = DatapathKnobs::from_values(&env.knobs)?;
    let dont_use = DontUse::from_knobs(&env.knobs)
        .map_err(|d| craft_kernel::fail_in(env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| craft_kernel::fail_in(env, d, "reading the usable library"))?;
    let from = WordSubject {
        ir: word.ir.clone(),
        regions: word.regions(),
        onehot_conflicts: 1000,
    };
    let base = from.regions.len();
    let opts = LowerOpts::in_flow(dp.array_marks, base);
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
            craft_db::set_block(&mut t, name).map_err(Diagnostic::from)?;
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
    let specs = datapath_spec(&pipeline)?;
    let mut env = datapath_env();
    for (k, v) in &extras.knobs {
        set_knob(&mut env, k, v);
    }
    // The options of both passes are the knobs `datapath.*` of the run.
    for spec in &specs {
        for (k, v) in &spec.options {
            let knob = format!("datapath.{k}");
            if !DatapathKnobs::defs().iter().any(|d| d.name == knob) {
                return Err(Diagnostic::new(
                    SYN1504,
                    format!(
                        "column {}: `{}` has no option `{k}`",
                        spec.column, spec.name
                    ),
                ));
            }
            env.knobs.insert(knob, v.clone());
        }
    }
    let has = |name: &str| specs.iter().any(|s| s.name == name);
    let (mut before, mut db) = lower_into_db(&mut env, word, sdc, libs, &blocks)?;
    if extras.prune {
        before = prune_unread(&mut db, before)?;
    }
    // The body of the stage `datapath`: the counter trees, then the adders.
    let tree = if has(TreeArrival::META.name) {
        Some(rebuild_trees_of(&mut env, &mut db)?)
    } else {
        None
    };
    let out = if has(Datapath::META.name) {
        choose_architectures(&mut env, &mut db)?
    } else {
        DatapathOut::default()
    };
    let after = db
        .snapshot()
        .design
        .ext::<BitIr>(&craft_bit::BIT)
        .cloned()
        .unwrap_or_else(|| before.clone());
    let mut lines = report_lines(&mut env, &out, tree.as_ref());
    lines.extend(record_lines(&db));
    if tree.is_some() {
        lines.extend(depth_lines(&after));
    }
    Ok(Datapathed {
        before,
        after,
        db,
        lines,
        out,
    })
}

/// One line for each input port name of the top module: the most gates (AND and XOR rows) on a
/// path from a bit of that input to an output port, so a case can check how deep a late row
/// goes into a counter tree.
fn depth_lines(ir: &BitIr) -> Vec<String> {
    use craft_bit::{BitPortDir, Lit, NodeId, NodeKind};
    use std::collections::{BTreeMap, HashMap, HashSet};
    fn depth(
        ir: &BitIr,
        from: &HashSet<u32>,
        n: NodeId,
        memo: &mut HashMap<u32, Option<u32>>,
    ) -> Option<u32> {
        if from.contains(&n.raw()) {
            return Some(0);
        }
        if let Some(d) = memo.get(&n.raw()) {
            return *d;
        }
        let d = if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            ir.fanins(n)
                .iter()
                .filter_map(|f| depth(ir, from, f.node(), memo))
                .max()
                .map(|x| x + 1)
        } else {
            None
        };
        memo.insert(n.raw(), d);
        d
    }
    let Some(&m) = ir.modules().first() else {
        return Vec::new();
    };
    let mut inputs: BTreeMap<String, HashSet<u32>> = BTreeMap::new();
    let mut outs: Vec<NodeId> = Vec::new();
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        let node = Lit::from_raw(info.driver).node();
        match info.dir {
            BitPortDir::In => {
                inputs
                    .entry(ir.str(info.name).to_owned())
                    .or_default()
                    .insert(node.raw());
            }
            BitPortDir::Out => outs.push(node),
            _ => {}
        }
    }
    inputs
        .iter()
        .map(|(name, from)| {
            let mut memo = HashMap::new();
            let d = outs
                .iter()
                .filter_map(|o| depth(ir, from, *o, &mut memo))
                .max();
            format!(
                "depth from input {name}: {}",
                d.map_or_else(|| "-".to_owned(), |x| x.to_string())
            )
        })
        .collect()
}
