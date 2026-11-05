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

use crate::pulp::pnr::FloorplanRecord;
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
    /// A corpus variant (`ibex.minimal`) that `bench corpus pnr` ran for `kit`.
    pub variant: Option<String>,
    /// The variant folder of that run; the newest run of the kit when omitted.
    pub run_dir: Option<PathBuf>,
    pub kit: Kit,
    /// Fraction of the core area that `initialize_floorplan -utilization` fills, 0 to 1.
    pub utilisation: Option<f64>,
    /// Wall time limit of the `OpenROAD` run, in seconds.
    pub timeout_s: Option<u64>,
    /// Memory cap of the `OpenROAD` run, in GiB.
    pub mem_cap_gib: Option<u64>,
}

/// `initialize_floorplan -utilization` when `--utilisation` is omitted: the value `bench corpus pnr` gives `floorplan.init`.
const DEFAULT_UTILISATION: f64 = crate::pulp::pnr::FLOORPLAN_UTILISATION;
/// The wall time limit when `--timeout` is omitted.
const DEFAULT_TIMEOUT_S: u64 = 1800;
/// The memory cap when `--mem-cap-gib` is omitted.
const DEFAULT_MEM_CAP_GIB: u64 = 8;

/// Refuses a memory cap above `available_kib`, the `MemAvailable` of the host when the run
/// starts. The cap is enforced by sampling the resident sets of the run, so a cap above the
/// memory that is free leaves the kernel to kill the run (or another process) before the cap
/// does.
fn check_mem_cap(cap_gib: u64, available_kib: u64) -> Result<()> {
    let free_gib = available_kib / (1024 * 1024);
    if cap_gib > free_gib {
        bail!(
            "--mem-cap-gib {cap_gib} is above the {free_gib} GiB of memory available on \
             the host (MemAvailable of /proc/meminfo); lower it or free memory"
        );
    }
    Ok(())
}

/// `MemAvailable` of `/proc/meminfo`, in KiB.
fn mem_available_kib() -> Result<u64> {
    let t = std::fs::read_to_string("/proc/meminfo").context("cannot read /proc/meminfo")?;
    t.lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .context("/proc/meminfo has no MemAvailable")
}

/// A value together with whether it came from its default or was given.
struct Setting<T> {
    value: T,
    given: bool,
}

impl Kit {
    fn name(self) -> &'static str {
        match self {
            Kit::Sky130 => "sky130",
            Kit::Asap7 => "asap7",
        }
    }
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
    /// The name of the output folder.
    slug: String,
    floorplan: Floorplan,
    /// The settings the corpus run used (a corpus variant only).
    record: Option<FloorplanRecord>,
    /// The placed DEF the corpus run wrote (a corpus variant only).
    sc_def: Option<PathBuf>,
}

/// The `initialize_floorplan` shape: aspect ratio and the space between die and core, in um.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Floorplan {
    aspect_ratio: f64,
    core_space_um: f64,
}

/// The shape of the pinned designs.
const PINNED_FLOORPLAN: Floorplan = Floorplan {
    aspect_ratio: 1.0,
    core_space_um: 2.0,
};

/// The newest variant folder of a `bench corpus pnr` sweep for `target` (`sc-pnr-<kit>`) under
/// `pulp_out` (`out/corpus/pulp`) that kept a netlist. Sweep folders start with a UTC stamp, so
/// the name order is the time order.
fn latest_variant_dir(pulp_out: &Path, target: &str, variant: &str) -> Result<PathBuf> {
    let suffix = format!("-{target}");
    let mut sweeps: Vec<PathBuf> = std::fs::read_dir(pulp_out)
        .with_context(|| format!("cannot read {}", pulp_out.display()))?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(&suffix))
        .map(|e| e.path().join(variant))
        .filter(|d| d.join(crate::pulp::pnr::KEPT_NETLIST).is_file())
        .collect();
    sweeps.sort();
    sweeps.pop().with_context(|| {
        format!(
            "no `{}` folder with a {} under {}: run `cargo xtask bench corpus pnr --variant \
             {variant}` first",
            variant,
            crate::pulp::pnr::KEPT_NETLIST,
            pulp_out.display()
        )
    })
}

/// The floorplan settings the corpus run wrote into its variant folder. Missing, or a knob of
/// `floorplan.*` among its `--set` arguments (which this command cannot apply), is an error.
fn read_record(dir: &Path) -> Result<FloorplanRecord> {
    let file = dir.join(crate::pulp::pnr::KEPT_FLOORPLAN);
    let text = std::fs::read_to_string(&file).with_context(|| {
        format!(
            "cannot read {}: run `cargo xtask bench corpus pnr` again",
            file.display()
        )
    })?;
    let r: FloorplanRecord =
        serde_json::from_str(&text).with_context(|| format!("bad {}", file.display()))?;
    if let Some(s) = r.extra_sets.iter().find(|s| s.starts_with("floorplan.")) {
        bail!("the corpus run set `{s}`, which `bench ref-pnr` does not apply");
    }
    Ok(r)
}

/// The job of a corpus variant: the netlist and SDC `bench corpus pnr` kept, and the top of
/// the manifest.
fn variant_job(root: &Path, id: &str, kit: Kit, run_dir: Option<&Path>) -> Result<Job> {
    let m = crate::pulp::manifest::Manifest::parse(
        &std::fs::read_to_string(root.join(crate::pulp::manifest::MANIFEST))
            .with_context(|| crate::pulp::manifest::MANIFEST.to_owned())?,
    )?;
    let v = m
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("unknown corpus variant `{id}`"))?;
    let kit_name = kit.name();
    let dir = match run_dir {
        Some(d) => d.to_path_buf(),
        None => latest_variant_dir(
            &root.join("out/corpus/pulp"),
            &format!("sc-pnr-{kit_name}"),
            id,
        )?,
    };
    let dir =
        std::path::absolute(&dir).with_context(|| format!("cannot resolve {}", dir.display()))?;
    let kept = |name: &str| dir.join(name);
    let (netlist, sdc, def) = (
        kept(crate::pulp::pnr::KEPT_NETLIST),
        kept(crate::pulp::pnr::KEPT_SDC),
        kept(crate::pulp::pnr::KEPT_DEF),
    );
    for f in [&netlist, &sdc, &def] {
        if !f.is_file() {
            bail!(
                "{} does not exist: run `cargo xtask bench corpus pnr --variant {id} --kit {kit_name}` first",
                f.display()
            );
        }
    }
    let record = read_record(&dir)?;
    Ok(Job {
        netlist,
        sdc,
        top: v.top.clone(),
        design: None,
        slug: format!("{id}-{kit_name}"),
        floorplan: Floorplan {
            aspect_ratio: record.aspect_ratio,
            core_space_um: record.core_margin_um,
        },
        record: Some(record),
        sc_def: Some(def),
    })
}

/// The files and floorplan knobs of one technology kit: the tech LEF, the cell LEFs, the
/// Liberty files (load order), the row site and the I/O pin layer.
struct KitFiles {
    /// `(horizontal, vertical)` of `place_pins`, from the tech LEF.
    pin_layers: (String, String),
    tech_lef: PathBuf,
    cell_lefs: Vec<PathBuf>,
    libertys: Vec<PathBuf>,
    site: String,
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
        slug: name.to_owned(),
        floorplan: PINNED_FLOORPLAN,
        record: None,
        sc_def: None,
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
    let tech_lef = PathBuf::from(tech);
    let pin_layers = tech_pin_layers(&tech_lef, &io_layer)?;
    Ok(KitFiles {
        pin_layers,
        tech_lef,
        cell_lefs: cells.iter().map(PathBuf::from).collect(),
        libertys: vec![hd.join(&lib.liberty)],
        site,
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
    let tech_lef = dir.join(&e.tech_lef);
    let pin_layers = tech_pin_layers(&tech_lef, &io_layer)?;
    Ok(KitFiles {
        pin_layers,
        tech_lef,
        cell_lefs: e.cell_lefs.iter().map(|c| dir.join(c)).collect(),
        libertys: e.liberty.iter().map(|l| dir.join(l)).collect(),
        site,
    })
}

/// `initialize_floorplan -utilization` takes a percentage; `0.5` becomes `50`, trimmed of
/// trailing zeros so the script stays readable.
fn pct(utilisation: f64) -> String {
    let s = format!("{:.6}", utilisation * 100.0);
    let s = s.trim_end_matches('0');
    s.trim_end_matches('.').to_owned()
}

/// The Tcl procedure that prints the cell count and the half-perimeter wirelength of the
/// signal nets in database units (`METRIC <step> cells <n> hpwl_dbu <v>`): the bounding box of
/// the pin positions of every net with two pins or more, like `sc-place`'s `hpwl`.
const HPWL_PROC: &str = r#"proc sc_report {step} {
  set block [ord::get_db_block]
  set total 0
  foreach net [$block getNets] {
    if {[$net getSigType] ni {SIGNAL CLOCK}} { continue }
    set xs {}
    set ys {}
    foreach it [$net getITerms] {
      lassign [$it getAvgXY] ok x y
      if {$ok} { lappend xs $x; lappend ys $y }
    }
    foreach bt [$net getBTerms] {
      set bb [$bt getBBox]
      lappend xs [expr {([$bb xMin] + [$bb xMax]) / 2.0}]
      lappend ys [expr {([$bb yMin] + [$bb yMax]) / 2.0}]
    }
    if {[llength $xs] < 2} { continue }
    set total [expr {$total + ([tcl::mathfunc::max {*}$xs] - [tcl::mathfunc::min {*}$xs]) + ([tcl::mathfunc::max {*}$ys] - [tcl::mathfunc::min {*}$ys])}]
  }
  puts "METRIC $step cells [llength [$block getInsts]] hpwl_dbu $total"
}
"#;

/// The Tcl script that reads the placed DEF of the corpus run and prints [`HPWL_PROC`]'s line for it.
fn def_script(files: &KitFiles, def: &Path) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "read_lef {}", files.tech_lef.display());
    for c in &files.cell_lefs {
        let _ = writeln!(t, "read_lef {}", c.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    t.push_str(HPWL_PROC);
    t.push_str("sc_report sc\n");
    t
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
        "initialize_floorplan -utilization {} -aspect_ratio {} -core_space {} -site {}",
        pct(utilisation),
        job.floorplan.aspect_ratio,
        job.floorplan.core_space_um,
        files.site
    );
    // Tracks on the two pin layers only: `place_pins` needs those \[@openroad-ppl\], placement no
    // others, and the ASAP7 tech LEF gives M2 a negative offset that `make_tracks` refuses
    // (`IFP-0039`).
    let _ = writeln!(
        t,
        "make_tracks {}\nmake_tracks {}",
        files.pin_layers.0, files.pin_layers.1
    );
    let _ = writeln!(
        t,
        "place_pins -hor_layers {} -ver_layers {}",
        files.pin_layers.0, files.pin_layers.1
    );
    t.push_str(HPWL_PROC);
    t.push_str("global_placement -skip_io\nglobal_placement\nsc_report global\ndetailed_placement\nsc_report detailed\n");
    let _ = writeln!(t, "write_def {}", out_def.display());
    t.push_str(endpoint_report_tail());
    t
}

/// [`pin_layers`] of the tech LEF file.
fn tech_pin_layers(tech_lef: &Path, io_layer: &str) -> Result<(String, String)> {
    let text = std::fs::read_to_string(tech_lef)
        .with_context(|| format!("cannot read {}", tech_lef.display()))?;
    pin_layers(&text, io_layer).with_context(|| tech_lef.display().to_string())
}

/// The `(horizontal, vertical)` layers of `place_pins` \[@openroad-ppl\], from the routing
/// layers of the tech LEF text: the kit data has one `io_layer`, whose preferred direction the
/// LEF gives, and the other direction is the next routing layer above it, which must have the
/// opposite direction. sky130: `met2` is vertical, so `(met3, met2)`; ASAP7: `M4` is horizontal,
/// so `(M4, M5)`. A layer the LEF does not have, or a next layer with the same direction, is an
/// error.
fn pin_layers(tech_lef: &str, io_layer: &str) -> Result<(String, String)> {
    let mut layers: Vec<(String, String)> = Vec::new();
    let (mut name, mut routing) = (None::<String>, false);
    for line in tech_lef.lines() {
        let w: Vec<&str> = line
            .trim()
            .trim_end_matches(';')
            .split_whitespace()
            .collect();
        match w.as_slice() {
            ["LAYER", n] => (name, routing) = (Some((*n).to_owned()), false),
            ["TYPE", "ROUTING"] => routing = true,
            ["DIRECTION", d] if routing => {
                if let Some(n) = &name {
                    layers.push((n.clone(), (*d).to_owned()));
                }
            }
            _ => {}
        }
    }
    let at = layers
        .iter()
        .position(|(n, _)| n == io_layer)
        .with_context(|| format!("tech LEF has no routing layer `{io_layer}`"))?;
    let (_, dir) = &layers[at];
    let (next, next_dir) = layers
        .get(at + 1)
        .with_context(|| format!("no routing layer above `{io_layer}` in the tech LEF"))?;
    if next_dir == dir {
        bail!("layers `{io_layer}` and `{next}` are both {dir} in the tech LEF");
    }
    match dir.as_str() {
        "HORIZONTAL" => Ok((io_layer.to_owned(), next.clone())),
        "VERTICAL" => Ok((next.clone(), io_layer.to_owned())),
        d => bail!("layer `{io_layer}` has direction {d}"),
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

/// The `METRIC <step> cells <n> hpwl_dbu <v>` lines of the log of [`HPWL_PROC`], as the lines
/// the command prints (`global` and `detailed`, in script order).
fn parse_metrics(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            match w.as_slice() {
                ["METRIC", step, "cells", n, "hpwl_dbu", v] if n.parse::<u64>().is_ok() => {
                    let v: f64 = v.parse().ok()?;
                    let name = match *step {
                        "global" => "OpenROAD, global placement",
                        "detailed" => "OpenROAD, detailed placement",
                        "sc" => "sc placement (placed.def), measured by the same code",
                        _ => return None,
                    };
                    Some(format!("{name}: cells {n}, HPWL {v:.0} dbu"))
                }
                _ => None,
            }
        })
        .collect()
}

/// Runs the flow and prints the tool version, the settings and the endpoint slack.
///
/// # Errors
/// A missing tool or environment variable, a bad configuration entry, or an `OpenROAD` failure.
#[allow(
    clippy::too_many_lines,
    reason = "the settings, the reference run and the measure of the corpus placement in one place"
)]
pub fn run(root: &Path, o: &Options) -> Result<()> {
    let job = match (&o.variant, &o.design, &o.netlist, &o.sdc, &o.top) {
        (Some(id), ..) => variant_job(root, id, o.kit, o.run_dir.as_deref())?,
        (None, Some(name), ..) => pinned_job(root, name)?,
        (None, None, Some(netlist), Some(sdc), Some(top)) => Job {
            netlist: std::path::absolute(netlist)?,
            sdc: std::path::absolute(sdc)?,
            top: top.clone(),
            design: None,
            slug: top.clone(),
            floorplan: PINNED_FLOORPLAN,
            record: None,
            sc_def: None,
        },
        _ => bail!("`bench ref-pnr` needs --design or --netlist, --sdc and --top"),
    };
    let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let version = tool_version(&bin)?;
    let openroad_rev = openroad_rev(root);
    let sc_rev = crate::ref_designs::repo_commit(root);
    let netlist_text = std::fs::read_to_string(&job.netlist)
        .with_context(|| format!("cannot read {}", job.netlist.display()))?;
    let mut files = match o.kit {
        Kit::Sky130 => sky130_files(root, &netlist_text)?,
        Kit::Asap7 => asap7_files(root)?,
    };
    let utilisation = if let Some(r) = &job.record {
        if o.utilisation.is_some() {
            bail!(
                "--utilisation is refused with --variant: the corpus run used {}",
                r.utilisation
            );
        }
        files.site.clone_from(&r.site);
        files.pin_layers = tech_pin_layers(&files.tech_lef, &r.io_layer)?;
        Setting {
            value: r.utilisation,
            given: true,
        }
    } else {
        setting(o.utilisation, DEFAULT_UTILISATION)
    };
    let timeout_s = setting(o.timeout_s, DEFAULT_TIMEOUT_S);
    let mem_cap_gib = setting(o.mem_cap_gib, DEFAULT_MEM_CAP_GIB);
    check_mem_cap(mem_cap_gib.value, mem_available_kib()?)?;
    let kit_name = o.kit.name();
    println!(
        "tools: sc {sc_rev} (this repository), OpenROAD {version} (pinned commit {openroad_rev} \
         of nix/openroad-rev.nix)"
    );
    println!(
        "settings: {}; kit {kit_name}; utilisation {utilisation} (initialize_floorplan \
         -utilization {}, aspect ratio {}, core space {} um); repair: none (no repair_design, repair_timing or \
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
        pct(utilisation.value),
        job.floorplan.aspect_ratio,
        job.floorplan.core_space_um
    );
    let out = root.join("out/ref-pnr").join(&job.slug);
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
    for m in parse_metrics(&log) {
        println!("{m}");
    }
    if let Some(def) = &job.sc_def {
        let dir = out.join("sc-def");
        std::fs::create_dir_all(&dir)?;
        let tcl = dir.join("flow.tcl");
        std::fs::write(&tcl, def_script(&files, def))?;
        let argv: Vec<String> = [
            bin.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            tcl.display().to_string(),
        ]
        .to_vec();
        let (m, log) = measure(&exe, &dir, timeout_s.value, mem_cap_gib.value, &argv)?;
        if m.exit_code != Some(0) {
            bail!("OpenROAD did not read the placed DEF ({m:?}):\n{log}");
        }
        let lines = parse_metrics(&log);
        if lines.is_empty() {
            bail!(
                "no wirelength line in the OpenROAD output for {}:\n{log}",
                def.display()
            );
        }
        for l in lines {
            println!("{l}");
        }
    }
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

    #[test]
    fn a_memory_cap_above_the_available_memory_is_refused() {
        let gib = 1024 * 1024;
        check_mem_cap(52, 52 * gib + 1).unwrap();
        let e = check_mem_cap(53, 52 * gib + 1).unwrap_err().to_string();
        assert!(
            e.contains("--mem-cap-gib 53 is above the 52 GiB of memory available"),
            "{e}"
        );
    }

    fn files() -> KitFiles {
        KitFiles {
            tech_lef: PathBuf::from("tech.tlef"),
            cell_lefs: vec![PathBuf::from("a.lef"), PathBuf::from("b.lef")],
            libertys: vec![PathBuf::from("hd.lib")],
            site: "unithd".to_owned(),
            pin_layers: ("met3".to_owned(), "met2".to_owned()),
        }
    }

    fn job() -> Job {
        Job {
            netlist: PathBuf::from("top.v"),
            sdc: PathBuf::from("top.sdc"),
            top: "top".to_owned(),
            design: None,
            slug: "top".to_owned(),
            floorplan: PINNED_FLOORPLAN,
            record: None,
            sc_def: None,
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
        assert!(t.contains("make_tracks met3\nmake_tracks met2\n"), "{t}");
        assert!(
            t.contains("place_pins -hor_layers met3 -ver_layers met2\n"),
            "{t}"
        );
        assert!(t.contains("global_placement -skip_io\nglobal_placement\nsc_report global\ndetailed_placement\nsc_report detailed\n"));
        assert!(t.contains("write_def placed.def\n"));
        assert!(!t.contains("repair_"));
        assert!(!t.contains("global_route") && !t.contains("detailed_route"));
    }

    const LEF: &str = "LAYER M3\n  TYPE ROUTING ;\n  DIRECTION VERTICAL ;\nEND M3\n\
        LAYER V3\n  TYPE CUT ;\nEND V3\n\
        LAYER M4\n  TYPE ROUTING ;\n  DIRECTION HORIZONTAL ;\nEND M4\n\
        LAYER M5\n  TYPE ROUTING ;\n  DIRECTION VERTICAL ;\nEND M5\n\
        LAYER M6\n  TYPE ROUTING ;\n  DIRECTION VERTICAL ;\nEND M6\n";

    /// ASAP7's `M4` is horizontal and sky130's `met2` vertical, so the pair differs by kit. A
    /// mutation that always returns `(next, io_layer)` fails the first assert.
    #[test]
    fn pin_layers_follow_the_direction_in_the_tech_lef() {
        assert_eq!(
            pin_layers(LEF, "M4").unwrap(),
            ("M4".to_owned(), "M5".to_owned())
        );
        assert_eq!(
            pin_layers(LEF, "M3").unwrap(),
            ("M4".to_owned(), "M3".to_owned())
        );
    }

    #[test]
    fn pin_layers_refuse_a_missing_layer_and_two_layers_of_one_direction() {
        let e = pin_layers(LEF, "M9").unwrap_err().to_string();
        assert!(e.contains("no routing layer `M9`"), "{e}");
        let e = pin_layers(LEF, "M5").unwrap_err().to_string();
        assert!(e.contains("`M5` and `M6` are both VERTICAL"), "{e}");
        let e = pin_layers(LEF, "M6").unwrap_err().to_string();
        assert!(e.contains("no routing layer above `M6`"), "{e}");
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
            pin_layers: ("met3".to_owned(), "met2".to_owned()),
        };
        let t = script(&job(), &files, Path::new("p.def"), 0.5);
        assert!(!t.contains("repair_"));
    }

    fn corpus_job() -> Job {
        Job {
            floorplan: Floorplan {
                aspect_ratio: 1.0,
                core_space_um: 5.0,
            },
            ..job()
        }
    }

    /// The corpus variant's floorplan is the constants of `bench corpus pnr`; a mutation that
    /// hard-codes the pinned shape (2 um) fails.
    #[test]
    fn a_corpus_variant_floorplan_is_the_one_bench_corpus_pnr_uses() {
        let t = script(&corpus_job(), &files(), Path::new("p.def"), 0.5);
        assert!(
            t.contains(
                "initialize_floorplan -utilization 50 -aspect_ratio 1 -core_space 5 -site unithd\n"
            ),
            "{t}"
        );
    }

    #[test]
    fn the_script_reports_cells_and_hpwl_after_global_and_after_detailed_placement() {
        let t = script(&job(), &files(), Path::new("p.def"), 0.5);
        let g = t.find("sc_report global").unwrap();
        let d = t.find("sc_report detailed").unwrap();
        assert!(
            t.find("\nglobal_placement\n").unwrap() < g
                && g < t.find("\ndetailed_placement\n").unwrap()
        );
        assert!(t.find("\ndetailed_placement\n").unwrap() < d);
    }

    #[test]
    fn metrics_are_read_from_the_log() {
        let log = "x\nMETRIC global cells 10 hpwl_dbu 1234.0\nMETRIC detailed cells 10 hpwl_dbu 1200\nMETRIC bad cells x hpwl_dbu 1\n";
        assert_eq!(
            parse_metrics(log),
            [
                "OpenROAD, global placement: cells 10, HPWL 1234 dbu",
                "OpenROAD, detailed placement: cells 10, HPWL 1200 dbu"
            ]
        );
    }

    #[test]
    fn the_newest_sweep_with_a_kept_netlist_is_used() {
        let tmp = tempfile::tempdir().unwrap();
        let mk = |sweep: &str, keep: bool| {
            let d = tmp.path().join(sweep).join("ibex.minimal");
            std::fs::create_dir_all(&d).unwrap();
            if keep {
                std::fs::write(d.join(crate::pulp::pnr::KEPT_NETLIST), "x").unwrap();
            }
            d
        };
        let old = mk("20261101T000000Z-sc-pnr-sky130", true);
        mk("20261102T000000Z-sc-pnr-sky130", false);
        mk("20261103T000000Z-sc-pnr-asap7", true);
        assert_eq!(
            latest_variant_dir(tmp.path(), "sc-pnr-sky130", "ibex.minimal").unwrap(),
            old
        );
        let new = mk("20261104T000000Z-sc-pnr-sky130", true);
        assert_eq!(
            latest_variant_dir(tmp.path(), "sc-pnr-sky130", "ibex.minimal").unwrap(),
            new
        );
        let e = latest_variant_dir(tmp.path(), "sc-pnr-sky130", "other").unwrap_err();
        assert!(
            e.to_string().contains("bench corpus pnr --variant other"),
            "{e}"
        );
    }

    #[test]
    fn the_def_script_reads_the_def_and_measures_it() {
        let t = def_script(&files(), Path::new("/x/placed.def"));
        assert!(
            t.starts_with(
                "read_lef tech.tlef\nread_lef a.lef\nread_lef b.lef\nread_def /x/placed.def\n"
            ),
            "{t}"
        );
        assert!(t.ends_with("sc_report sc\n"), "{t}");
    }

    fn record_dir(json: Option<&str>) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        if let Some(j) = json {
            std::fs::write(tmp.path().join(crate::pulp::pnr::KEPT_FLOORPLAN), j).unwrap();
        }
        tmp
    }

    const RECORD: &str = r#"{"utilisation":0.5,"aspect_ratio":1.0,"core_margin_um":5.0,"site":"unithd","io_layer":"met2","extra_sets":[]}"#;

    /// The shape comes from the corpus run's record; no record, or a floorplan knob among its
    /// sets, is refused.
    #[test]
    fn the_floorplan_record_is_read_and_missing_or_unapplicable_ones_are_refused() {
        let r = read_record(record_dir(Some(RECORD)).path()).unwrap();
        assert_eq!(
            (r.utilisation, r.core_margin_um, r.site.as_str()),
            (0.5, 5.0, "unithd")
        );
        let e = read_record(record_dir(None).path())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("floorplan.json") && e.contains("corpus pnr"),
            "{e}"
        );
        let set = RECORD.replace("\"extra_sets\":[]", "\"extra_sets\":[\"floorplan.x=1\"]");
        let e = read_record(record_dir(Some(&set)).path())
            .unwrap_err()
            .to_string();
        assert!(e.contains("floorplan.x=1"), "{e}");
    }

    /// `OpenROAD` runs in another folder, so every path in its script is absolute; a relative
    /// `--run-dir` is resolved first. A mutation that drops `std::path::absolute` fails this.
    #[test]
    fn a_relative_run_dir_gives_absolute_paths_in_the_job() {
        let root = crate::xtask_dir().join("..");
        let tmp = tempfile::tempdir_in(".").unwrap();
        let dir = tmp.path();
        for n in [
            crate::pulp::pnr::KEPT_NETLIST,
            crate::pulp::pnr::KEPT_SDC,
            crate::pulp::pnr::KEPT_DEF,
        ] {
            std::fs::write(dir.join(n), "x").unwrap();
        }
        std::fs::write(dir.join(crate::pulp::pnr::KEPT_FLOORPLAN), RECORD).unwrap();
        let rel = dir
            .strip_prefix(std::env::current_dir().unwrap())
            .unwrap_or(dir);
        assert!(rel.is_relative(), "{}", rel.display());
        let manifest = std::fs::read_to_string(root.join(crate::pulp::manifest::MANIFEST)).unwrap();
        let id = crate::pulp::manifest::Manifest::parse(&manifest)
            .unwrap()
            .variant[0]
            .id
            .clone();
        let job = variant_job(&root, &id, Kit::Sky130, Some(rel)).unwrap();
        for p in [&job.netlist, &job.sdc, job.sc_def.as_ref().unwrap()] {
            assert!(p.is_absolute(), "{}", p.display());
        }
    }
}
