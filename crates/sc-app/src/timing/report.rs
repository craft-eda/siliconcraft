//! `timing.report`: the summary, the worst paths and the metrics of the timer.

use std::fmt::Write as _;
use std::io::BufWriter;
use std::io::Write as _;
use std::path::Path as FsPath;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_timing::codes::{CLAMPED_PATHS, INVARIANT, REPORT_DIR, REPORT_PARAM};
use sc_timing::path::Path;
use sc_timing::path::{Check, PathClass, PathGroup};
use sc_timing::report::ReportOpts;
use sc_timing::report::summary::{Histogram, SummaryView, histogram, summary_text};
use sc_timing::report::text::path_text;
use sc_timing::{El, PathFilter, Scenario, Timer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::query::{CheckParam, path_out};
use super::summary::{ScenarioFigures, scenario_figures};
use super::{KNOBS, one_scenario_of, scenario_of, timer};
use crate::registry::Registry;

/// The most decimals a text report takes.
const MAX_DIGITS: u32 = 12;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ReportCmd));
}

/// The parameters of `timing.report`. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per output file or table column, as the command line has"
)]
pub struct ReportParams {
    /// The directory the report files are written into. It is created if it is missing.
    pub out_dir: String,
    /// Whether `summary.txt` is written.
    pub summary: bool,
    /// Whether `paths.txt` is written.
    pub paths_txt: bool,
    /// Whether `paths.json` is written.
    pub paths_json: bool,
    /// The number of setup paths and of hold paths in `paths.txt` and `paths.json`. With
    /// neither file selected no path is walked and the number has no effect.
    pub paths: u32,
    /// The most paths one endpoint gives, at least 1. It takes the place of the knob
    /// `timing.paths_per_endpoint` in this command, which does not read the knob.
    pub paths_per_endpoint: u32,
    /// Whether a path has its points: the pins and nets from the startpoint to the endpoint.
    /// Without them no point, name or cell string is made, `paths.json` has an empty `points`
    /// list and `paths.txt` has the launch, capture and total rows only.
    pub points: bool,
    /// The number of decimals of the numbers in the text files, at most 12. There is no
    /// default.
    pub digits: u32,
    /// Whether the path tables have a `Fanout` column.
    pub fanout: bool,
    /// Whether the path tables have a `Cap` column.
    pub cap: bool,
    /// Whether the path tables have `(net)` rows.
    pub nets: bool,
    /// Whether `endpoint_slacks.tsv` is written and with which checks: the worst slack of every
    /// timed endpoint, independent of `paths`.
    pub endpoint_slacks: EndpointSlacks,
    /// The edges of the slack histogram in ps, ascending. There is one more bin than edges; no
    /// edge gives one bin with every endpoint.
    pub slack_bins: Vec<f64>,
    /// The name of a scenario (`timing.scenarios`). Without it the figures are the worst over
    /// the scenarios, and the paths of each check are those of the scenario with the worst
    /// slack for it.
    #[serde(default)]
    pub scenario: Option<String>,
}

/// The checks of `endpoint_slacks.tsv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EndpointSlacks {
    /// No file.
    None,
    /// A column with the worst setup slack.
    Setup,
    /// A column with the worst setup slack and one with the worst hold slack.
    SetupHold,
}

/// The output of `timing.report`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Reported {
    /// The directory, as given.
    pub out_dir: String,
    /// The files written, in the directory.
    pub files: Vec<String>,
    /// The number of endpoints of the design.
    pub endpoints: u64,
    /// The number of endpoints with a setup slack.
    pub timed_setup: u64,
    /// The number of endpoints with a hold slack.
    pub timed_hold: u64,
    /// The number of setup paths written.
    pub setup_paths: u64,
    /// The number of hold paths written.
    pub hold_paths: u64,
    /// The number of points made for paths: 0 without `points` or without a path file.
    pub points: u64,
    /// The number of path walks the report made: with neither `paths.txt` nor `paths.json`
    /// selected, 0, or 2 (the worst path of each check) when estimate mode found a gain above
    /// the fit range.
    pub walks: u64,
    /// The worst setup slack of the design in ps, `null` without a timed endpoint (the metric
    /// `timing.wns.setup`).
    pub setup_wns_ps: Option<f64>,
    /// The total negative setup slack of the design in ps.
    pub setup_tns_ps: f64,
    /// The setup endpoints with a negative slack.
    pub violating: u64,
    /// The worst hold slack of the design in ps, `null` without a timed endpoint.
    pub hold_wns_ps: Option<f64>,
    /// The total negative hold slack of the design in ps.
    pub hold_tns_ps: f64,
    /// The hold endpoints with a negative slack.
    pub hold_violating: u64,
    /// With more than one scenario: the figures of each scenario in scenario order. Absent with
    /// one scenario.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scenarios: Vec<ScenarioFigures>,
}

/// A count for a metric. Metrics are `f64`; the counts are far below 2^53.
#[allow(clippy::cast_precision_loss, reason = "a count for reporting")]
fn as_f64(n: u64) -> f64 {
    n as f64
}

/// A clock name for a metric name: a backslash is written as two, and a dot as a backslash
/// and a dot.
pub(super) fn escape(name: &str) -> String {
    name.replace('\\', "\\\\").replace('.', "\\.")
}

fn bad(name: &str, why: &str) -> Diagnostic {
    Diagnostic::new(REPORT_PARAM, format!("`{name}` {why}"))
}

fn check_params(p: &ReportParams) -> Result<(), Diagnostic> {
    if p.paths_per_endpoint == 0 {
        return Err(bad(
            "paths_per_endpoint",
            "is 0, and a report takes at least 1",
        ));
    }
    if p.digits > MAX_DIGITS {
        return Err(bad(
            "digits",
            &format!("is {}, and a report takes at most {MAX_DIGITS}", p.digits),
        ));
    }
    for (i, e) in p.slack_bins.iter().enumerate() {
        if !e.is_finite() {
            return Err(bad(
                "slack_bins",
                &format!("holds {e} at position {i}, which is not a finite number"),
            ));
        }
        if i > 0 && p.slack_bins[i - 1] >= *e {
            return Err(bad(
                "slack_bins",
                &format!(
                    "is not ascending: {} at position {} is not below {e}",
                    p.slack_bins[i - 1],
                    i - 1
                ),
            ));
        }
    }
    Ok(())
}

/// The files of a report, as they are named when they are done.
const SUMMARY: &str = "summary.txt";
const PATHS_TXT: &str = "paths.txt";
const PATHS_JSON: &str = "paths.json";
const SLACKS: &str = "endpoint_slacks.tsv";

/// The name a file has while it is written.
fn tmp_name(name: &str) -> String {
    format!("{name}.tmp")
}

fn cannot_write(name: &str, shown: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(REPORT_DIR, format!("cannot write {name} in {shown}: {e}"))
}

/// The walked paths of one check that pass a pin estimate mode computed with a gain above the
/// fit range (an overloaded stage, `TIM0718`): how many of how many, the worst of them, and whether it is the worst path of the
/// check.
#[derive(Default)]
struct Clamped {
    walked: usize,
    count: usize,
    worst: Option<String>,
    worst_is_first: bool,
}

impl Clamped {
    /// Counts `path`, the next path of the check in slack order.
    ///
    /// # Errors
    /// The error of the load of the pin in scenario `sc`.
    fn see(&mut self, t: &Timer, sc: Scenario, path: &Path) -> Result<(), Diagnostic> {
        self.walked += 1;
        let Some(&v) = path.clamped.first() else {
            return Ok(());
        };
        self.count += 1;
        if self.worst.is_none() {
            self.worst_is_first = self.walked == 1;
            let load = t
                .driven_load(sc, v)?
                .map(|l| format!(", load {l} fF"))
                .unwrap_or_default();
            self.worst = Some(format!(
                "endpoint `{}`, slack {:.1} ps, first overloaded stage: pin `{}` (cell {}{load})",
                path.endpoint_name,
                path.slack,
                t.name(v),
                t.cell_name(v).unwrap_or_else(|| "none".to_owned()),
            ));
        }
        Ok(())
    }

    /// The warning of the check, if a walked path passes a clamped pin.
    fn note(&self, check: &str) -> Option<Diagnostic> {
        let worst = self.worst.as_ref()?;
        Some(Diagnostic::new(
            CLAMPED_PATHS,
            format!(
                "{} of the {} {check} paths walked pass a stage whose gain lies above the fit \
                 range, where estimate mode clamps; their slack is not a bound; worst: {worst}",
                self.count, self.walked
            ),
        ))
    }

    /// The line of the summary when the worst path of the check is one of them.
    fn summary(&self, check: &str) -> Option<String> {
        if !self.worst_is_first {
            return None;
        }
        self.worst.as_ref().map(|w| {
            format!("{check}: {w}; the gain lies above the fit range, the slack is not a bound")
        })
    }
}

/// The files of one report. Only the selected ones exist: nothing is opened, built or kept for
/// the others.
///
/// `paths.txt` and `paths.json` are written one path at a time. The bytes are those of the
/// whole texts: the paths of one check are joined by an empty line, the two checks by a line
/// break, and the JSON is `serde_json::to_string_pretty` of a `{setup, hold}` object with a
/// final line break.
///
/// Every file is written under a `.tmp` name and put in place by [`Files::commit`], which runs
/// only after the summary is made. A report that fails on the way (a walk error, a full disk, a
/// summary error) leaves the files of an earlier report as they were, and the `.tmp` files are
/// removed when this is dropped.
struct Files {
    txt: Option<BufWriter<std::fs::File>>,
    json: Option<BufWriter<std::fs::File>>,
    dir: std::path::PathBuf,
    shown: String,
    /// The names of the files written under their `.tmp` name, in the order of the report.
    written: Vec<&'static str>,
}

impl Drop for Files {
    fn drop(&mut self) {
        // After a commit the files are gone already; a failed removal is not an error.
        for name in [SUMMARY, PATHS_TXT, PATHS_JSON, SLACKS] {
            let _ = std::fs::remove_file(self.dir.join(tmp_name(name)));
        }
    }
}

type Slacks<'a> = &'a [(usize, f64)];

impl Files {
    /// Opens the path files that are selected and writes the start of `paths.json`.
    fn create(dir: &FsPath, shown: &str, txt: bool, json: bool) -> Result<Files, Diagnostic> {
        let open = |name: &str| {
            std::fs::File::create(dir.join(tmp_name(name)))
                .map(BufWriter::new)
                .map_err(|e| cannot_write(name, shown, &e))
        };
        let mut files = Files {
            txt: None,
            json: None,
            dir: dir.to_owned(),
            shown: shown.to_owned(),
            written: Vec::new(),
        };
        if txt {
            files.txt = Some(open(PATHS_TXT)?);
            files.written.push(PATHS_TXT);
        }
        if json {
            files.json = Some(open(PATHS_JSON)?);
            files.written.push(PATHS_JSON);
        }
        files.json_put("{\n")?;
        Ok(files)
    }

    fn put(
        w: &mut Option<BufWriter<std::fs::File>>,
        name: &str,
        shown: &str,
        s: &str,
    ) -> Result<(), Diagnostic> {
        match w {
            Some(w) => w
                .write_all(s.as_bytes())
                .map_err(|e| cannot_write(name, shown, &e)),
            None => Ok(()),
        }
    }

    fn txt_put(&mut self, s: &str) -> Result<(), Diagnostic> {
        Self::put(&mut self.txt, PATHS_TXT, &self.shown, s)
    }

    fn json_put(&mut self, s: &str) -> Result<(), Diagnostic> {
        Self::put(&mut self.json, PATHS_JSON, &self.shown, s)
    }

    /// The paths of one check, and the number written. Peak memory: one `Path` with its text
    /// and its JSON, whatever `n` is; the walk is serial. The text of a path is made only for
    /// `paths.txt` and its JSON only for `paths.json`. `clamped` counts the paths through pins
    /// computed with a clamped estimate query.
    #[allow(
        clippy::too_many_arguments,
        reason = "the timer, the query, the formats and the clamp count of one section"
    )]
    fn section(
        &mut self,
        t: &mut sc_timing::Timer,
        n: usize,
        f: &PathFilter,
        check: CheckParam,
        opts: ReportOpts,
        key: &str,
        sc: Scenario,
        clamped: &mut Clamped,
    ) -> Result<usize, Diagnostic> {
        self.json_put(&format!("  \"{key}\": ["))?;
        let mut first = true;
        let count = t.critical_paths_each(sc, n, f, &mut |t, path| {
            clamped.see(t, sc, &path)?;
            if self.txt.is_some() {
                if !first {
                    self.txt_put("\n")?;
                }
                self.txt_put(&path_text(&path, &opts))?;
            }
            if self.json.is_some() {
                let one =
                    serde_json::to_string_pretty(&path_out(t, check, &path)).map_err(|e| {
                        Diagnostic::new(INVARIANT, format!("cannot encode paths.json: {e}"))
                    })?;
                self.json_put(if first { "\n" } else { ",\n" })?;
                // Indent to the depth of the array elements, as the pretty printer does. A
                // string holds no raw line break, so the lines are those of the layout.
                for (i, line) in one.lines().enumerate() {
                    if i > 0 {
                        self.json_put("\n")?;
                    }
                    self.json_put("    ")?;
                    self.json_put(line)?;
                }
            }
            first = false;
            Ok(())
        })?;
        self.json_put(if first { "]" } else { "\n  ]" })?;
        Ok(count)
    }

    /// Between the setup and the hold paths.
    fn between(&mut self) -> Result<(), Diagnostic> {
        self.txt_put("\n")?;
        self.json_put(",\n")
    }

    /// Ends `paths.json` and flushes the path files.
    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.json_put("\n}\n")?;
        for (w, name) in [(&mut self.txt, PATHS_TXT), (&mut self.json, PATHS_JSON)] {
            if let Some(w) = w {
                w.flush().map_err(|e| cannot_write(name, &self.shown, &e))?;
            }
        }
        Ok(())
    }

    /// Writes `endpoint_slacks.tsv` under its `.tmp` name: a header line, then one line per
    /// endpoint that has a slack in a selected check, in the order of `Timer::endpoints`: the
    /// name and the slack in ps, separated by tabs, a column per selected check and an empty
    /// field for a check the endpoint has no slack in. `setup` and `hold` are the lists of
    /// `Timer::endpoint_slacks` (index in `Timer::endpoints`, ascending, and slack); `hold` is
    /// `None` when only setup is selected. A slack is the shortest text that reads back to the
    /// same bits (Rust `Display`), `-0.0` as `0`. Memory: one line; the lists are those the
    /// histograms need.
    #[allow(
        clippy::many_single_char_names,
        reason = "the two merge cursors and the two list entries of one loop"
    )]
    fn write_slacks(
        &mut self,
        t: &sc_timing::Timer,
        setup: Slacks,
        hold: Option<Slacks>,
    ) -> Result<(), Diagnostic> {
        let f = std::fs::File::create(self.dir.join(tmp_name(SLACKS)))
            .map_err(|e| cannot_write(SLACKS, &self.shown, &e))?;
        self.written.push(SLACKS);
        let mut w = BufWriter::new(f);
        let both = hold.is_some();
        let hold = hold.unwrap_or(&[]);
        let mut line = String::from(if both {
            "endpoint\tsetup_slack_ps\thold_slack_ps\n"
        } else {
            "endpoint\tsetup_slack_ps\n"
        });
        let (mut i, mut j) = (0, 0);
        loop {
            w.write_all(line.as_bytes())
                .map_err(|e| cannot_write(SLACKS, &self.shown, &e))?;
            line.clear();
            let ei = match (setup.get(i), hold.get(j)) {
                (Some(a), Some(b)) => a.0.min(b.0),
                (Some(a), None) => a.0,
                (None, Some(b)) => b.0,
                (None, None) => break,
            };
            let field = |list: Slacks, k: &mut usize, out: &mut String| {
                out.push('\t');
                if let Some(x) = list.get(*k).filter(|x| x.0 == ei) {
                    let _ = write!(out, "{}", x.1 + 0.0);
                    *k += 1;
                }
            };
            let _ = write!(line, "{}", t.name(t.endpoints()[ei].vertex));
            field(setup, &mut i, &mut line);
            if both {
                field(hold, &mut j, &mut line);
            }
            line.push('\n');
        }
        w.flush()
            .map_err(|e| cannot_write(SLACKS, &self.shown, &e))?;
        Ok(())
    }

    /// Writes `summary.txt` under its `.tmp` name when there is a summary, then puts the files
    /// written in place and returns their names.
    fn commit(mut self, summary: Option<&str>) -> Result<Vec<String>, Diagnostic> {
        if let Some(text) = summary {
            std::fs::write(self.dir.join(tmp_name(SUMMARY)), text)
                .map_err(|e| cannot_write(SUMMARY, &self.shown, &e))?;
            self.written.insert(0, SUMMARY);
        }
        for name in &self.written {
            std::fs::rename(self.dir.join(tmp_name(name)), self.dir.join(name))
                .map_err(|e| cannot_write(name, &self.shown, &e))?;
        }
        Ok(self.written.iter().map(|n| (*n).to_owned()).collect())
    }
}

struct ReportCmd;

impl Command<Ctx> for ReportCmd {
    type Params = ReportParams;
    type Output = Reported;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.report",
            "Write the timing summary and the worst paths",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS,
            &[],
        )
        .with_description(
            "Runs the timer on the committed design and writes the selected files into `out_dir`: `summary.txt`, `paths.txt`, `paths.json` and `endpoint_slacks.tsv`.\n\n\
            `summary.txt` has the endpoint counts, then for setup and hold a table per capture clock with the worst slack (WNS), the total negative slack (TNS, summed in fixed point at 2^-20 ps) and the number of violating endpoints, for all paths and split into `reg_to_reg`, `in_to_reg`, `reg_to_out` and `in_to_out`, and a slack histogram with the bins `slack_bins`. The tag of a path says whether it started at an input port, so every launch clock, launch edge and start kind at an endpoint is a path of its own with its own class and capture clock. An endpoint is counted once in each class row it has a path in, with its worst slack there, and once in the row for all classes with its worst slack. `paths.txt` has the worst `paths` setup paths and hold paths, rounded to `digits` decimals. `fanout`, `cap` and `nets` switch columns and rows. `paths.json` has the same paths with exact values.\n\n\
            Each file is written only when it is selected, and nothing for an unselected file is built: `summary` selects `summary.txt`, `paths_txt` selects `paths.txt`, `paths_json` selects `paths.json`. With neither path file no path is walked, so no point, name or cell string is made, and `paths` has no effect, except that the worst path of each check is walked when estimate mode found an overloaded stage (below); the path notes `TIM0705` and `TIM0706` are raised only when paths are walked. The text of a path is made only for `paths.txt` and its JSON only for `paths.json`. With `points` false a path has no points: no point, name or cell string is made (`paths.json` has an empty `points` list and `paths.txt` has no pin rows), while the launch, capture, times, slack and the estimated cell views stay. The metrics are recorded whatever is selected.\n\n\
            In `timing.delay_calc = estimate` a query whose gain lies above the fit range (an overloaded stage) is clamped to the top of the range, so the slack of a path that passes such a pin is not a bound. Each check whose walked paths (the reported ones, or the worst one when no path of the check is walked: no path file, or `paths` 0) pass such a pin gets one `TIM0718` warning with the count, the worst of those paths and its first overloaded stage (pin, cell and load), a path in `paths.txt` lists its overloaded pins, and when the worst path of a check is one of them `summary.txt` says so on a `Clamped worst path` line. Gains below the range, slews clipped to it and the zero-load query of a driving cell (`TIM0303` counts them all) do not count.\n\n\
            `endpoint_slacks` selects `endpoint_slacks.tsv`: `none` writes no file, `setup` the worst setup slack of every endpoint that has one, `setup_hold` also the worst hold slack. It is read from the timed graph without a path walk and does not depend on `paths`. The first line is `endpoint<TAB>setup_slack_ps` (`endpoint<TAB>setup_slack_ps<TAB>hold_slack_ps` for `setup_hold`); each further line is the endpoint pin or port name and the slacks in ps, separated by tabs, in the order of the timer's endpoints (the order of the design, the same in every run). An endpoint with a slack in one check only has an empty field for the other; an endpoint with none has no line. A slack is the shortest decimal text that reads back to the same bits, `-0.0` is written `0`. The setup slack is that of the first setup path of the endpoint. The file is written line by line from the lists the histograms need, so it adds one line of memory.\n\n\
            Endpoints with no slack for a check are not timed for it: no capture clock (`TIM0501`), no launch (`TIM0505`), only the other check (`TIM0503`) or behind a latch whose time borrowing did not settle (`TIM0507`). They are counted in `summary.txt` and raised as notes, and they never enter WNS or TNS. Fewer paths than `paths` is a note (`TIM0706`), and a path whose endpoint has no check of its own for its required time has no capture (`TIM0705`). At most `paths_per_endpoint` paths come from one endpoint; the param replaces the knob `timing.paths_per_endpoint`, which this command does not read.\n\n\
            The metrics are `timing.wns.<check>.<clock>`, `timing.tns.<check>.<clock>` and `timing.violators.<check>.<clock>` for `setup` and `hold` and each capture clock that has a timed endpoint, and `timing.wns.<check>`, `timing.tns.<check>` and `timing.violators.<check>` for the whole design, where every endpoint counts once with its worst slack across the capture clocks. The checks with no capture clock (maximum delays at output ports without an output delay) are the group `timing.wns_unclocked.<check>`, `timing.tns_unclocked.<check>` and `timing.violators_unclocked.<check>`, named `(unclocked)` in `summary.txt`; no clock name gives these metric names. Also `timing.not_timed.<check>` and `timing.slack_hist.<check>.<bin>` (the bins of `slack_bins` from the lowest). A clock name in a metric name has each backslash written as two and each dot as a backslash and a dot, so that the name reads back unambiguously.\n\n\
            With more than one scenario (`timing.scenarios`) the summary, the endpoint slacks and the metrics are the worst over the scenarios, or those of the scenario `scenario` names (an unknown name is `APP1425`); the paths of each check are those of that scenario, or without `scenario` of the scenario with the worst slack for the check, and the header of a path names its scenario. The output lists the figures of each scenario.\n\n\
The command reads the knobs `timing.*` and `wire.*` and changes no design state. With `timing.wire = steiner` the design must be placed (`TIM0404`).",
        )
        .with_examples(const { &[
            Example::flow(
                "Report timing of a small design",
                r#"[knobs.diag.policy]
TIM0303 = "allow"
TIM0304 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "report"
command = "timing.report"
params = { out_dir = "out/help/timing", paths = 2, digits = 3, fanout = true, cap = true, nets = false, summary = true, paths_txt = true, paths_json = true, points = true, paths_per_endpoint = 1, endpoint_slacks = "none", slack_bins = [0.0, 1000.0] }
"#,
            ),
        ]})
        .with_see_also(&["timing.paths", "timing.slack", "io.read_sdc"])
        .with_diagnostics(&["APP1425", "TIM0404", "TIM0501", "TIM0503", "TIM0505", "TIM0507", "TIM0701", "TIM0704", "TIM0705", "TIM0706", "TIM0509", "TIM0510", "TIM0718"])
        .with_outputs(&["out_dir"])
        .with_plain_strings(&["scenario"])
        .with_phases(&["build", "update"])
        .with_summary(&["timing.wns.setup", "timing.tns.setup", "timing.violators.setup"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one step per file and per metric group"
    )]
    fn run(&self, ctx: &mut Ctx, p: ReportParams) -> Result<Reported, Diagnostic> {
        check_params(&p)?;
        let mut t = timer(ctx)?;
        let sc = scenario_of(&t, p.scenario.as_deref())?;
        let setup_sc = one_scenario_of(&mut t, p.scenario.as_deref(), El::Late)?;
        let hold_sc = one_scenario_of(&mut t, p.scenario.as_deref(), El::Early)?;
        t.set_path_points(p.points);
        t.set_paths_per_endpoint(usize::try_from(p.paths_per_endpoint).unwrap_or(usize::MAX));
        let n = usize::try_from(p.paths).unwrap_or(usize::MAX);
        let filter = |el| PathFilter {
            clock: None,
            endpoint: None,
            through: None,
            tag: None,
            el,
        };
        let opts = ReportOpts {
            digits: p.digits,
            fanout: p.fanout,
            cap: p.cap,
            nets: p.nets,
        };
        let dir = FsPath::new(&p.out_dir);
        std::fs::create_dir_all(dir).map_err(|e| {
            Diagnostic::new(
                REPORT_DIR,
                format!("cannot create the report directory {}: {e}", p.out_dir),
            )
        })?;
        let walk = p.paths_txt || p.paths_json;
        let mut out = Files::create(dir, &p.out_dir, p.paths_txt, p.paths_json)?;
        let (mut setup, mut hold) = (0, 0);
        let mut clamped = [Clamped::default(), Clamped::default()];
        if walk {
            setup = out.section(
                &mut t,
                n,
                &filter(El::Late),
                CheckParam::Setup,
                opts,
                "setup",
                setup_sc,
                &mut clamped[0],
            )?;
            for note in t.path_notes() {
                ctx.env.emit(note.clone());
            }
            out.between()?;
            hold = out.section(
                &mut t,
                n,
                &filter(El::Early),
                CheckParam::Hold,
                opts,
                "hold",
                hold_sc,
                &mut clamped[1],
            )?;
            for note in t.path_notes() {
                ctx.env.emit(note.clone());
            }
            out.finish()?;
        }
        if t.overloaded_queries(setup_sc)? + t.overloaded_queries(hold_sc)? > 0 {
            // A check whose paths were not walked (no path file, or `paths` 0): its worst path
            // is walked for the overload only.
            for ((el, one), c) in [(El::Late, setup_sc), (El::Early, hold_sc)]
                .into_iter()
                .zip(clamped.iter_mut())
            {
                if c.walked > 0 {
                    continue;
                }
                for path in t.critical_paths(one, 1, &filter(el))? {
                    c.see(&t, one, &path)?;
                }
            }
        }
        for (check, c) in ["setup", "hold"].into_iter().zip(&clamped) {
            if let Some(d) = c.note(check) {
                ctx.env.emit(d);
            }
        }
        let clamped_lines: Vec<String> = ["setup", "hold"]
            .into_iter()
            .zip(&clamped)
            .filter_map(|(check, c)| c.summary(check))
            .collect();
        let rows = t.summary(sc)?;
        let estimated = {
            let snap = ctx.db.snapshot();
            snap.design
                .libs
                .as_deref()
                .map(|l| sc_timing::timer::estimated_instances(&snap.design, l))
                .unwrap_or_default()
        };
        let names: Vec<String> = t.resolved().clocks.iter().map(|c| c.name.clone()).collect();
        let endpoints = t.endpoints().len();

        let mut timed = [0_usize; 2];
        let mut hists: Vec<Histogram> = Vec::new();
        let mut lists: Vec<Vec<(usize, f64)>> = Vec::new();
        for (i, check) in [Check::Setup, Check::Hold].into_iter().enumerate() {
            let all = t.endpoint_slacks(sc, check.el())?;
            let slacks: Vec<f64> = all.iter().map(|s| s.1).collect();
            timed[i] = slacks.len();
            hists.push(histogram(check, &slacks, &p.slack_bins));
            if p.endpoint_slacks == EndpointSlacks::SetupHold
                || (i == 0 && p.endpoint_slacks == EndpointSlacks::Setup)
            {
                lists.push(all);
            }
        }
        match p.endpoint_slacks {
            EndpointSlacks::None => {}
            EndpointSlacks::Setup => out.write_slacks(&t, &lists[0], None)?,
            EndpointSlacks::SetupHold => out.write_slacks(&t, &lists[0], Some(&lists[1]))?,
        }
        drop(lists);

        // The metrics.
        let mut metric = |name: String, v: f64| ctx.env.events.metric(None, &name, v);
        for r in rows.iter().filter(|r| r.class == PathClass::All) {
            // The checks with no capture clock have metric names of their own, which no
            // clock name can give.
            let (kind, key) = match r.group {
                PathGroup::Clock(c) => (
                    "",
                    format!("{}.{}", r.check.name(), escape(&names[c.0 as usize])),
                ),
                PathGroup::Unclocked => ("_unclocked", r.check.name().to_owned()),
                PathGroup::Total => ("", r.check.name().to_owned()),
            };
            metric(format!("timing.wns{kind}.{key}"), r.wns);
            metric(format!("timing.tns{kind}.{key}"), r.tns);
            metric(
                format!("timing.violators{kind}.{key}"),
                f64::from(r.violators),
            );
        }
        for (i, check) in [Check::Setup, Check::Hold].into_iter().enumerate() {
            metric(
                format!("timing.not_timed.{}", check.name()),
                as_f64((endpoints - timed[i]) as u64),
            );
        }
        for h in &hists {
            for (i, c) in h.counts.iter().enumerate() {
                metric(
                    format!("timing.slack_hist.{}.{i}", h.check.name()),
                    as_f64(*c),
                );
            }
        }

        let summary = p.summary.then(|| {
            summary_text(
                &SummaryView {
                    estimated: &estimated,
                    clamped: &clamped_lines,
                    rows: &rows,
                    clock_names: &names,
                    endpoints,
                    timed,
                    histograms: &hists,
                },
                &opts,
            )
        });
        let files = out.commit(summary.as_deref())?;
        // The figures of the design: the row of every endpoint once, for all classes.
        let total = |check: Check| {
            rows.iter()
                .find(|r| {
                    r.check == check && r.class == PathClass::All && r.group == PathGroup::Total
                })
                .map_or((None, 0.0, 0), |r| {
                    (
                        r.wns.is_finite().then_some(r.wns + 0.0),
                        r.tns + 0.0,
                        r.violators,
                    )
                })
        };
        let (setup_wns_ps, setup_tns_ps, violating) = total(Check::Setup);
        let hold_total = total(Check::Hold);
        Ok(Reported {
            out_dir: p.out_dir,
            files,
            endpoints: endpoints as u64,
            timed_setup: timed[0] as u64,
            timed_hold: timed[1] as u64,
            setup_paths: setup as u64,
            hold_paths: hold as u64,
            points: t.points_built(),
            walks: t.walks(),
            setup_wns_ps,
            setup_tns_ps,
            violating: u64::from(violating),
            hold_wns_ps: hold_total.0,
            hold_tns_ps: hold_total.1,
            hold_violating: u64::from(hold_total.2),
            scenarios: scenario_figures(&mut t)?,
        })
    }
}
