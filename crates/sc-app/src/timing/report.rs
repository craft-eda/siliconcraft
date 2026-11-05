//! `timing.report`: the summary, the worst paths and the metrics of the timer.

use std::io::BufWriter;
use std::io::Write as _;
use std::path::Path as FsPath;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_timing::codes::{INVARIANT, REPORT_DIR, REPORT_PARAM};
use sc_timing::path::{Check, PathClass, PathGroup};
use sc_timing::report::ReportOpts;
use sc_timing::report::summary::{Histogram, SummaryView, histogram, summary_text};
use sc_timing::report::text::path_text;
use sc_timing::{El, PathFilter, Scenario};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::query::{CheckParam, path_out};
use super::{KNOBS, timer};
use crate::registry::Registry;

const SC: Scenario = Scenario(0);

/// The most decimals a text report takes.
const MAX_DIGITS: u32 = 12;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ReportCmd));
}

/// The parameters of `timing.report`. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportParams {
    /// The directory the report files are written into. It is created if it is missing.
    pub out_dir: String,
    /// The number of setup paths and of hold paths in `paths.txt` and `paths.json`.
    pub paths: u32,
    /// The number of decimals of the numbers in the text files, at most 12. There is no
    /// default.
    pub digits: u32,
    /// Whether the path tables have a `Fanout` column.
    pub fanout: bool,
    /// Whether the path tables have a `Cap` column.
    pub cap: bool,
    /// Whether the path tables have `(net)` rows.
    pub nets: bool,
    /// The edges of the slack histogram in ps, ascending. There is one more bin than edges; no
    /// edge gives one bin with every endpoint.
    pub slack_bins: Vec<f64>,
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

/// The three report files, as they are named when they are done.
const FILES: [&str; 3] = ["summary.txt", "paths.txt", "paths.json"];

/// The name a file has while it is written.
fn tmp_name(name: &str) -> String {
    format!("{name}.tmp")
}

fn cannot_write(name: &str, shown: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(REPORT_DIR, format!("cannot write {name} in {shown}: {e}"))
}

/// `paths.txt` and `paths.json`, written one path at a time. The bytes are those of the whole
/// texts: the paths of one check are joined by an empty line, the two checks by a line break,
/// and the JSON is `serde_json::to_string_pretty` of a `{setup, hold}` object with a final line
/// break.
///
/// Every file is written under a `.tmp` name and put in place by [`PathFiles::commit`], which
/// runs only after the summary is made. A report that fails on the way (a walk error, a full
/// disk, a summary error) leaves the files of an earlier report as they were, and the `.tmp`
/// files are removed when this is dropped.
struct PathFiles {
    txt: BufWriter<std::fs::File>,
    json: BufWriter<std::fs::File>,
    dir: std::path::PathBuf,
    shown: String,
}

impl Drop for PathFiles {
    fn drop(&mut self) {
        // After a commit the files are gone already; a failed removal is not an error.
        for name in FILES {
            let _ = std::fs::remove_file(self.dir.join(tmp_name(name)));
        }
    }
}

impl PathFiles {
    /// Opens the two files and writes the start of `paths.json`.
    fn create(dir: &FsPath, shown: &str) -> Result<PathFiles, Diagnostic> {
        let open = |name: &str| {
            std::fs::File::create(dir.join(tmp_name(name)))
                .map(BufWriter::new)
                .map_err(|e| cannot_write(name, shown, &e))
        };
        let mut files = PathFiles {
            txt: open("paths.txt")?,
            json: open("paths.json")?,
            dir: dir.to_owned(),
            shown: shown.to_owned(),
        };
        files.json("{\n")?;
        Ok(files)
    }

    fn put(
        w: &mut BufWriter<std::fs::File>,
        name: &str,
        shown: &str,
        s: &str,
    ) -> Result<(), Diagnostic> {
        w.write_all(s.as_bytes())
            .map_err(|e| cannot_write(name, shown, &e))
    }

    fn txt(&mut self, s: &str) -> Result<(), Diagnostic> {
        Self::put(&mut self.txt, "paths.txt", &self.shown, s)
    }

    fn json(&mut self, s: &str) -> Result<(), Diagnostic> {
        Self::put(&mut self.json, "paths.json", &self.shown, s)
    }

    /// The paths of one check, and the number written. Peak memory: one `Path` with its text
    /// and its JSON, whatever `n` is; the walk is serial.
    fn section(
        &mut self,
        t: &mut sc_timing::Timer,
        n: usize,
        f: &PathFilter,
        check: CheckParam,
        opts: ReportOpts,
        key: &str,
    ) -> Result<usize, Diagnostic> {
        self.json(&format!("  \"{key}\": ["))?;
        let mut first = true;
        let count = t.critical_paths_each(n, f, &mut |t, path| {
            if !first {
                self.txt("\n")?;
            }
            self.txt(&path_text(&path, &opts))?;
            let one = serde_json::to_string_pretty(&path_out(t, check, &path)).map_err(|e| {
                Diagnostic::new(INVARIANT, format!("cannot encode paths.json: {e}"))
            })?;
            self.json(if first { "\n" } else { ",\n" })?;
            // Indent to the depth of the array elements, as the pretty printer does. A string
            // holds no raw line break, so the lines are those of the layout.
            for (i, line) in one.lines().enumerate() {
                if i > 0 {
                    self.json("\n")?;
                }
                self.json("    ")?;
                self.json(line)?;
            }
            first = false;
            Ok(())
        })?;
        self.json(if first { "]" } else { "\n  ]" })?;
        Ok(count)
    }

    /// Between the setup and the hold paths.
    fn between(&mut self) -> Result<(), Diagnostic> {
        self.txt("\n")?;
        self.json(",\n")
    }

    /// Ends `paths.json` and flushes both files.
    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.json("\n}\n")?;
        for (w, name) in [(&mut self.txt, "paths.txt"), (&mut self.json, "paths.json")] {
            w.flush().map_err(|e| cannot_write(name, &self.shown, &e))?;
        }
        Ok(())
    }

    /// Writes `summary.txt` under its `.tmp` name, then puts the three files in place.
    fn commit(self, summary: &str) -> Result<(), Diagnostic> {
        let tmp = |name: &str| self.dir.join(tmp_name(name));
        std::fs::write(tmp("summary.txt"), summary)
            .map_err(|e| cannot_write("summary.txt", &self.shown, &e))?;
        for name in FILES {
            std::fs::rename(tmp(name), self.dir.join(name))
                .map_err(|e| cannot_write(name, &self.shown, &e))?;
        }
        Ok(())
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
            "Runs the timer on the committed design and writes three files into `out_dir`: `summary.txt`, `paths.txt` and `paths.json`.\n\n\
            `summary.txt` has the endpoint counts, then for setup and hold a table per capture clock with the worst slack (WNS), the total negative slack (TNS, summed in fixed point at 2^-20 ps) and the number of violating endpoints, for all paths and split into `reg_to_reg`, `in_to_reg`, `reg_to_out` and `in_to_out`, and a slack histogram with the bins `slack_bins`. The tag of a path says whether it started at an input port, so every launch clock, launch edge and start kind at an endpoint is a path of its own with its own class and capture clock. An endpoint is counted once in each class row it has a path in, with its worst slack there, and once in the row for all classes with its worst slack. `paths.txt` has the worst `paths` setup paths and hold paths, rounded to `digits` decimals. `fanout`, `cap` and `nets` switch columns and rows. `paths.json` has the same paths with exact values.\n\n\
            Endpoints with no slack for a check are not timed for it: no capture clock (`TIM0501`), no launch (`TIM0505`), only the other check (`TIM0503`) or behind a latch whose time borrowing did not settle (`TIM0507`). They are counted in `summary.txt` and raised as notes, and they never enter WNS or TNS. Fewer paths than `paths` is a note (`TIM0706`), and a path whose endpoint has no check of its own for its required time has no capture (`TIM0705`). At most `timing.paths_per_endpoint` paths come from one endpoint.\n\n\
            The metrics are `timing.wns.<check>.<clock>`, `timing.tns.<check>.<clock>` and `timing.violators.<check>.<clock>` for `setup` and `hold` and each capture clock that has a timed endpoint, and `timing.wns.<check>`, `timing.tns.<check>` and `timing.violators.<check>` for the whole design, where every endpoint counts once with its worst slack across the capture clocks. The checks with no capture clock (maximum delays at output ports without an output delay) are the group `timing.wns_unclocked.<check>`, `timing.tns_unclocked.<check>` and `timing.violators_unclocked.<check>`, named `(unclocked)` in `summary.txt`; no clock name gives these metric names. Also `timing.not_timed.<check>` and `timing.slack_hist.<check>.<bin>` (the bins of `slack_bins` from the lowest). A clock name in a metric name has each backslash written as two and each dot as a backslash and a dot, so that the name reads back unambiguously.\n\n\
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
params = { out_dir = "out/help/timing", paths = 2, digits = 3, fanout = true, cap = true, nets = false, slack_bins = [0.0, 1000.0] }
"#,
            ),
        ]})
        .with_see_also(&["timing.paths", "timing.slack", "io.read_sdc"])
        .with_diagnostics(&["TIM0404", "TIM0501", "TIM0503", "TIM0505", "TIM0507", "TIM0701", "TIM0704", "TIM0705", "TIM0706", "TIM0509", "TIM0510"])
        .with_outputs(&["out_dir"])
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
        let mut out = PathFiles::create(dir, &p.out_dir)?;
        let setup = out.section(
            &mut t,
            n,
            &filter(El::Late),
            CheckParam::Setup,
            opts,
            "setup",
        )?;
        for note in t.path_notes() {
            ctx.env.emit(note.clone());
        }
        out.between()?;
        let hold = out.section(
            &mut t,
            n,
            &filter(El::Early),
            CheckParam::Hold,
            opts,
            "hold",
        )?;
        for note in t.path_notes() {
            ctx.env.emit(note.clone());
        }
        out.finish()?;
        let rows = t.summary(SC)?;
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
        for (i, check) in [Check::Setup, Check::Hold].into_iter().enumerate() {
            let slacks: Vec<f64> = t
                .endpoint_slacks(SC, check.el())?
                .into_iter()
                .map(|s| s.1)
                .collect();
            timed[i] = slacks.len();
            hists.push(histogram(check, &slacks, &p.slack_bins));
        }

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

        let summary = summary_text(
            &SummaryView {
                estimated: &estimated,
                rows: &rows,
                clock_names: &names,
                endpoints,
                timed,
                histograms: &hists,
            },
            &opts,
        );
        out.commit(&summary)?;
        Ok(Reported {
            out_dir: p.out_dir,
            files: ["summary.txt", "paths.txt", "paths.json"]
                .map(str::to_owned)
                .to_vec(),
            endpoints: endpoints as u64,
            timed_setup: timed[0] as u64,
            timed_hold: timed[1] as u64,
            setup_paths: setup as u64,
            hold_paths: hold as u64,
        })
    }
}
