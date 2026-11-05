//! `cargo xtask bench ref-pnr`: the `OpenROAD` reference place-and-route flow (floorplan,
//! global placement, legalisation and detailed placement) on a netlist and SDC, with the
//! endpoint slack of the placed design in the form `bench timing-correlate` reads
//! (`crate::timing::correlate::parse_tool`).
//!
//! `OpenROAD` (`SC_OPENROAD`, run as a process only, from `nix develop .#ref`) places a design
//! that `read_verilog` and `link_design` load (never an already-placed DEF, unlike
//! `bench timing-correlate`'s `OpenROAD` leg): `initialize_floorplan` and `make_tracks`
//! \[@openroad-ifp\], `place_pins` \[@openroad-ppl\], `global_placement` \[@openroad-gpl\] (`-skip_io`
//! then without it, as `bench def-roundtrip` does) and `detailed_placement` \[@openroad-dpl\],
//! which "performs detailed placement of instances to legal locations after global placement"
//! \[@openroad-dpl\]: there is no separate legalise command. No power grid and no routing: this
//! flow places only and reports the endpoint slack of the placement. No repair step runs
//! (`repair_design`, `repair_timing`, `repair_clock_nets`): the placed design is reported as it
//! stands.
//!
//! Replaces the ad hoc Tcl script of the X-TRIAL experiment (#407, `.scratch/experiments/
//! trial-placement-20261104/`) with a reusable command, for the correlation gate of the wire
//! models (#61, #336). Reuses the tool lookup and script runner of `crate::reference`, the LEF
//! selection of `crate::timing::lefs`, the endpoint report tail and `parse_tool` of
//! `crate::timing::correlate`, and the measured process tree of `crate::pulp::proctree` (through
//! the hidden `bench corpus measure`, which runs in its own process because its reported CPU
//! time and peak memory are those of every child the process waited for).
//!
//! Needs `nix develop .#ref`. Not part of CI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::ref_synth::{CONFIG, Config};
use crate::timing::correlate::{ToolOut, endpoint_report_tail, parse_tool};

/// The technology kit of an explicit netlist run. Every pinned design (`--design`) is sky130.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Kit {
    /// `sky130_fd_sc_hd`, TT 025C 1v80 (`SC_SKY130_HD`).
    Sky130,
    /// asap7sc7p5t RVT TT NLDM (`SC_ASAP7`). No pinned design uses this kit today.
    Asap7,
}

/// The command line of `bench ref-pnr`.
pub struct Options {
    pub design: Option<String>,
    pub netlist: Option<PathBuf>,
    pub sdc: Option<PathBuf>,
    pub top: Option<String>,
    pub kit: Kit,
    /// Fraction of the core area that `initialize_floorplan -utilization` fills, 0 to 1.
    pub utilisation: Option<f64>,
    /// Wall time limit of the `OpenROAD` run, in seconds.
    pub timeout_s: Option<u64>,
    /// Memory cap of the `OpenROAD` run, in GiB.
    pub mem_cap_gib: Option<u64>,
}

/// `initialize_floorplan -utilization` when `--utilisation` is omitted.
const DEFAULT_UTILISATION: f64 = 0.5;
/// The wall time limit when `--timeout` is omitted.
const DEFAULT_TIMEOUT_S: u64 = 1800;
/// The memory cap when `--mem-cap-gib` is omitted.
const DEFAULT_MEM_CAP_GIB: u64 = 8;

/// A value together with whether it came from its default or was given.
struct Setting<T> {
    value: T,
    given: bool,
}

impl<T: std::fmt::Display> std::fmt::Display for Setting<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.given {
            write!(f, "{}", self.value)
        } else {
            write!(f, "{} (default)", self.value)
        }
    }
}

fn setting<T>(given: Option<T>, default: T) -> Setting<T> {
    match given {
        Some(value) => Setting { value, given: true },
        None => Setting {
            value: default,
            given: false,
        },
    }
}

/// What the flow places: the netlist, the SDC and the top module, resolved from `--design` or
/// the explicit trio.
struct Job {
    netlist: PathBuf,
    sdc: PathBuf,
    top: String,
    /// `--design NAME`, or `None` for an explicit netlist.
    design: Option<String>,
}

/// The files and floorplan knobs of one technology kit: the tech LEF, the cell LEFs, the
/// Liberty files (load order), the row site and the I/O pin layer.
struct KitFiles {
    tech_lef: PathBuf,
    cell_lefs: Vec<PathBuf>,
    libertys: Vec<PathBuf>,
    site: String,
    io_layer: String,
}

/// The job of a pinned design: the netlist of `bench ref-synth --design NAME`, its SDC and top.
fn pinned_job(root: &Path, name: &str) -> Result<Job> {
    let designs = crate::ref_designs::pinned_designs(root)?;
    let d = designs
        .iter()
        .find(|d| d.name == name)
        .with_context(|| format!("unknown pinned design `{name}`"))?;
    let netlist = root.join("out/designs").join(name).join("netlist.v");
    if !netlist.is_file() {
        bail!(
            "{} does not exist: run `cargo xtask bench ref-synth --design {name}` first",
            netlist.display()
        );
    }
    Ok(Job {
        netlist,
        sdc: root.join(&d.sdc),
        top: d.top.clone(),
        design: Some(name.to_owned()),
    })
}

/// The sky130 library entry of `bench/reference/synth.toml`, with its row site and I/O layer.
fn sky130_files(root: &Path, netlist_text: &str) -> Result<KitFiles> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let cfg: Config = toml::from_str(&text).with_context(|| format!("bad {CONFIG}"))?;
    let lib = cfg
        .library
        .get("sky130_hd")
        .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
    let site = lib
        .site
        .clone()
        .with_context(|| format!("{CONFIG}: library `sky130_hd` has no `site`"))?;
    let io_layer = lib
        .io_layer
        .clone()
        .with_context(|| format!("{CONFIG}: library `sky130_hd` has no `io_layer`"))?;
    let lefs = crate::timing::lefs(&hd, netlist_text);
    let (tech, cells) = lefs.split_first().context("no LEF to read")?;
    Ok(KitFiles {
        tech_lef: PathBuf::from(tech),
        cell_lefs: cells.iter().map(PathBuf::from).collect(),
        libertys: vec![hd.join(&lib.liberty)],
        site,
        io_layer,
    })
}

/// The ASAP7 kit entry of `bench/reference/synth.toml` (`[kit.asap7]`).
fn asap7_files(root: &Path) -> Result<KitFiles> {
    let dir = std::env::var_os("SC_ASAP7")
        .map(PathBuf::from)
        .context("SC_ASAP7 is not set (run inside `nix develop .#ref`)")?;
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let e = crate::pulp::kit::entry(&text, "asap7")?;
    let site = e
        .site
        .clone()
        .with_context(|| format!("{CONFIG}: kit `asap7` has no `site`"))?;
    let io_layer = e
        .io_layer
        .clone()
        .with_context(|| format!("{CONFIG}: kit `asap7` has no `io_layer`"))?;
    Ok(KitFiles {
        tech_lef: dir.join(&e.tech_lef),
        cell_lefs: e.cell_lefs.iter().map(|c| dir.join(c)).collect(),
        libertys: e.liberty.iter().map(|l| dir.join(l)).collect(),
        site,
        io_layer,
    })
}

/// `initialize_floorplan -utilization` takes a percentage; `0.5` becomes `50`, trimmed of
/// trailing zeros so the script stays readable.
fn pct(utilisation: f64) -> String {
    let s = format!("{:.6}", utilisation * 100.0);
    let s = s.trim_end_matches('0');
    s.trim_end_matches('.').to_owned()
}

/// The Tcl script: floorplan, global placement, legalisation and detailed placement
/// \[@openroad-ifp; @openroad-ppl; @openroad-gpl; @openroad-dpl\], then the endpoint report tail
/// of `crate::timing::correlate` (written once, shared with `bench timing-correlate`).
fn script(job: &Job, files: &KitFiles, out_def: &Path, utilisation: f64) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "read_lef {}", files.tech_lef.display());
    for c in &files.cell_lefs {
        let _ = writeln!(t, "read_lef {}", c.display());
    }
    for l in &files.libertys {
        let _ = writeln!(t, "read_liberty {}", l.display());
    }
    let _ = writeln!(
        t,
        "read_verilog {}\nlink_design {}",
        job.netlist.display(),
        job.top
    );
    let _ = writeln!(t, "read_sdc {}", job.sdc.display());
    let _ = writeln!(
        t,
        "initialize_floorplan -utilization {} -aspect_ratio 1 -core_space 2 -site {}",
        pct(utilisation),
        files.site
    );
    t.push_str("make_tracks\n");
    let _ = writeln!(
        t,
        "place_pins -hor_layers {} -ver_layers {}",
        hor_layer(&files.io_layer),
        files.io_layer
    );
    t.push_str("global_placement -skip_io\nglobal_placement\ndetailed_placement\n");
    let _ = writeln!(t, "write_def {}", out_def.display());
    t.push_str(endpoint_report_tail());
    t
}

/// `place_pins` needs a horizontal-preferred layer and a vertical-preferred one
/// \[@openroad-ppl\]; the kit data has one `io_layer` only. Metal layers alternate direction, so
/// the layer one above `io_layer` is used for `-hor_layers` and `io_layer` itself (vertical in
/// both kits: sky130's PPL-0045 refuses met2 as horizontal) for `-ver_layers`, the exact pair
/// (`met2`, `met3`) that `bench def-roundtrip` already uses for sky130. Confirmed against the
/// pinned `OpenROAD` build on sky130 only; not run against a real ASAP7 netlist.
fn hor_layer(io_layer: &str) -> String {
    let at = io_layer
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(io_layer.len());
    let (prefix, digits) = io_layer.split_at(at);
    match digits.parse::<u32>() {
        Ok(n) => format!("{prefix}{}", n + 1),
        Err(_) => io_layer.to_owned(),
    }
}

/// Runs `argv` under the hidden `bench corpus measure`, writing its measurement as JSON. Reused
/// instead of calling `proctree::measure_tree` in this process: its reported CPU time and peak
/// memory are those of every child the calling process ever waited for, so the measured run
/// needs a fresh process.
fn measure(
    exe: &Path,
    work: &Path,
    timeout_s: u64,
    mem_cap_gib: u64,
    argv: &[String],
) -> Result<(crate::pulp::proctree::Measured, String)> {
    let log = work.join("flow.log");
    let out = work.join("flow.measure.json");
    let cap_kib = mem_cap_gib * 1024 * 1024;
    let st = Command::new(exe)
        .args(["bench", "corpus", "measure", "--timeout"])
        .arg(timeout_s.to_string())
        .arg("--cap-kib")
        .arg(cap_kib.to_string())
        .arg("--log")
        .arg(&log)
        .arg("--out")
        .arg(&out)
        .arg("--")
        .args(argv)
        .current_dir(work)
        .status()
        .context("cannot start `bench corpus measure`")?;
    let m: crate::pulp::proctree::Measured = std::fs::read_to_string(&out)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .with_context(|| format!("`bench corpus measure` gave no measurement ({st})"))?;
    Ok((m, std::fs::read_to_string(&log).unwrap_or_default()))
}

/// The commit of `nix/openroad-rev.nix`: a bare quoted string, not a nix `rev = "..."`
/// attribute, so `ref_designs::nix_rev` does not read it (as `crate::timing::run` reads it).
/// Printed next to the binary's own `-version` output as the pin that built it.
fn openroad_rev(root: &Path) -> String {
    std::fs::read_to_string(root.join("nix/openroad-rev.nix"))
        .ok()
        .and_then(|s| s.split('"').nth(1).map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// `bin -version`, trimmed, as `bench ref-tools` and `bench ref-synth` print the tools they
/// run: the version the pinned `nix develop .#ref` build actually reports, not a string read
/// out of a nix file.
fn tool_version(bin: &Path) -> Result<String> {
    let out = Command::new(bin)
        .arg("-version")
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The worst (most negative) endpoint slack, in ps.
fn worst(slack: &std::collections::BTreeMap<String, f64>) -> Option<(&str, f64)> {
    slack
        .iter()
        .map(|(n, v)| (n.as_str(), *v))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// Runs the flow and prints the tool version, the settings and the endpoint slack.
///
/// # Errors
/// A missing tool or environment variable, a bad configuration entry, or an `OpenROAD` failure.
pub fn run(root: &Path, o: &Options) -> Result<()> {
    let job = match (&o.design, &o.netlist, &o.sdc, &o.top) {
        (Some(name), ..) => pinned_job(root, name)?,
        (None, Some(netlist), Some(sdc), Some(top)) => Job {
            netlist: netlist.clone(),
            sdc: sdc.clone(),
            top: top.clone(),
            design: None,
        },
        _ => bail!("`bench ref-pnr` needs --design or --netlist, --sdc and --top"),
    };
    let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let version = tool_version(&bin)?;
    let openroad_rev = openroad_rev(root);
    let sc_rev = crate::ref_designs::repo_commit(root);
    let netlist_text = std::fs::read_to_string(&job.netlist)
        .with_context(|| format!("cannot read {}", job.netlist.display()))?;
    let files = match o.kit {
        Kit::Sky130 => sky130_files(root, &netlist_text)?,
        Kit::Asap7 => asap7_files(root)?,
    };
    let utilisation = setting(o.utilisation, DEFAULT_UTILISATION);
    let timeout_s = setting(o.timeout_s, DEFAULT_TIMEOUT_S);
    let mem_cap_gib = setting(o.mem_cap_gib, DEFAULT_MEM_CAP_GIB);
    let kit_name = match o.kit {
        Kit::Sky130 => "sky130",
        Kit::Asap7 => "asap7",
    };
    println!(
        "tools: sc {sc_rev} (this repository), OpenROAD {version} (pinned commit {openroad_rev} \
         of nix/openroad-rev.nix)"
    );
    println!(
        "settings: {}; kit {kit_name}; utilisation {utilisation} (initialize_floorplan \
         -utilization {}); repair: none (no repair_design, repair_timing or \
         repair_clock_nets); timeout {timeout_s} s; memory cap {mem_cap_gib} GiB",
        job.design.as_deref().map_or_else(
            || format!(
                "netlist {}, sdc {}, top {}",
                job.netlist.display(),
                job.sdc.display(),
                job.top
            ),
            |name| format!("design {name}")
        ),
        pct(utilisation.value)
    );
    let slug = job.design.clone().unwrap_or_else(|| job.top.clone());
    let out = root.join("out/ref-pnr").join(&slug);
    std::fs::create_dir_all(&out)?;
    let def_path = out.join("placed.def");
    let text = script(&job, &files, &def_path, utilisation.value);
    let script_path = out.join("flow.tcl");
    std::fs::write(&script_path, &text)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let argv: Vec<String> = [
        bin.display().to_string(),
        "-no_init".to_owned(),
        "-no_splash".to_owned(),
        "-exit".to_owned(),
        script_path.display().to_string(),
    ]
    .to_vec();
    let (measured, log) = measure(&exe, &out, timeout_s.value, mem_cap_gib.value, &argv)?;
    if measured.exit_code != Some(0) {
        bail!("OpenROAD did not exit successfully ({measured:?}):\n{log}");
    }
    let report: ToolOut = parse_tool(&log)?;
    if !report.diagnostics.is_empty() {
        println!(
            "note: OpenROAD printed {} warning(s) or error(s):\n{}",
            report.diagnostics.len(),
            report
                .diagnostics
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    println!(
        "measured: wall {:.1} s, CPU {:.1} s, peak RSS {} KiB, sampled peak {} KiB",
        measured.wall_s, measured.cpu_s, measured.max_rss_kib, measured.sampled_peak_kib
    );
    if let Some((name, slack)) = worst(&report.slack) {
        println!(
            "{} endpoints; worst slack {name} {slack:.3} ps; placed DEF {}",
            report.slack.len(),
            def_path.display()
        );
    } else {
        bail!("no endpoint slack in the OpenROAD output");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> KitFiles {
        KitFiles {
            tech_lef: PathBuf::from("tech.tlef"),
            cell_lefs: vec![PathBuf::from("a.lef"), PathBuf::from("b.lef")],
            libertys: vec![PathBuf::from("hd.lib")],
            site: "unithd".to_owned(),
            io_layer: "met2".to_owned(),
        }
    }

    fn job() -> Job {
        Job {
            netlist: PathBuf::from("top.v"),
            sdc: PathBuf::from("top.sdc"),
            top: "top".to_owned(),
            design: None,
        }
    }

    /// Would fail if `initialize_floorplan` hard-coded a utilisation (mutation: replace the
    /// formatted percentage with the literal `50`), since 0.3 would then still read `50`.
    #[test]
    fn script_reads_the_netlist_sdc_and_utilisation_and_never_repairs() {
        let t = script(&job(), &files(), Path::new("placed.def"), 0.3);
        assert!(
            t.starts_with("read_lef tech.tlef\nread_lef a.lef\nread_lef b.lef\n"),
            "{t}"
        );
        assert!(t.contains("read_liberty hd.lib\n"), "{t}");
        assert!(t.contains("read_verilog top.v\nlink_design top\n"), "{t}");
        assert!(t.contains("read_sdc top.sdc\n"), "{t}");
        assert!(
            t.contains(
                "initialize_floorplan -utilization 30 -aspect_ratio 1 -core_space 2 -site unithd\n"
            ),
            "{t}"
        );
        assert!(t.contains("make_tracks\n"));
        assert!(
            t.contains("place_pins -hor_layers met3 -ver_layers met2\n"),
            "{t}"
        );
        assert!(t.contains("global_placement -skip_io\nglobal_placement\ndetailed_placement\n"));
        assert!(t.contains("write_def placed.def\n"));
        assert!(!t.contains("repair_"));
        assert!(!t.contains("global_route") && !t.contains("detailed_route"));
    }

    /// `-hor_layers` must be the layer one above `io_layer`, not `io_layer` itself: the real
    /// pinned `OpenROAD` (commit 6556255d82c707820dd400e9b8cf331b378b735e) refuses
    /// `place_pins -hor_layers met2 -ver_layers met2` with `[ERROR PPL-0045] Layer met2
    /// preferred direction is not horizontal.` (seen on the end-to-end `cdc-fifo-gray` run
    /// before this function existed); this test is proved by that run, not by a mutation.
    #[test]
    fn hor_layer_is_one_metal_above_the_kit_io_layer() {
        assert_eq!(hor_layer("met2"), "met3");
        assert_eq!(hor_layer("M4"), "M5");
    }

    /// The default utilisation (0.5) is `50`, not a rounding artefact; proved by a mutation
    /// that scales to the wrong percentage (`* 10.0` instead of `* 100.0`) giving `5`.
    #[test]
    fn default_utilisation_is_50_percent() {
        assert_eq!(pct(DEFAULT_UTILISATION), "50");
        assert_eq!(pct(0.125), "12.5");
    }

    /// The flow's own script ends with the exact tail `crate::timing::correlate` prints, so
    /// `parse_tool` reads both outputs the same way; a copy that drifts (a mutation: dropping
    /// the trailing newline of the `foreach` loop) must fail this.
    #[test]
    fn ends_with_the_shared_endpoint_report_tail() {
        let t = script(&job(), &files(), Path::new("placed.def"), 0.5);
        assert!(t.ends_with(endpoint_report_tail()), "{t}");
    }

    #[test]
    fn setting_prints_default_or_given() {
        assert_eq!(setting(None::<f64>, 0.5).to_string(), "0.5 (default)");
        assert_eq!(setting(Some(0.6), 0.5).to_string(), "0.6");
    }

    /// The sky130 library entry of the real configuration has the site and I/O layer this
    /// module needs; proved by a mutation that reads the wrong library key (`sky130` instead
    /// of `sky130_hd`), which would make this `unwrap` panic.
    #[test]
    fn the_sky130_config_has_site_and_io_layer() {
        let root = crate::xtask_dir().join("..");
        let text = std::fs::read_to_string(root.join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        assert_eq!(lib.site.as_deref(), Some("unithd"));
        assert_eq!(lib.io_layer.as_deref(), Some("met2"));
    }

    /// The ASAP7 kit entry of the real configuration resolves to files under `SC_ASAP7`; proved
    /// by a mutation that reads the wrong kit name (`asap7sc7p5t` instead of `asap7`).
    #[test]
    fn the_asap7_kit_has_site_and_io_layer() {
        let root = crate::xtask_dir().join("..");
        let text = std::fs::read_to_string(root.join(CONFIG)).unwrap();
        let e = crate::pulp::kit::entry(&text, "asap7").unwrap();
        assert_eq!(e.site.as_deref(), Some("asap7sc7p5t"));
        assert_eq!(e.io_layer.as_deref(), Some("M4"));
        assert_eq!(e.cell_lefs.len(), 1);
    }

    /// A recorded `OpenROAD` endpoint report (the same text `parse_tool` already reads for
    /// `bench timing-correlate`) gives the worst slack; proved by a mutation that picks the
    /// largest instead of the smallest slack.
    #[test]
    fn worst_picks_the_most_negative_slack() {
        let text = "UNITS 1e-09 1e-12\nEP a/D -0.5\nEP b/D 1.2\nEP y INF\n";
        let report = parse_tool(text).unwrap();
        let (name, slack) = worst(&report.slack).unwrap();
        assert_eq!(name, "a/D");
        assert!((slack + 500.0).abs() < 1e-6, "{slack}");
    }

    /// No command of the script reaches into `repair_design`, `repair_timing` or
    /// `repair_clock_nets`, the exact exclusion the issue's done-when names; proved by the
    /// mutation of adding one of them to the script (fails `script_reads_...never_repairs`
    /// above) and tested again here on the real sky130 path to cover the library-driven text.
    #[test]
    fn no_repair_command_with_real_sky130_files() {
        let root = crate::xtask_dir().join("..");
        let text = std::fs::read_to_string(root.join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        let files = KitFiles {
            tech_lef: PathBuf::from("t.tlef"),
            cell_lefs: vec![],
            libertys: vec![PathBuf::from(&lib.liberty)],
            site: lib.site.clone().unwrap(),
            io_layer: lib.io_layer.clone().unwrap(),
        };
        let t = script(&job(), &files, Path::new("p.def"), 0.5);
        assert!(!t.contains("repair_"));
    }
}
