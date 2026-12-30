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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::corpus::{Job, Manifest, manifest_jobs, root_name};
use crate::lib_cells::{LibCells, design_totals, liberty_files_cells};
use crate::pinned::{Pinned, pinned_designs};
use crate::pulp::kit::BufferingKit;
use crate::pulp::kit_table::{CONFIG, Config};
use crate::sc_tools::{flow_text, sc_binary, sc_leg, tail};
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sc_tools::dont_use_set;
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
}
