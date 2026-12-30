//! `cargo xtask bench synth-area --design NAME`: our synthesis flow on a pinned design, with the
//! sign-off of the external checker.
//!
//! The flow is `bench/flows/synth-area.toml` behind the three steps that this module writes from
//! the frontend entry of the design (`lib.load`, `read`, `elaborate`). The release `siliconcraft`
//! runs it twice in separate folders; the two netlists must be byte-identical. The netlist is
//! then checked against the RTL by the sign-off (`bench sec`, rIC3), and the area, the cells, the
//! flops and the timing counts are printed next to the row of the reference synthesis. The exit
//! status is zero only if every output of the sign-off is proved. Area and timing are reported,
//! never gated. Needs `nix develop .#synth` (the workers, `SC_IBEX`, `SC_COMMON_CELLS`) with the
//! reference tools `SC_YOSYS` and `SC_RIC3`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::corpus::{Job, Manifest, manifest_jobs, root_name, step_text};
use crate::pinned::{Pinned, pinned_designs};
use crate::pulp::kit::BufferingKit;
use crate::pulp::kit_table::{CONFIG, Config};
use crate::sc_tools::sc_binary;
use crate::sec::SecRow;
use crate::sta_text::{Timing, parse_summary, timing_notes};

/// The flow after the front steps, relative to the workspace root.
pub const FLOW: &str = "bench/flows/synth-area.toml";

/// The setup of one design: what the front steps are made of.
pub(crate) struct Plan {
    pub(crate) job: Job,
    pub(crate) sdc: PathBuf,
    pub(crate) dont_use: Vec<String>,
    /// The `--set` arguments of the buffering knobs.
    pub(crate) buffering: Vec<String>,
}

/// The job of the frontend entry of `listed`, its SDC and the `dont_use` list of its library.
pub(crate) fn plan(root: &Path, listed: &Pinned, cfg: &Config) -> Result<Plan> {
    let entry = listed
        .frontend
        .as_ref()
        .with_context(|| format!("{}: no frontend entry in bench/designs.toml", listed.name))?;
    let bench = root.join(&entry.file);
    let bench = bench.parent().context("manifest folder")?.to_path_buf();
    let text = std::fs::read_to_string(root.join(&entry.file))
        .with_context(|| format!("reading {}", entry.file))?;
    let m = Manifest::parse(&text).with_context(|| entry.file.clone())?;
    let name = root_name(&m.root).with_context(|| format!("{}: root {}", entry.file, m.root))?;
    let dir =
        PathBuf::from(std::env::var_os(&m.root).with_context(|| {
            format!("{} is not set (run inside `nix develop .#synth`)", m.root)
        })?);
    let job = manifest_jobs(&m, name, &dir, &bench)
        .into_iter()
        .find(|p| p.id == entry.id)
        .with_context(|| format!("{}: no design `{}`", entry.file, entry.id))?
        .job;
    let design = cfg
        .design
        .get(&listed.name)
        .with_context(|| format!("{CONFIG}: no design `{}`", listed.name))?;
    let lib = cfg
        .library
        .get(&design.library)
        .with_context(|| format!("{CONFIG}: no library `{}`", design.library))?;
    Ok(Plan {
        job,
        sdc: root.join(&listed.sdc),
        dont_use: lib.dont_use.clone(),
        buffering: BufferingKit {
            tap: Some(crate::pulp::kit::TapKit::of(
                &design.library,
                lib.tap_master.as_deref(),
                lib.tap_distance_um,
                lib.tap_endcap_master.as_deref(),
            )?),
            ..BufferingKit::new(
                &design.library,
                &lib.buffers,
                lib.site.as_deref(),
                crate::pulp::kit::IoLayers::of(
                    &design.library,
                    &lib.io_layers_horizontal,
                    &lib.io_layers_vertical,
                )?,
                Some(crate::pulp::kit_wire::WireRc::of(
                    &format!("library `{}`", design.library),
                    lib.wire_signal,
                    lib.wire_clock,
                )?),
                lib.place_density,
            )?
        }
        // The flow places the design itself with the knob defaults: a pinned input of the
        // viewer gates, so the density of the corpus kit is not set.
        .sets_without_density()?,
    })
}

/// The whole flow text: the front steps of `job` (the library at `sclib`) and the steps of
/// `bench/flows/synth-area.toml`.
pub(crate) fn flow_text(job: &Job, sclibs: &[PathBuf], steps: &str) -> Result<String> {
    flow_text_with(job, sclibs, steps, None)
}

/// [`flow_text`] with the `black_boxes` param of `elaborate`, when given.
pub(crate) fn flow_text_with(
    job: &Job,
    sclibs: &[PathBuf],
    steps: &str,
    black_boxes: Option<&serde_json::Value>,
) -> Result<String> {
    let paths = |v: &[PathBuf]| -> Vec<String> {
        v.iter().map(|p| p.to_string_lossy().into_owned()).collect()
    };
    let load = serde_json::json!({"corner": "tt", "sclib": paths(sclibs)});
    let read = job.read_params();
    let mut elaborate = serde_json::json!({"top": job.top, "parameters": job.parameters});
    if let Some(b) = black_boxes {
        elaborate["black_boxes"] = b.clone();
    }
    let mut text = String::new();
    text += &step_text("load", "lib.load", &load)?;
    text.push('\n');
    text += &step_text("read", "read", &read)?;
    text.push('\n');
    text += &step_text("elaborate", "elaborate", &elaborate)?;
    text.push('\n');
    text += steps;
    Ok(text)
}

/// The `--set` value of `synth.dont_use`.
fn dont_use_set(list: &[String]) -> Result<String> {
    Ok(format!("synth.dont_use={}", serde_json::to_string(list)?))
}

/// What a library cell is, for the counts of a netlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CellKind {
    Flop,
    Latch,
    ClockGate,
    Other,
}

/// The area and kind of a library cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LibCell {
    pub(crate) area: f64,
    pub(crate) kind: CellKind,
    /// The class of the cell by its Liberty function (`assign_classes`); empty when it was not
    /// assigned or the cell is not in the library set.
    pub(crate) class: &'static str,
}

/// The cells of the libraries by name.
pub(crate) type LibCells = BTreeMap<String, LibCell>;

/// Adds the cells of a Liberty file to `cells`: the first `area` after each `cell (...)` line,
/// and the kind from the attributes and groups of the cell: a clock gate when it sets
/// `clock_gating_integrated_cell` (Liberty RM, the integrated clock-gating cell), else a flop
/// with an `ff` or `ff_bank` group, a latch with a `latch` or `latch_bank` group. The kind does
/// not depend on the cell name, so every kit counts the same way.
pub(crate) fn liberty_cells(lib: &str, cells: &mut LibCells) {
    let mut current: Option<String> = None;
    let mut area_seen = false;
    for l in lib.lines() {
        let t = l.trim();
        let head = |w: &str| {
            t.strip_prefix(w)
                .is_some_and(|r| r.trim_start().starts_with('('))
        };
        if head("cell") {
            let name = t
                .split_once('(')
                .and_then(|(_, r)| r.split(')').next())
                .map(|n| n.trim().trim_matches('"').to_owned());
            if let Some(n) = &name {
                cells.insert(
                    n.clone(),
                    LibCell {
                        area: 0.0,
                        kind: CellKind::Other,
                        class: "",
                    },
                );
            }
            current = name;
            area_seen = false;
            continue;
        }
        let Some(c) = current.as_ref().and_then(|n| cells.get_mut(n)) else {
            continue;
        };
        if let Some(rest) = t.strip_prefix("area :")
            && !area_seen
            && let Ok(a) = rest.trim().trim_end_matches(';').trim().parse::<f64>()
        {
            c.area = a;
            area_seen = true;
        } else if t.starts_with("clock_gating_integrated_cell") {
            c.kind = CellKind::ClockGate;
        } else if (head("ff") || head("ff_bank")) && c.kind == CellKind::Other {
            c.kind = CellKind::Flop;
        } else if (head("latch") || head("latch_bank")) && c.kind == CellKind::Other {
            c.kind = CellKind::Latch;
        }
    }
}

/// Sets the class of each cell that `libs` knows, by its Liberty function and never by its
/// name: `flop`, `latch` and `clock gate` from the groups of the cell, a combinational class of
/// `cell_class` (`inverter`, `buffer`, `nand/nor`, ..., `fa/ha`, `other`), `sequential other`
/// and `tie/tri`.
pub(crate) fn assign_classes(cells: &mut LibCells, libs: &sc_db::LibSet) {
    use crate::cell_class::{ClassMap, Kind, kind_of};
    let map = ClassMap::standard();
    for (name, c) in cells.iter_mut() {
        let Some(id) = libs.cell(name) else { continue };
        c.class = match (c.kind, kind_of(libs.master(id), map)) {
            (CellKind::Flop, _) => "flop",
            (CellKind::Latch, _) => "latch",
            (CellKind::ClockGate, _) => "clock gate",
            (CellKind::Other, Kind::Comb(k)) => k.name(),
            (CellKind::Other, Kind::Seq) => "sequential other",
            (CellKind::Other, Kind::Tri | Kind::Tie) => "tie/tri",
        };
    }
}

/// The cells of Liberty files.
pub(crate) fn liberty_files_cells(files: &[PathBuf]) -> Result<LibCells> {
    let mut cells = LibCells::new();
    for f in files {
        let text =
            std::fs::read_to_string(f).with_context(|| format!("cannot read {}", f.display()))?;
        liberty_cells(&text, &mut cells);
    }
    Ok(cells)
}

/// The totals of the cells of a netlist (or of the text of one module): the instances whose
/// first word is a library cell.
fn netlist_cells(netlist: &str, cells: &LibCells) -> Totals {
    let mut t = Totals::default();
    for l in netlist.lines() {
        let first = l.split_whitespace().next().unwrap_or("");
        let Some(c) = cells.get(first) else {
            continue;
        };
        t.cells += 1;
        t.area += c.area;
        if !c.class.is_empty() {
            let e = t.classes.entry(c.class).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += c.area;
        }
        match c.kind {
            CellKind::Flop => t.flops += 1,
            CellKind::Latch => t.latches += 1,
            CellKind::ClockGate => t.clock_gates += 1,
            CellKind::Other => {}
        }
    }
    t
}

/// Cells, flops, latches, clock gates and area of the design below the top module: a module
/// that is instantiated N times counts N times (the count of the uniquified or flattened design).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Totals {
    pub(crate) cells: u64,
    pub(crate) flops: u64,
    pub(crate) latches: u64,
    pub(crate) clock_gates: u64,
    pub(crate) area: f64,
    /// Count and area per class of cell (`assign_classes`); empty without classes.
    pub(crate) classes: BTreeMap<&'static str, (u64, f64)>,
}

impl Totals {
    fn add(&mut self, other: &Totals, times: u64) {
        self.cells += other.cells * times;
        self.flops += other.flops * times;
        self.latches += other.latches * times;
        self.clock_gates += other.clock_gates * times;
        #[allow(clippy::cast_precision_loss, reason = "an instance count")]
        let n = times as f64;
        self.area += other.area * n;
        for (k, (c, a)) in &other.classes {
            let e = self.classes.entry(k).or_insert((0, 0.0));
            e.0 += c * times;
            e.1 += a * n;
        }
    }
}

/// The totals of the design of a hierarchical netlist, from its top (the one module that no
/// module instantiates). An instance is a line that starts with the name of a module of the
/// netlist; the modules are summed callee first with an explicit order, no recursion.
pub(crate) fn design_totals(netlist: &str, cells: &LibCells) -> Result<Totals> {
    // The text of each module, in file order.
    let mut modules: Vec<(String, String)> = Vec::new();
    let mut open: Option<(String, String)> = None;
    for l in netlist.lines() {
        let mut words = l.split_whitespace();
        match (words.next(), &mut open) {
            (Some("module"), None) => {
                let name = words
                    .next()
                    .unwrap_or("")
                    .split(['(', ';'])
                    .next()
                    .unwrap_or("");
                open = Some((name.to_owned(), String::new()));
            }
            (Some("endmodule"), Some(_)) => modules.extend(open.take()),
            (_, Some((_, text))) => {
                text.push_str(l);
                text.push('\n');
            }
            _ => {}
        }
    }
    let names: Vec<&str> = modules.iter().map(|(n, _)| n.as_str()).collect();
    let name_set: BTreeSet<&str> = names.iter().copied().collect();
    // Own totals and instance counts of the children.
    let mut own: BTreeMap<&str, Totals> = BTreeMap::new();
    let mut children: BTreeMap<&str, BTreeMap<&str, u64>> = BTreeMap::new();
    for (name, text) in &modules {
        own.insert(name, netlist_cells(text, cells));
        let kids = children.entry(name).or_default();
        for l in text.lines() {
            let first = l.split_whitespace().next().unwrap_or("");
            if let Some(kid) = name_set.get(first) {
                *kids.entry(kid).or_default() += 1;
            }
        }
    }
    let called: BTreeSet<&str> = children.values().flat_map(|k| k.keys().copied()).collect();
    let tops: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| !called.contains(n))
        .collect();
    let [top] = tops[..] else {
        bail!("the netlist has {} top modules: {tops:?}", tops.len());
    };
    // The modules below the top in topological order (callers before callees, by an explicit
    // depth-first walk and its reverse post-order), so that the count of a module is complete
    // before its callees are counted from it.
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    let mut post: Vec<&str> = Vec::new();
    let mut stack: Vec<(&str, Vec<&str>)> = vec![(top, children[top].keys().copied().collect())];
    state.insert(top, 1);
    while let Some((m, kids)) = stack.last_mut() {
        if let Some(kid) = kids.pop() {
            match state.get(kid) {
                None => {
                    state.insert(kid, 1);
                    let next: Vec<&str> = children[kid].keys().copied().collect();
                    stack.push((kid, next));
                }
                Some(1) => bail!("the netlist hierarchy has a loop at {kid}"),
                Some(_) => {}
            }
        } else {
            let m = *m;
            state.insert(m, 2);
            post.push(m);
            stack.pop();
        }
    }
    let mut times: BTreeMap<&str, u64> = BTreeMap::from([(top, 1)]);
    for m in post.iter().rev() {
        let n = times.get(m).copied().unwrap_or(0);
        for (kid, count) in &children[m] {
            *times.entry(kid).or_default() += n * count;
        }
    }
    let mut total = Totals::default();
    for (m, n) in &times {
        total.add(&own[m], *n);
    }
    Ok(total)
}

/// The reference row of a design, `bench/reference/synth-area.toml`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    cells: u64,
    flops: u64,
    clock_gates: u64,
    area_um2: f64,
    endpoints: u64,
    timed_setup: u64,
    timed_hold: u64,
}

/// The reference row of `name`.
fn reference_row(root: &Path, name: &str) -> Result<Reference> {
    #[derive(serde::Deserialize)]
    struct File {
        design: BTreeMap<String, Reference>,
    }
    let path = "bench/reference/synth-area.toml";
    let mut f: File = toml::from_str(&std::fs::read_to_string(root.join(path))?)
        .with_context(|| format!("bad {path}"))?;
    f.design
        .remove(name)
        .with_context(|| format!("{path}: no design `{name}`"))
}

/// What one run of the flow left.
struct Run {
    netlist: Vec<u8>,
    log: String,
    correlate: Timing,
    seconds: f64,
    /// The placement leg: whether `place.check` passed, the time and the output.
    place: Option<(bool, f64, String)>,
}

/// One `siliconcraft run` in `work` with `extra` arguments; the output and the exit status.
pub(crate) fn sc_leg(
    sc: &Path,
    dont_use: &[String],
    sets: &[String],
    work: &Path,
    extra: &[&str],
) -> Result<(String, bool)> {
    let out = std::process::Command::new(sc)
        .args(["run", "flow.toml", "--color", "never"])
        .args(extra)
        .args(["--set", &dont_use_set(dont_use)?])
        .args(["--set", "run.self_check=true"])
        .args(sets)
        .current_dir(work)
        .output()
        .with_context(|| format!("cannot run {}", sc.display()))?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((log, out.status.success()))
}

/// Our flow for the fuzzer: the release `siliconcraft`, the library it loads and the `dont_use` list.
pub(crate) struct Ours {
    pub sc: PathBuf,
    pub sclib: PathBuf,
    pub dont_use: Vec<String>,
}

impl Ours {
    /// The tools of the flow: the release `siliconcraft` and a library built now, with the `dont_use` list of
    /// the library entry of `bench/reference/synth.toml`.
    pub(crate) fn new(root: &Path, cfg: &Config, library: &str) -> Result<Ours> {
        let hd = std::env::var_os("SC_SKY130_HD")
            .map(PathBuf::from)
            .context("SC_SKY130_HD is not set (run inside `nix develop .#synth`)")?;
        let sc = sc_binary(root)?;
        let sclib = crate::sc_tools::build_sclib(root, &hd, &sc)?;
        let lib = cfg
            .library
            .get(library)
            .with_context(|| format!("{CONFIG}: no library `{library}`"))?;
        Ok(Ours {
            sc,
            sclib,
            dont_use: lib.dont_use.clone(),
        })
    }

    /// Synthesises `rtl.sv` of the folder `dir` (top `top`) into `dir/netlist.v`: elaboration,
    /// a constraint file with one clock that names no port, lowering, removal of unread registers, logic optimisation, mapping, ties and `synth.check`.
    pub(crate) fn synthesise(&self, dir: &Path, top: &str) -> Result<()> {
        let steps = [
            (
                "load",
                "lib.load",
                serde_json::json!({"corner": "tt", "sclib": [self.sclib.to_string_lossy()]}),
            ),
            (
                "read",
                "read",
                serde_json::json!({"sources": ["rtl.sv"], "compilation_unit": "single"}),
            ),
            ("elaborate", "elaborate", serde_json::json!({"top": [top]})),
            (
                "constraints",
                "io.read_sdc",
                serde_json::json!({"files": ["rtl.sdc"]}),
            ),
            ("lower", "synthesize:lower", serde_json::json!({})),
            ("sweep", "synthesize:dce", serde_json::json!({})),
            ("opt", "synthesize:logic_opt", serde_json::json!({})),
            (
                "clock_gate",
                "synthesize:clock_gating",
                serde_json::json!({}),
            ),
            ("datapath", "synthesize:datapath", serde_json::json!({})),
            ("map", "synthesize:map", serde_json::json!({})),
            ("ties", "synthesize:ties", serde_json::json!({})),
            ("check", "synth.check", serde_json::json!({})),
            (
                "verilog",
                "io.write_verilog",
                serde_json::json!({"out": "netlist.v", "hierarchy": "stored"}),
            ),
        ];
        let mut text = String::new();
        for (path, command, params) in steps {
            text += &step_text(path, command, &params)?;
            text.push('\n');
        }
        std::fs::write(dir.join("flow.toml"), text)?;
        // The stage `datapath` requires constraints; a clock without a port names nothing of
        // the module, so the file fits every module.
        std::fs::write(dir.join("rtl.sdc"), "create_clock -name any -period 10\n")?;
        let (log, ok) = sc_leg(&self.sc, &self.dont_use, &[], dir, &["--run-dir", "run"])?;
        std::fs::write(dir.join("sc.log"), &log)?;
        if ok {
            Ok(())
        } else {
            bail!("our flow failed:\n{}", tail(&log))
        }
    }
}

/// The last lines of a log, for an error message.
pub(crate) fn tail(log: &str) -> String {
    let lines: Vec<&str> = log.lines().rev().take(12).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

/// Runs the flow in the empty folder `work` and reads its results: first the synthesis and
/// the timing (up to the step `correlate`), then, when `place` is set, the placement from
/// `floorplan` on, whose failure is a result of its own (`Run::place`) and does not stop the
/// sign-off.
fn run_flow(
    sc: &Path,
    flow: &str,
    sdc: &Path,
    dont_use: &[String],
    sets: &[String],
    work: &Path,
    place: bool,
) -> Result<Run> {
    if work.exists() {
        std::fs::remove_dir_all(work)?;
    }
    std::fs::create_dir_all(work.join("in"))?;
    std::fs::create_dir_all(work.join("out"))?;
    std::fs::copy(sdc, work.join("in/design.sdc"))?;
    std::fs::write(work.join("flow.toml"), flow)?;
    #[allow(
        clippy::disallowed_methods,
        reason = "a printed run time, not a result"
    )]
    let start = Instant::now();
    let (log, ok) = sc_leg(
        sc,
        dont_use,
        sets,
        work,
        &["--run-dir", "run", "--to", "correlate"],
    )?;
    let seconds = start.elapsed().as_secs_f64();
    std::fs::write(work.join("sc.log"), &log)?;
    if !ok {
        bail!(
            "sc flow failed, see {}/sc.log:\n{}",
            work.display(),
            tail(&log)
        );
    }
    let place = if place {
        #[allow(
            clippy::disallowed_methods,
            reason = "a printed run time, not a result"
        )]
        let p = Instant::now();
        let (plog, pok) = sc_leg(
            sc,
            dont_use,
            sets,
            work,
            &[
                "--from",
                "floorplan",
                "--input-run",
                "run",
                "--run-dir",
                "run-place",
            ],
        )?;
        std::fs::write(work.join("sc-place.log"), &plog)?;
        Some((pok, p.elapsed().as_secs_f64(), plog))
    } else {
        None
    };
    let timing = |mode: &str| -> Result<Timing> {
        let text = std::fs::read_to_string(work.join("out").join(mode).join("summary.txt"))
            .with_context(|| format!("no summary of {mode}"))?;
        let mut t = parse_summary(&text)
            .with_context(|| format!("no (total) rows or counts in the summary:\n{text}"))?;
        t.notes = timing_notes(&log);
        Ok(t)
    };
    Ok(Run {
        netlist: std::fs::read(work.join("out/netlist.v")).context("no netlist written")?,
        correlate: timing("correlate")?,
        log,
        seconds,
        place,
    })
}

/// The verdict of the command: an error unless every output is proved.
///
/// # Errors
/// A row that is not fully proved.
pub(crate) fn require_proved(row: &SecRow) -> Result<()> {
    if row.outputs > 0 && row.proved == row.outputs && row.passes() {
        Ok(())
    } else {
        bail!("sign-off: {}", row.line())
    }
}

/// The lines of the log that are the diagnostics of the synthesis steps and the placement check.
fn flow_notes(log: &str) -> Vec<String> {
    log.lines()
        .filter(|l| {
            (l.starts_with("note[") || l.starts_with("warning["))
                && !l.starts_with("note[TIM")
                && !l.starts_with("warning[TIM")
        })
        .map(str::to_owned)
        .collect()
}

fn timing_line(who: &str, t: &Timing) -> String {
    let c = &t.counts;
    format!(
        "  {who:<14} setup worst {:>9.4} TNS {:>10.4} violators {:>5} hold worst {:>8.4} \
         endpoints {} timed setup/hold {}/{}",
        t.setup_worst,
        t.setup_tns,
        t.setup_violators
            .map_or_else(String::new, |v| v.to_string()),
        t.hold_worst,
        c.endpoints,
        c.timed_setup,
        c.timed_hold,
    )
}

/// Runs the design `name` through our flow and the sign-off.
fn design(root: &Path, sc: &Path, sclib: &Path, areas: &LibCells, name: &str) -> Result<()> {
    let listed = pinned_designs(root)?;
    let pinned = listed
        .iter()
        .find(|p| p.name == name)
        .with_context(|| format!("bench/designs.toml: no design `{name}`"))?;
    let cfg: Config = toml::from_str(&std::fs::read_to_string(root.join(CONFIG))?)
        .with_context(|| format!("bad {CONFIG}"))?;
    let setup = plan(root, pinned, &cfg)?;
    let steps =
        std::fs::read_to_string(root.join(FLOW)).with_context(|| format!("reading {FLOW}"))?;
    let flow = flow_text(
        &setup.job,
        std::slice::from_ref(&sclib.to_path_buf()),
        &steps,
    )?;
    let dir = root.join("out/synth-area").join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    println!("{name}: our flow, two runs");
    let first = run_flow(
        sc,
        &flow,
        &setup.sdc,
        &setup.dont_use,
        &setup.buffering,
        &dir.join("run0"),
        true,
    )?;
    let second = run_flow(
        sc,
        &flow,
        &setup.sdc,
        &setup.dont_use,
        &setup.buffering,
        &dir.join("run1"),
        false,
    )?;
    if first.netlist != second.netlist {
        bail!(
            "{name}: two runs of the flow wrote different netlists (see {})",
            dir.display()
        );
    }
    let text = String::from_utf8_lossy(&first.netlist).into_owned();
    std::fs::write(dir.join("netlist.v"), &first.netlist)?;
    let totals = design_totals(&text, areas)?;
    println!(
        "{name}: netlist out/synth-area/{name}/netlist.v, 2 runs byte-identical, {:.1} s and {:.1} s",
        first.seconds, second.seconds
    );
    let reference = reference_row(root, name)?;
    println!("  counts of the design with every module instance counted (uniquified):");
    println!(
        "  ours      {} cells ({} flip-flops, {} latches, {} clock gates), area {:.6} um^2",
        totals.cells, totals.flops, totals.latches, totals.clock_gates, totals.area
    );
    println!(
        "  reference {} cells ({} flip-flops, {} clock gates), area {:.6} um^2",
        reference.cells, reference.flops, reference.clock_gates, reference.area_um2
    );
    println!("  timing, no wires (ns):");
    println!(
        "  {:<14} reference endpoints {} timed setup/hold {}/{}",
        "sc correlate", reference.endpoints, reference.timed_setup, reference.timed_hold
    );
    println!("{}", timing_line("sc correlate", &first.correlate));
    for n in flow_notes(&first.log).iter().take(60) {
        let short: String = n.chars().take(240).collect();
        println!("    {short}");
    }
    let mut failures = Vec::new();
    match &first.place {
        Some((true, secs, _)) => println!("  place.check (require = legal): legal, {secs:.1} s"),
        Some((false, secs, plog)) => {
            println!("  place.check (require = legal): the placement leg FAILED ({secs:.1} s):");
            println!("{}", tail(plog));
            failures.push(format!("{name}: the placement leg failed:\n{}", tail(plog)));
        }
        None => {}
    }
    println!("  sign-off, rIC3 sequential equivalence of the RTL and our netlist:");
    let report =
        crate::sec_cmd::signoff_report(root, name, &dir.join("netlist.v"), &dir.join("sec"))?;
    report.print();
    if let Err(e) = require_proved(&report.row) {
        failures.push(format!("{name}: {e}"));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{}", failures.join("\n"))
    }
}

/// `cargo xtask bench synth-area`.
///
/// # Errors
/// A flow that fails, netlists that differ between runs, or a sign-off that does not prove every
/// output of a design. All designs run; the first error is returned at the end.
pub fn run(root: &Path, names: &[String]) -> Result<()> {
    if names.is_empty() {
        bail!("`bench synth-area` needs --design");
    }
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop .#synth`)")?;
    let sc = sc_binary(root)?;
    let sclib = crate::sc_tools::build_sclib(root, &hd, &sc)?;
    let areas = liberty_files_cells(&[hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib")])?;
    let mut failures = Vec::new();
    for name in names {
        if let Err(e) = design(root, &sc, &sclib, &areas, name) {
            println!("{name}: FAILED: {e:#}");
            failures.push(format!("{name}: {e:#}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{}", failures.join("\n"))
    }
}

/// Cell counts of a netlist: all cells, flip-flops, latches and clock gates.
#[derive(Debug, PartialEq, Eq)]
pub struct Cells {
    pub total: u64,
    pub flops: u64,
    pub latches: u64,
    pub clock_gates: u64,
}

/// The cells of a Yosys netlist: one instance per line that starts with a sky130 cell name.
pub fn count_cells(netlist: &str) -> Cells {
    let mut c = Cells {
        total: 0,
        flops: 0,
        latches: 0,
        clock_gates: 0,
    };
    for l in netlist.lines() {
        let Some(kind) = l.trim_start().strip_prefix("sky130_fd_sc_hd__") else {
            continue;
        };
        let kind = kind.split_whitespace().next().unwrap_or("");
        c.total += 1;
        if kind.starts_with("dlclkp") || kind.starts_with("sdlclkp") {
            c.clock_gates += 1;
        } else if kind.starts_with("dlx") {
            c.latches += 1;
        } else if kind.starts_with("df") || kind.starts_with("edf") || kind.starts_with("sdf") {
            c.flops += 1;
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sec::Outcome;

    fn root() -> PathBuf {
        crate::xtask_dir().join("..")
    }

    #[test]
    fn flow_contracts_hold() {
        use sc_app::Registry;
        use sc_app::flow::Flow;
        use sc_app::prepare::{RunOptions, prepare};
        use sc_cmd_base::BuildId;
        let build = BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false);
        let reg = Registry::standard(&build).unwrap();
        // The inputs exist, as `prepare` requires: the library and an SDC of a design.
        let tmp = tempfile::tempdir().unwrap();
        let sclib = tmp.path().join("lib.sclib");
        let hd = PathBuf::from(std::env::var_os("SC_SKY130_HD").expect("SC_SKY130_HD"));
        let mut lefs: Vec<PathBuf> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "lef"))
            .collect();
        lefs.sort();
        sc_libbuild::build_files(
            &hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            &hd.join("sky130_fd_sc_hd__nom.tlef"),
            &lefs,
            &sclib,
            &sc_libbuild::FitKnobs::default(),
            env!("CARGO_PKG_VERSION"),
        )
        .unwrap();
        let sdc = tmp.path().join("design.sdc");
        std::fs::write(&sdc, b"").unwrap();
        let steps = std::fs::read_to_string(root().join(FLOW))
            .unwrap()
            .replace("in/design.sdc", &sdc.display().to_string());
        let rtl = tmp.path().join("a.sv");
        std::fs::write(&rtl, "module t; endmodule\n").unwrap();
        let job = Job {
            sources: vec![rtl],
            headers: Vec::new(),
            include_dirs: Vec::new(),
            defines: Vec::new(),
            roots: Vec::new(),
            unit: "single".to_owned(),
            top: vec!["t".to_owned()],
            parameters: Vec::new(),
            knobs: Vec::new(),
            library: None,
            vhdl_library: None,
        };
        let text = flow_text(&job, std::slice::from_ref(&sclib), &steps).unwrap();
        let flow = Flow::parse(&text, "synth-area.toml", &reg).unwrap();
        let opts = RunOptions {
            from: None,
            to: None,
            set: vec![(
                "synth.dont_use".to_owned(),
                sc_api::knob::KnobValue::List(vec![]),
            )],
            hermetic: false,
            python: false,
            build,
            workers: sc_worker::Workers::default(),
        };
        prepare(&reg, &flow, &opts).unwrap();
        // The steps run in this order.
        let order: Vec<&str> = flow.steps.iter().map(|s| s.command.as_str()).collect();
        let pos = |c: &str| order.iter().position(|x| *x == c).unwrap();
        // The constraints come before the synthesis, which runs in two parts around the first
        // count of the design rules.
        let synth: Vec<usize> = order
            .iter()
            .enumerate()
            .filter(|(_, c)| **c == "synthesize")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(synth.len(), 2);
        assert!(pos("elaborate") < pos("io.read_sdc"));
        assert!(pos("io.read_sdc") < synth[0]);
        assert!(synth[0] < pos("timing.drc"));
        assert!(pos("timing.drc") < synth[1]);
        assert!(synth[1] < order.iter().rposition(|x| *x == "timing.drc").unwrap());
        assert_eq!(order.iter().filter(|x| **x == "timing.drc").count(), 2);
        assert!(order.iter().rposition(|x| *x == "timing.drc").unwrap() < pos("synth.check"));
        assert!(pos("synth.check") < pos("io.write_verilog"));
        assert!(pos("io.write_verilog") < pos("design.flatten"));
        assert!(pos("design.flatten") < pos("timing.report"));
        assert!(pos("timing.report") < pos("floorplan.init"));
        assert_eq!(order.last().copied(), Some("place.check"));
    }

    #[test]
    fn inputs_match_designs() {
        // Every pinned design has a frontend entry, an SDC and the library entry that gives the
        // dont_use list of the flow.
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(root().join(CONFIG)).unwrap()).unwrap();
        let listed = pinned_designs(&root()).unwrap();
        assert_eq!(
            listed.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["ibex-small", "cdc-fifo-gray"]
        );
        for d in &listed {
            let f = d.frontend.as_ref().unwrap();
            let text = std::fs::read_to_string(root().join(&f.file)).unwrap();
            let m = Manifest::parse(&text).unwrap();
            assert!(m.design.iter().any(|e| e.id == f.id), "{}", d.name);
            assert!(root().join(&d.sdc).is_file(), "{}", d.name);
            let design = &cfg.design[&d.name];
            let lib = &cfg.library[&design.library];
            assert!(lib.dont_use.len() > 1);
            let set = dont_use_set(&lib.dont_use).unwrap();
            let list = set.strip_prefix("synth.dont_use=").unwrap();
            let back: Vec<String> = serde_json::from_str(list).unwrap();
            assert_eq!(back, lib.dont_use, "{}", d.name);
            let r = reference_row(&root(), &d.name).unwrap();
            assert!(
                r.cells > r.flops && r.endpoints >= r.timed_setup,
                "{}",
                d.name
            );
        }
    }

    #[test]
    fn stub_differs_row_fails() {
        let all = [const { Outcome::Proved }; 4];
        assert!(require_proved(&SecRow::tally("stub", &all, false)).is_ok());
        let one = [
            Outcome::Proved,
            Outcome::Proved,
            Outcome::Proved,
            Outcome::Differs,
        ];
        let err = require_proved(&SecRow::tally("stub", &one, false)).unwrap_err();
        assert!(format!("{err}").contains("differs 1"), "{err}");
        // A time limit, a refusal and a row with no outputs fail too.
        let late = [
            Outcome::Proved,
            Outcome::Proved,
            Outcome::Proved,
            Outcome::TimedOut,
        ];
        assert!(require_proved(&SecRow::tally("stub", &late, false)).is_err());
        assert!(require_proved(&SecRow::refused("stub", 4)).is_err());
        assert!(require_proved(&SecRow::tally("stub", &[], false)).is_err());
    }

    fn cells_of(lib: &str) -> LibCells {
        let mut c = LibCells::new();
        liberty_cells(lib, &mut c);
        c
    }

    #[test]
    fn design_totals_count_a_module_reached_at_two_depths_once_per_instance() {
        let lib = "cell (\"sky130_fd_sc_hd__inv_1\") {\n  area : 4;\n}\n";
        let areas = cells_of(lib);
        // `top` instantiates `a` and `c`; `a` instantiates `b`, which instantiates `c`; `c`
        // instantiates `d` (one inverter): `c` is reached at depth 1 and at depth 3, so it exists
        // twice and so does `d`.
        let nl = "module d (a);\n  sky130_fd_sc_hd__inv_1 g (.A(a));\nendmodule\n\
                  module c (a);\n  d u (.a(a));\nendmodule\n\
                  module b (a);\n  c u (.a(a));\nendmodule\n\
                  module a (a);\n  b u (.a(a));\nendmodule\n\
                  module top (a);\n  a ua (.a(a));\n  c uc (.a(a));\nendmodule\n";
        let t = design_totals(nl, &areas).unwrap();
        assert_eq!((t.cells, t.area), (2, 8.0));
    }

    #[test]
    fn design_totals_count_every_instance() {
        let lib = "cell (\"sky130_fd_sc_hd__dfxtp_1\") {\n  area : 20;\n  ff (IQ, IQN) {\n  }\n}\ncell (\"sky130_fd_sc_hd__inv_1\") {\n  area : 4;\n}\n";
        let areas = cells_of(lib);
        // `leaf` (a flop and an inverter) is instantiated twice by `mid`, which `top` instantiates
        // three times and which holds one inverter of its own: 3 * (1 + 2 * 2) + 1 = 16 cells.
        let nl = "module leaf (a);\n  sky130_fd_sc_hd__dfxtp_1 q_reg (.D(a));\n  sky130_fd_sc_hd__inv_1 g0 (.A(a));\nendmodule\n\
                  module mid (a);\n  leaf u0 (.a(a));\n  leaf u1 (.a(a));\n  sky130_fd_sc_hd__inv_1 g1 (.A(a));\nendmodule\n\
                  module top (a);\n  mid m0 (.a(a));\n  mid m1 (.a(a));\n  mid m2 (.a(a));\n  sky130_fd_sc_hd__inv_1 g2 (.A(a));\nendmodule\n";
        let t = design_totals(nl, &areas).unwrap();
        assert_eq!((t.cells, t.flops), (16, 6));
        assert!((t.area - (6.0 * 20.0 + 10.0 * 4.0)).abs() < 1e-9, "{t:?}");
        // The count of the text, which sees each module once, is the number the old code printed.
        assert_eq!(count_cells(nl).total, 4);
        // Two tops are refused, not summed.
        assert!(design_totals("module a;\nendmodule\nmodule b;\nendmodule\n", &areas).is_err());
    }

    #[test]
    fn the_kind_of_a_cell_comes_from_its_liberty_groups() {
        // The ASAP7 forms: an integrated clock gate with a statetable (no latch group), a flop,
        // a latch; and the sky130 clock gate, which also has a latch group.
        let lib = "cell (ICGx1_ASAP7_75t_R) {\n  area : 0.26244;\n  clock_gating_integrated_cell : latch_posedge_precontrol;\n  statetable (\"CLK ENA SE\", \"IQ\") {\n  }\n}\n\
                   cell (DFFHQNx1_ASAP7_75t_R) {\n  area : 0.2916;\n  ff (IQN,IQNN) {\n  }\n}\n\
                   cell (DHLx1_ASAP7_75t_R) {\n  area : 0.2187;\n  latch (IQ,IQN) {\n  }\n}\n\
                   cell (\"sky130_fd_sc_hd__dlclkp_1\") {\n  area : 17.5;\n  latch (\"IQ\", \"IQ_N\") {\n  }\n  clock_gating_integrated_cell : \"latch_posedge\";\n}\n\
                   cell (INVx1_ASAP7_75t_R) {\n  area : 0.04374;\n  pin (A) {\n    area : 9;\n  }\n}\n";
        let c = cells_of(lib);
        let kind = |n: &str| c[n].kind;
        assert_eq!(kind("ICGx1_ASAP7_75t_R"), CellKind::ClockGate);
        assert_eq!(kind("sky130_fd_sc_hd__dlclkp_1"), CellKind::ClockGate);
        assert_eq!(kind("DFFHQNx1_ASAP7_75t_R"), CellKind::Flop);
        assert_eq!(kind("DHLx1_ASAP7_75t_R"), CellKind::Latch);
        assert_eq!(kind("INVx1_ASAP7_75t_R"), CellKind::Other);
        // The first area of the cell, not the one of a later group.
        assert!((c["INVx1_ASAP7_75t_R"].area - 0.04374).abs() < 1e-12);
        let nl = "module m;\n  ICGx1_ASAP7_75t_R g (.CLK(c));\n  DFFHQNx1_ASAP7_75t_R q (.CLK(c));\n  DHLx1_ASAP7_75t_R l (.CLK(c));\n  INVx1_ASAP7_75t_R i (.A(a));\nendmodule\n";
        let t = design_totals(nl, &c).unwrap();
        assert_eq!((t.cells, t.flops, t.latches, t.clock_gates), (4, 1, 1, 1));
    }

    #[test]
    fn classes_come_from_the_liberty_function_and_are_summed_per_instance() {
        let libset = crate::cell_class::testlib::sky130_libset();
        let text = std::fs::read_to_string(
            sc_testdata::sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        )
        .unwrap();
        let mut cells = LibCells::new();
        liberty_cells(&text, &mut cells);
        assign_classes(&mut cells, &libset);
        let class = |n: &str| cells[&format!("sky130_fd_sc_hd__{n}")].class;
        assert_eq!(class("nand2_1"), "nand/nor");
        assert_eq!(class("inv_1"), "inverter");
        assert_eq!(class("buf_1"), "buffer");
        assert_eq!(class("dfxtp_1"), "flop");
        assert_eq!(class("dlxtp_1"), "latch");
        assert_eq!(class("dlclkp_1"), "clock gate");
        assert_eq!(class("fa_1"), "fa/ha");
        // A module that is instantiated twice counts its classes twice.
        let netlist = "module top(a);\n  sub u0 ();\n  sub u1 ();\n  sky130_fd_sc_hd__buf_1 b ();\nendmodule\n\
                       module sub(a);\n  sky130_fd_sc_hd__nand2_1 g ();\n  sky130_fd_sc_hd__dfxtp_1 r ();\nendmodule\n";
        let t = design_totals(netlist, &cells).unwrap();
        assert_eq!(t.classes["nand/nor"].0, 2);
        assert_eq!(t.classes["flop"].0, 2);
        assert_eq!(t.classes["buffer"].0, 1);
        let sum: f64 = t.classes.values().map(|c| c.1).sum();
        assert!((sum - t.area).abs() < 1e-9, "{sum} {}", t.area);
    }

    #[test]
    fn cells_are_counted_by_kind() {
        let n = "module m();\n  sky130_fd_sc_hd__dfrtp_1 _1_ (.D(a));\n  \
                 sky130_fd_sc_hd__edfxtp_1 _2_ ();\n  sky130_fd_sc_hd__dlxtn_1 _3_ ();\n  \
                 sky130_fd_sc_hd__dlclkp_1 _4_ ();\n  sky130_fd_sc_hd__nand2_1 _5_ ();\n  \
                 sky130_fd_sc_hd__sdlclkp_2 _6_ ();\n  sky130_fd_sc_hd__sdfxtp_1 _7_ ();\n\
                 endmodule\n";
        assert_eq!(
            count_cells(n),
            Cells {
                total: 7,
                flops: 3,
                latches: 1,
                clock_gates: 2
            }
        );
    }
}
