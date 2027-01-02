//! The pass test host of `relax_area`: [`run_relax`] runs `word(lower),bit(<first run>,relax_area)`
//! on a Word IR text (a `script=` word of the line gives the script of the pass when it is not
//! the entries of the first run). The lowering marks the adders; the entries before `relax_area` are the
//! first run of the script (`expand_xor` and the commands `balance`, `rewrite`, `refactor`,
//! `resub`, `fraig`, `dc2`, `fx`, each with the knobs of the host); `relax_area` gets the same
//! entries as its script, as the stage `logic_opt` gives them, and reads the constraints and the
//! library set of the case.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_bit::BitIr;
use craft_core::names::NameLookup as _;
use craft_db::{Db, LibSet};
use craft_pass::{IrKind, Item, PassSpec, Pipeline, run_pass_at};
use sc_synth::codes::{SYN1501, SYN1503, SYN1504, SYN1507};
use sc_synth::host::WordText;
use sc_synth::rewrite::RewriteRefinement;
use sc_synth::{BitSubject, DontUse, ExpandXor, MatchLib};

use sc_opt::relax_area::{RelaxArea, Step};

use crate::datapath_host::{datapath_env, lower_into_db, set_knob, split_extras};

/// What [`run_relax`] made.
pub(crate) struct Relaxed {
    /// The Bit IR the lowering made.
    pub(crate) before: BitIr,
    /// The Bit IR after the first run and the pass.
    pub(crate) after: BitIr,
    db: Db,
    lines: Vec<String>,
}

impl Relaxed {
    /// The canonical text of the Bit IR after the pass, then the lines of the run as comments.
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

fn bad(code: craft_api::diag::Code, msg: String) -> Diagnostic {
    Diagnostic::new(code, msg)
}

/// The two segments of `pipeline`: the specs of the first run and the spec of `relax_area`.
fn specs(pipeline: &str) -> Result<Vec<PassSpec>, Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        bad(
            SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    let shape = || {
        bad(
            SYN1507,
            format!("pipeline `{pipeline}` is not `word(lower),bit(<passes>,relax_area)`"),
        )
    };
    let segments = parsed.segments();
    let [(IrKind::Word, first), (IrKind::Bit, second)] = &segments[..] else {
        return Err(shape());
    };
    let [Item::Pass(lower)] = &first[..] else {
        return Err(shape());
    };
    if lower.name != "lower" {
        return Err(bad(
            SYN1503,
            format!("column {}: `{}` is no pass here", lower.column, lower.name),
        ));
    }
    let mut out = Vec::new();
    for i in *second {
        let Item::Pass(p) = i else {
            return Err(shape());
        };
        if let Some((k, _)) = p.options.first() {
            return Err(bad(
                SYN1504,
                format!("column {}: `{}` has no option `{k}`", p.column, p.name),
            ));
        }
        out.push(p.clone());
    }
    if out.last().map(|p| p.name.as_str()) != Some(RelaxArea::META.name) {
        return Err(shape());
    }
    Ok(out)
}

/// The entries of the first run as steps: each command built from the knobs of `env`, numbered by
/// its place among the entries of its name, as the stage numbers them.
fn steps_of(env: &craft_kernel::Env, names: &[&str]) -> Result<Vec<Step>, Diagnostic> {
    let mut seen: Vec<(&str, u32)> = Vec::new();
    let mut out = Vec::new();
    for &name in names {
        let k = seen
            .iter()
            .position(|(n, _)| *n == name)
            .unwrap_or_else(|| {
                seen.push((name, 0));
                seen.len() - 1
            });
        let occurrence = seen[k].1;
        seen[k].1 += 1;
        match Step::build(name, &env.knobs, occurrence, None)? {
            Some(step) => out.push(step),
            None => {
                return Err(bad(
                    SYN1503,
                    format!("`{name}` is no pass of the first run of `relax_area`"),
                ));
            }
        }
    }
    Ok(out)
}

/// The lines of the report of the pass: the gate with its counts, then the regions with slack
/// of their own, the names of the regions that ended and whether the don't-care step was turned
/// on.
fn report_lines(r: &sc_opt::relax_area::RelaxReport, design: &craft_db::Design) -> [String; 2] {
    let ended: Vec<String> = r
        .ended
        .iter()
        .map(|&x| design.name(*design.dp_regions.name.get(x.raw())).to_owned())
        .collect();
    [
        format!(
            "gate {:?}, {} regions ended, {} steps, AND rows {} -> {}",
            r.gate.unwrap_or(sc_opt::relax_area::Gate::NoEndpoint),
            r.ended.len(),
            r.steps.len(),
            r.ands_before,
            r.ands_after
        ),
        format!(
            "regions with their own slack: {} of {}, ended: [{}], don't-care step turned on: {}",
            r.regions_own_slack,
            r.regions_read,
            ended.join(", "),
            r.dc_turned_on
        ),
    ]
}

/// Runs the first run of the script and then `relax_area` on the Word IR `word`, with the
/// constraints `sdc` (the text and its name) and the library set `libs`.
///
/// # Errors
/// `SYN1501` to `SYN1507` for the pipeline and whatever the lowering, the commands and the pass
/// raise.
pub(crate) fn run_relax(
    word: &WordText,
    pipeline: &str,
    sdc: Option<(&str, &str)>,
    libs: &Arc<LibSet>,
) -> Result<Relaxed, Diagnostic> {
    // `script=a,b,c` gives the script of the pass when it is not the entries of the first run.
    let script: Option<Vec<String>> = pipeline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("script="))
        .map(|l| l.split(',').map(str::to_owned).collect());
    let pipeline: String = pipeline
        .split_whitespace()
        .filter(|w| !w.starts_with("script="))
        .collect::<Vec<_>>()
        .join(" ");
    let (pipeline, extras) = split_extras(&pipeline);
    let all = specs(&pipeline)?;
    let names: Vec<&str> = all[..all.len() - 1]
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let again: Vec<&str> = script
        .as_ref()
        .map_or_else(|| names.clone(), |l| l.iter().map(String::as_str).collect());
    let mut env = datapath_env();
    for (k, v) in &extras.knobs {
        set_knob(&mut env, k, v);
    }
    let (before, db) = lower_into_db(&mut env, word, sdc, libs, &extras.blocks)?;
    let snap = db.snapshot();
    let mut subject = BitSubject {
        ir: before.clone(),
        regions: snap.design.dp_regions.clone(),
        libs: snap.design.libs.clone(),
        tops: Vec::new(),
        kept: Vec::new(),
    };
    for step in steps_of(&env, &names)? {
        match step {
            Step::ExpandXor(k) => {
                let mut pass = ExpandXor::default();
                run_pass_at(&mut env, k, &mut pass, &mut subject, &RewriteRefinement)?;
            }
            Step::Command(mut cmd) => {
                let check = cmd.check();
                let at = cmd.occurrence;
                run_pass_at(&mut env, at, &mut *cmd, &mut subject, &check)?;
            }
        }
    }
    let first_run = craft_bit::text::print(&subject.ir, &snap.design);
    let dont_use = DontUse::from_knobs(&env.knobs)
        .map_err(|d| craft_kernel::fail_in(&mut env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| craft_kernel::fail_in(&mut env, d, "reading the usable library"))?;
    let mut pass = RelaxArea::new(&db, Arc::new(lib), steps_of(&env, &again)?);
    run_pass_at(&mut env, 0, &mut pass, &mut subject, &RewriteRefinement)?;
    let (emitted, _) = env.events.take_sorted();
    let mut lines: Vec<String> = emitted
        .into_iter()
        .filter(|(_, _, d)| {
            matches!(
                d.code().as_str(),
                "SYN0934"
                    | "SYN0935"
                    | "SYN0937"
                    | "SYN0938"
                    | "SYN0939"
                    | "SYN0941"
                    | "SYN0947"
                    | "OPT0235"
                    | "OPT0236"
                    | "OPT0237"
            )
        })
        .map(|(_, _, d)| format!("{}: {}", d.code().as_str(), d.message.replace('\n', " ")))
        .collect();
    lines.extend(report_lines(&pass.report, &snap.design));
    let unchanged = craft_bit::text::print(&subject.ir, &snap.design) == first_run;
    lines.push(format!("unchanged by the pass: {unchanged}"));
    Ok(Relaxed {
        before,
        after: subject.ir,
        db,
        lines,
    })
}
