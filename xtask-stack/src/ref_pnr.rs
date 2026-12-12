//! `cargo xtask bench ref-pnr`: the reference placement of a netlist and SDC by
//! OpenROAD-flow-scripts (ORFS, `SC_ORFS`, `nix/orfs.nix`) with the `OpenROAD` of
//! `nix develop .#ref` (`SC_OPENROAD`), from floorplan through detailed placement.
//!
//! The command writes the design configuration (`config.mk`) from our inputs and runs the ORFS
//! Makefile (`make --file=<SC_ORFS>/flow/Makefile DESIGN_CONFIG=config.mk`), one `make` per
//! stage, each under the hidden `bench corpus measure` (`crate::pulp::proctree`), so every stage
//! has its own wall time, CPU time and peak memory. ORFS runs each stage as its own `OpenROAD`
//! process that reads and writes a database, so one `make` per stage measures exactly one stage.
//! Synthesis is skipped with the ORFS variable `SYNTH_NETLIST_FILES`: the `synth` target copies
//! our netlist and reads it into the first database. Everything that is not our input comes
//! from the platform `config.mk` or the defaults of ORFS (`scripts/variables.yaml`); the
//! command prints every setting the stages read with its source. The ORFS files are read
//! unmodified.
//!
//! Two placed DEFs come out: the ORFS result (`3_5_place_dp`, after `repair_design`) and the
//! detailed placement without repair, which is the ORFS stage `3_5_place_dp` run in a second
//! flow variant whose input is the global placement `3_3_place_gp`. `GPL_KEEP_OVERFLOW = 0`
//! keeps timing-driven global placement from keeping the changes of its own `repair_design`
//! calls, so `3_3_place_gp` has no repair in it. The half-perimeter wirelength of both, and of
//! the placement of the corpus run for a corpus variant, comes from one Tcl procedure
//! ([`HPWL_PROC`]).
//!
//! `--route` continues the flow of the placement with `repair_design` through clock tree
//! synthesis, global routing, detailed routing and filler cells (the ORFS stages `4_1_cts`,
//! `5_1_grt`, `5_2_route`, `5_3_fillcell`), then one `OpenROAD` process reads the routed
//! database, writes `routed.def` and `netlist.v`, and runs the extraction of the platform
//! (`extract_parasitics` with `rcx_patterns.rules`) to write `routed-openrcx.spef`. The SDC is the one the routed stage
//! wrote (`5_route.sdc`), copied as `flow.sdc`. The four files are written as they are and
//! compressed (`.zst`) in `<out>/route/`.
//!
//! Needs `nix develop .#ref`. Not part of CI.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::pulp::pnr::FloorplanRecord;
use crate::ref_synth::{CONFIG, Config};

/// The technology kit. Every pinned design (`--design`) is sky130.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Kit {
    /// `sky130_fd_sc_hd`, TT 025C 1v80 (`SC_SKY130_HD`); ORFS platform `sky130hd`.
    Sky130,
    /// asap7sc7p5t RVT TT NLDM (`SC_ASAP7`); ORFS platform `asap7`.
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
    /// Fraction of the core area the cells fill, 0 to 1 (`CORE_UTILIZATION` in percent).
    pub utilisation: Option<f64>,
    /// Wall time limit of each stage, in seconds.
    pub timeout_s: Option<u64>,
    /// Memory cap of each stage, in GiB.
    pub mem_cap_gib: Option<u64>,
    /// Threads of every `OpenROAD` process (`NUM_CORES`).
    pub threads: Option<u32>,
    /// Continue through routing and write the routed DEF, netlist, SDC and `OpenRCX` SPEF.
    pub route: bool,
}

/// The utilisation when `--utilisation` is omitted: the value `bench corpus pnr` gives `floorplan.init`.
const DEFAULT_UTILISATION: f64 = crate::pulp::pnr::FLOORPLAN_UTILISATION;
/// The wall time limit of each stage when `--timeout` is omitted.
pub(crate) const DEFAULT_TIMEOUT_S: u64 = 1800;
/// The memory cap of each stage when `--mem-cap-gib` is omitted.
pub(crate) const DEFAULT_MEM_CAP_GIB: u64 = 8;

/// The `FLOW_VARIANT` of the ORFS flow.
const BASE: &str = "base";
/// The `FLOW_VARIANT` of the detailed placement without repair.
const NO_REPAIR: &str = "no_repair";
/// The DEF of the ORFS result, in the output folder.
const DEF_REPAIR: &str = "orfs-repair.def";
/// The DEF of the detailed placement without repair, in the output folder.
const DEF_NO_REPAIR: &str = "orfs-no-repair.def";

/// Refuses a memory cap above `available_kib`, the `MemAvailable` of the host when the run
/// starts. The cap is enforced by sampling the resident sets of the run, so a cap above the
/// memory that is free leaves the kernel to kill the run (or another process) before the cap
/// does.
pub(crate) fn check_mem_cap(cap_gib: u64, available_kib: u64) -> Result<()> {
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
pub(crate) fn mem_available_kib() -> Result<u64> {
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

    /// The ORFS platform of the kit.
    fn platform(self) -> &'static str {
        match self {
            Kit::Sky130 => "sky130hd",
            Kit::Asap7 => "asap7",
        }
    }

    /// `CORNER` of the ORFS platform, the corner of the kit's Liberty files (TT), for the
    /// platforms that select one. The `asap7` platform defaults to `BC`; `sky130hd` has one
    /// Liberty file and no `CORNER`.
    fn corner(self) -> Option<&'static str> {
        match self {
            Kit::Sky130 => None,
            Kit::Asap7 => Some("TC"),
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

/// What the flow places: the netlist, the SDC and the top module, resolved from `--design`,
/// `--variant` or the explicit trio.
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

/// The floorplan shape: aspect ratio and the space between die and core, in um.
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

/// The files and floorplan data of one technology kit: the tech LEF, the cell LEFs, the
/// Liberty files, the row site and the I/O pin layers.
struct KitFiles {
    /// `(horizontal, vertical)` pin layers of `place_pins`, from the kit data.
    pin_layers: (Vec<String>, Vec<String>),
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
fn sky130_files(root: &Path) -> Result<KitFiles> {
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
    let io = crate::pulp::kit::IoLayers::of(
        "sky130_hd",
        &lib.io_layers_horizontal,
        &lib.io_layers_vertical,
    )?;
    // The placed DEF of `bench corpus pnr` has the tap cells of the kit, which the netlist does
    // not name, and the single-cell LEF of a tap cell is version 5.5 with a `WELLTAP` class (5.6
    // syntax), which the LEF reader refuses. So the platform's LEF files, the ones ORFS reads,
    // serve: the technology LEF and the merged cell LEF.
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    let platform = orfs.join("flow/platforms/sky130hd/lef");
    let tech_lef = platform.join("sky130_fd_sc_hd.tlef");
    let cell_lefs = vec![platform.join("sky130_fd_sc_hd_merged.lef")];
    let pin_layers = (io.horizontal, io.vertical);
    Ok(KitFiles {
        pin_layers,
        tech_lef,
        cell_lefs,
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
    let io =
        crate::pulp::kit::IoLayers::of("asap7", &e.io_layers_horizontal, &e.io_layers_vertical)?;
    let tech_lef = dir.join(&e.tech_lef);
    let pin_layers = (io.horizontal, io.vertical);
    Ok(KitFiles {
        pin_layers,
        tech_lef,
        cell_lefs: e.cell_lefs.iter().map(|c| dir.join(c)).collect(),
        // The reference tool reads the NLDM files of the same cells: the `_ccs_` files carry the
        // same tables.
        libertys: e
            .liberty
            .iter()
            .map(|l| dir.join(l.replace("_ccs_", "_nldm_")))
            .collect(),
        site,
    })
}

/// `CORE_UTILIZATION` is a percentage; `0.5` becomes `50`, trimmed of trailing zeros.
fn pct(utilisation: f64) -> String {
    let s = format!("{:.6}", utilisation * 100.0);
    let s = s.trim_end_matches('0');
    s.trim_end_matches('.').to_owned()
}

/// The Tcl procedure that prints the cell count and the half-perimeter wirelength of the
/// signal and clock nets in database units (`METRIC <step> cells <n> hpwl_dbu <v>`): the
/// bounding box of the pin positions of every net with two pins or more, like `sc-place`'s
/// `hpwl`. An instance pin sits at the centre of the bounding box of its shapes in the instance
/// (`getBBox`, the oriented master pin box), an I/O pin at the centre of its box, the same
/// positions as `sc-place` takes, so the two totals are equal.
pub(crate) const HPWL_PROC: &str = r#"proc sc_report {step} {
  set block [ord::get_db_block]
  set total 0
  foreach net [$block getNets] {
    if {[$net getSigType] ni {SIGNAL CLOCK}} { continue }
    set xs {}
    set ys {}
    foreach it [$net getITerms] {
      set bb [$it getBBox]
      lappend xs [expr {([$bb xMin] + [$bb xMax]) / 2.0}]
      lappend ys [expr {([$bb yMin] + [$bb yMax]) / 2.0}]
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

/// The Tcl script that reads the placed DEF of the corpus run and prints [`HPWL_PROC`]'s line for
/// it; `macro_lefs` are the views of the memory macros of the run.
fn def_script(files: &KitFiles, macro_lefs: &[PathBuf], def: &Path) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "read_lef {}", files.tech_lef.display());
    for c in files.cell_lefs.iter().chain(macro_lefs) {
        let _ = writeln!(t, "read_lef {}", c.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    t.push_str(HPWL_PROC);
    t.push_str("sc_report sc\n");
    t
}

/// The Tcl script that reads an ORFS database, writes it as a DEF and prints [`HPWL_PROC`]'s
/// line for it under `tag`.
fn export_script(odb: &Path, def: &Path, tag: &str) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "read_db {}", odb.display());
    let _ = writeln!(t, "write_def {}", def.display());
    t.push_str(HPWL_PROC);
    let _ = writeln!(t, "sc_report {tag}");
    t
}

/// The tools the Makefile runs, as `config.mk` names them.
struct Tools {
    openroad: PathBuf,
    yosys: PathBuf,
    python: PathBuf,
}

/// The RTL of a run from the start: what `read_slang` of the ORFS synthesis reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RtlSources {
    /// The source files, in the order of the file list.
    pub files: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    /// The defines of the file list: `NAME` or `NAME=VALUE`.
    pub defines: Vec<String>,
    /// The further options of `read_slang`.
    pub slang_args: Vec<String>,
}

/// What the ORFS flow starts from.
enum Start {
    /// Our netlist; ORFS skips synthesis.
    Netlist(PathBuf),
    /// The RTL; ORFS synthesises it with its own script.
    Rtl(RtlSources),
}

/// Our inputs to the ORFS flow: one `config.mk` line each, with the reason it is ours.
struct DesignConfig {
    platform: &'static str,
    top: String,
    source: Start,
    /// `GPL_KEEP_OVERFLOW = 0`, the placement without repair of `bench ref-pnr`. A run of the
    /// whole flow leaves the variable to ORFS.
    no_gpl_repair: bool,
    sdc: PathBuf,
    utilisation: f64,
    floorplan: Floorplan,
    pin_layers: (Vec<String>, Vec<String>),
    corner: Option<&'static str>,
    threads: u32,
    work_home: PathBuf,
    tools: Tools,
    /// The LEF and Liberty files of the memory macros of a corpus variant (the views
    /// `bench corpus pnr` generated), so both flows place and time the same macros.
    macro_lefs: Vec<PathBuf>,
    macro_libs: Vec<PathBuf>,
    /// The power grid strategy of the platform for a design with macros, on a platform that
    /// selects it only for a design with `BLOCKS` (ASAP7): the flow gets the views, it builds no
    /// block.
    pdn_tcl: Option<PathBuf>,
}

impl DesignConfig {
    /// `(name, value, reason)` of every variable `config.mk` sets, in file order.
    #[allow(
        clippy::too_many_lines,
        reason = "one entry per variable, in file order"
    )]
    fn entries(&self) -> Vec<(&'static str, String, &'static str)> {
        let p = |p: &Path| p.display().to_string();
        let mut e = vec![
            (
                "PLATFORM",
                self.platform.to_owned(),
                "the platform of the kit",
            ),
            ("DESIGN_NAME", self.top.clone(), "the top module"),
        ];
        let words = |v: &[PathBuf]| {
            v.iter()
                .map(|f| f.display().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        match &self.source {
            Start::Netlist(n) => e.push((
                "SYNTH_NETLIST_FILES",
                p(n),
                "our netlist; ORFS skips synthesis",
            )),
            Start::Rtl(r) => {
                e.extend([
                    (
                        "SYNTH_HDL_FRONTEND",
                        "slang".to_owned(),
                        "the sources are SystemVerilog, read as the corpus reads them",
                    ),
                    (
                        "VERILOG_FILES",
                        words(&r.files),
                        "the sources of the variant's file list",
                    ),
                    (
                        "VERILOG_INCLUDE_DIRS",
                        words(&r.include_dirs),
                        "the include folders of the variant's file list",
                    ),
                    (
                        "VERILOG_DEFINES",
                        r.defines
                            .iter()
                            .map(|d| format!("-D{d}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                        "the defines of the variant's file list",
                    ),
                    (
                        "SYNTH_SLANG_ARGS",
                        r.slang_args.join(" "),
                        "the options the corpus gives read_slang",
                    ),
                ]);
            }
        }
        e.extend([
            ("SDC_FILE", p(&self.sdc), "the SDC of the design"),
            (
                "CORE_UTILIZATION",
                pct(self.utilisation),
                "the utilisation of our floorplan, in percent",
            ),
            (
                "CORE_ASPECT_RATIO",
                self.floorplan.aspect_ratio.to_string(),
                "the aspect ratio of our floorplan",
            ),
            (
                "CORE_MARGIN",
                self.floorplan.core_space_um.to_string(),
                "the core margin of our floorplan, in um",
            ),
            (
                "IO_PLACER_H",
                self.pin_layers.0.join(" "),
                "the horizontal pin layers of our floorplan",
            ),
            (
                "IO_PLACER_V",
                self.pin_layers.1.join(" "),
                "the vertical pin layers of our floorplan",
            ),
        ]);
        if !self.macro_lefs.is_empty() {
            e.push((
                "ADDITIONAL_LEFS",
                words(&self.macro_lefs),
                "the generated LEF views of the memory macros of our run",
            ));
        }
        if !self.macro_libs.is_empty() {
            e.push((
                "ADDITIONAL_LIBS",
                words(&self.macro_libs),
                "the generated Liberty views of the memory macros of our run",
            ));
        }
        if let Some(p) = &self.pdn_tcl {
            e.push((
                "PDN_TCL",
                p.display().to_string(),
                "the grid strategy of the platform for a design with macros",
            ));
        }
        if let Some(c) = self.corner {
            e.push((
                "CORNER",
                c.to_owned(),
                "the corner of the kit's Liberty files (TT)",
            ));
        }
        if self.no_gpl_repair {
            e.push((
                "GPL_KEEP_OVERFLOW",
                "0".to_owned(),
                "global placement keeps no repair_design change, so 3_3_place_gp is a placement without repair",
            ));
        }
        e.extend([
            (
                "NUM_CORES",
                self.threads.to_string(),
                "the threads of every OpenROAD process (--threads)",
            ),
            (
                "WORK_HOME",
                p(&self.work_home),
                "the folder of the results, logs and reports",
            ),
            (
                "OPENROAD_EXE",
                p(&self.tools.openroad),
                "the OpenROAD of nix develop .#ref",
            ),
            (
                "YOSYS_EXE",
                p(&self.tools.yosys),
                "the Yosys of nix develop .#ref",
            ),
            (
                "PYTHON_EXE",
                p(&self.tools.python),
                "the Python of nix develop .#ref",
            ),
        ]);
        e
    }

    /// The text of `config.mk`.
    fn text(&self) -> String {
        let mut t = String::from(
            "# The design configuration of `cargo xtask bench ref-pnr`: our inputs only. Every\n\
             # other setting comes from the platform config.mk or the ORFS defaults.\n",
        );
        for (name, value, why) in self.entries() {
            let _ = writeln!(t, "# {why}\nexport {name} = {value}");
        }
        t
    }
}

/// One stage as this command runs it: the `make` targets of one `make` call in a flow variant.
/// The `do-` targets of ORFS run a stage without checking its dependencies; the copy targets
/// (`do-2_floorplan`, `do-3_place`) run with the stage before them.
pub(crate) struct Stage {
    pub(crate) name: &'static str,
    targets: &'static [&'static str],
    variant: &'static str,
}

/// The stages of the ORFS flow up to detailed placement, in order.
const STAGES: [Stage; 10] = [
    Stage {
        name: "1_synth",
        targets: &["synth"],
        variant: BASE,
    },
    Stage {
        name: "2_1_floorplan",
        targets: &["do-2_1_floorplan"],
        variant: BASE,
    },
    Stage {
        name: "2_2_floorplan_macro",
        targets: &["do-2_2_floorplan_macro"],
        variant: BASE,
    },
    Stage {
        name: "2_3_floorplan_tapcell",
        targets: &["do-2_3_floorplan_tapcell"],
        variant: BASE,
    },
    Stage {
        name: "2_4_floorplan_pdn",
        targets: &[
            "do-2_4_floorplan_pdn",
            "do-2_floorplan",
            "do-2_floorplan.sdc",
        ],
        variant: BASE,
    },
    Stage {
        name: "3_1_place_gp_skip_io",
        targets: &["do-3_1_place_gp_skip_io"],
        variant: BASE,
    },
    Stage {
        name: "3_2_place_iop",
        targets: &["do-3_2_place_iop"],
        variant: BASE,
    },
    Stage {
        name: "3_3_place_gp",
        targets: &["do-3_3_place_gp"],
        variant: BASE,
    },
    Stage {
        name: "3_4_place_resized",
        targets: &["do-3_4_place_resized"],
        variant: BASE,
    },
    Stage {
        name: "3_5_place_dp",
        targets: &["do-3_5_place_dp", "do-3_place"],
        variant: BASE,
    },
];

/// The stages after detailed placement, in order.
const LATE_STAGES: [Stage; 5] = [
    Stage {
        name: "4_1_cts",
        targets: &["do-4_1_cts", "do-4_cts"],
        variant: BASE,
    },
    Stage {
        name: "5_1_grt",
        targets: &["do-5_1_grt"],
        variant: BASE,
    },
    Stage {
        name: "5_2_route",
        targets: &["do-5_2_route"],
        variant: BASE,
    },
    Stage {
        name: "5_3_fillcell",
        targets: &["do-5_3_fillcell", "do-5_route", "do-5_route.sdc"],
        variant: BASE,
    },
    Stage {
        name: "6_finish",
        targets: &["do-6_1_fill", "do-6_1_fill.sdc", "do-6_report"],
        variant: BASE,
    },
];

/// The stages `--route` adds after detailed placement: clock tree synthesis, global routing,
/// detailed routing and filler cells. The last one also makes `5_route.odb` and `5_route.sdc`
/// (ORFS copies the database with the fillers and the SDC of global routing).
const ROUTE_STAGES: [Stage; 4] = [
    Stage {
        name: "4_1_cts",
        targets: &["do-4_1_cts", "do-4_cts"],
        variant: BASE,
    },
    Stage {
        name: "5_1_grt",
        targets: &["do-5_1_grt"],
        variant: BASE,
    },
    Stage {
        name: "5_2_route",
        targets: &["do-5_2_route"],
        variant: BASE,
    },
    Stage {
        name: "5_3_fillcell",
        targets: &["do-5_3_fillcell", "do-5_route", "do-5_route.sdc"],
        variant: BASE,
    },
];

/// The files `--route` writes (plain, and compressed with the suffix `.zst`).
pub(crate) const ROUTED_DEF: &str = "routed.def";
pub(crate) const ROUTED_NETLIST: &str = "netlist.v";
pub(crate) const ROUTED_SDC: &str = "flow.sdc";
pub(crate) const ROUTED_SPEF: &str = "routed-openrcx.spef";

/// The Tcl that reads the routed database of ORFS and writes the DEF, the netlist and the
/// SPEF of the extraction with the rules file `rules` of the platform.
fn route_script(odb: &Path, rules: &Path, dir: &Path) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "read_db {}", odb.display());
    let _ = writeln!(t, "write_def {}", dir.join(ROUTED_DEF).display());
    let _ = writeln!(t, "write_verilog {}", dir.join(ROUTED_NETLIST).display());
    let _ = writeln!(t, "extract_parasitics -ext_model_file {}", rules.display());
    let _ = writeln!(t, "write_spef {}", dir.join(ROUTED_SPEF).display());
    t
}

/// Compresses `file` as `<file>.zst` (streamed; memory does not grow with the file).
fn compress(file: &Path) -> Result<()> {
    let mut name = file.as_os_str().to_owned();
    name.push(".zst");
    let src =
        std::fs::File::open(file).with_context(|| format!("cannot read {}", file.display()))?;
    let dst = std::fs::File::create(&name)?;
    zstd::stream::copy_encode(std::io::BufReader::new(src), dst, 19)
        .with_context(|| format!("cannot compress {}", file.display()))
}

/// The detailed placement without repair: the ORFS stage `3_5_place_dp` in the variant
/// [`NO_REPAIR`], whose `3_4_place_resized.odb` is a copy of `3_3_place_gp.odb` of [`BASE`].
const NO_REPAIR_STAGE: Stage = Stage {
    name: "3_5_place_dp (no repair)",
    targets: &["do-3_5_place_dp"],
    variant: NO_REPAIR,
};

/// The `make` command line of `targets` in `variant`.
fn make_argv(
    make: &Path,
    flow: &Path,
    config: &Path,
    variant: &str,
    targets: &[&str],
) -> Vec<String> {
    let mut a = vec![
        make.display().to_string(),
        format!("--file={}", flow.join("Makefile").display()),
        format!("DESIGN_CONFIG={}", config.display()),
        format!("FLOW_VARIANT={variant}"),
    ];
    a.extend(targets.iter().map(|t| (*t).to_owned()));
    a
}

/// The results folder of `variant` (`$(WORK_HOME)/results/<platform>/<top>/<variant>`).
fn results_dir(work_home: &Path, platform: &str, top: &str, variant: &str) -> PathBuf {
    work_home
        .join("results")
        .join(platform)
        .join(top)
        .join(variant)
}

/// The files the no-repair variant starts from, `(from, to)`: the global placement and the
/// constraints of [`BASE`], under the names its detailed placement script loads.
fn no_repair_inputs(base: &Path, no_repair: &Path) -> [(PathBuf, PathBuf); 2] {
    [
        (
            base.join("3_3_place_gp.odb"),
            no_repair.join("3_4_place_resized.odb"),
        ),
        (
            base.join("2_floorplan.sdc"),
            no_repair.join("2_floorplan.sdc"),
        ),
    ]
}

/// Where a setting comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// Our `config.mk` or the `make` command line of this command.
    Ours,
    /// `flow/platforms/<platform>/config.mk`.
    Platform,
    /// The default of `flow/scripts/variables.yaml`.
    OrfsDefault,
    /// Set by the ORFS Makefile itself (`flow/Makefile`, `flow/scripts/variables.mk`).
    OrfsMakefile,
}

impl Source {
    fn label(self, platform: &str) -> String {
        match self {
            Source::Ours => "our input (config.mk)".to_owned(),
            Source::Platform => format!("platform (flow/platforms/{platform}/config.mk)"),
            Source::OrfsDefault => "ORFS default (flow/scripts/variables.yaml)".to_owned(),
            Source::OrfsMakefile => "ORFS Makefile".to_owned(),
        }
    }
}

/// The `export NAME="value"` lines of the `vars.sh` that `make vars` writes
/// (`flow/util/generate-vars.sh`): every variable of the flow after the Makefile resolved it.
fn parse_vars(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("export ")?;
            let (name, value) = rest.split_once('=')?;
            let value = value.strip_prefix('"')?.strip_suffix('"')?;
            Some((name.to_owned(), value.to_owned()))
        })
        .collect()
}

/// The names a Makefile text assigns (`[export] NAME =`, `?=`, `+=`, `:=`).
fn assigned_names(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let l = l.strip_prefix("export ").unwrap_or(l).trim_start();
            let end = l
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(l.len());
            let (name, rest) = l.split_at(end);
            let rest = rest.trim_start();
            let assigns = ["=", "?=", "+=", ":="]
                .iter()
                .any(|op| rest.starts_with(op));
            (!name.is_empty() && assigns).then(|| name.to_owned())
        })
        .collect()
}

/// The names of `flow/scripts/variables.json` (generated from `variables.yaml`) that have a
/// default.
fn defaulted_names(variables_json: &str) -> Result<BTreeSet<String>> {
    let v: serde_json::Value =
        serde_json::from_str(variables_json).context("bad flow/scripts/variables.json")?;
    let o = v
        .as_object()
        .context("flow/scripts/variables.json is not an object")?;
    Ok(o.iter()
        .filter(|(_, e)| e.get("default").is_some_and(|d| !d.is_null()))
        .map(|(k, _)| k.clone())
        .collect())
}

/// The upper-case words of the scripts the stages run: the names of the variables they may
/// read.
fn script_words(texts: &[String]) -> BTreeSet<String> {
    texts
        .iter()
        .flat_map(|t| {
            t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|w| {
                    w.len() > 1
                        && w.starts_with(|c: char| c.is_ascii_uppercase())
                        && w.chars()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                })
                .map(str::to_owned)
        })
        .collect()
}

/// The source of `name`.
fn source_of(
    name: &str,
    ours: &BTreeSet<String>,
    platform: &BTreeSet<String>,
    defaults: &BTreeSet<String>,
) -> Source {
    if ours.contains(name) {
        Source::Ours
    } else if platform.contains(name) {
        Source::Platform
    } else if defaults.contains(name) {
        Source::OrfsDefault
    } else {
        Source::OrfsMakefile
    }
}

/// The settings to print, `(name, value, source)` by name: every resolved variable with a
/// value that the stage scripts name, and every one of ours. The folders of the flow (`*_DIR`)
/// are paths, not settings, and are left out.
fn settings(
    vars: &BTreeMap<String, String>,
    ours: &BTreeSet<String>,
    platform: &BTreeSet<String>,
    defaults: &BTreeSet<String>,
    words: &BTreeSet<String>,
) -> Vec<(String, String, Source)> {
    vars.iter()
        .filter(|(n, v)| {
            ours.contains(*n) || (!v.is_empty() && words.contains(*n) && !n.ends_with("_DIR"))
        })
        .map(|(n, v)| (n.clone(), v.clone(), source_of(n, ours, platform, defaults)))
        .collect()
}

/// Refuses a resolved flow whose value of one of our variables is not ours (the platform
/// assigns it with `=`, after `config.mk`). A variable `make vars` leaves out
/// (`generate-vars.sh` drops `NUM_CORES` and the tool paths) is not checked.
fn check_ours(vars: &BTreeMap<String, String>, ours: &[(&str, String, &str)]) -> Result<()> {
    for (name, value, _) in ours {
        if let Some(v) = vars.get(*name)
            && v != value
        {
            bail!(
                "ORFS resolves {name} to `{v}`, not our `{value}`: the platform config.mk sets it"
            );
        }
    }
    Ok(())
}

/// The variables of the environment that `make` would see as flow variables: a name that the
/// resolved flow has, that is not ours and that the shell sets. ORFS assigns most settings
/// with `?=`, so such a variable would replace the platform or ORFS value while the printed
/// source still names the file; the run is refused instead.
fn env_overrides<'a>(
    vars: &BTreeMap<String, String>,
    ours: &BTreeSet<String>,
    env: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut v: Vec<String> = env
        .into_iter()
        .filter(|n| vars.contains_key(*n) && !ours.contains(*n))
        .map(str::to_owned)
        .collect();
    v.sort();
    v
}

/// The file names of a list of Liberty paths, without a `.gz` suffix, as a set.
fn liberty_names<'a>(paths: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    paths
        .into_iter()
        .filter_map(|p| Path::new(p).file_name())
        .map(|n| {
            let n = n.to_string_lossy();
            n.strip_suffix(".gz").unwrap_or(&n).to_owned()
        })
        .collect()
}

/// Refuses a flow whose Liberty files (`LIB_FILES`) are not, by file name, the Liberty files
/// of the kit and the generated views of the macros (`extra`), or whose row site
/// (`PLACE_SITE`) is not the kit's: both flows time and place with the same library.
fn check_library(
    vars: &BTreeMap<String, String>,
    files: &KitFiles,
    extra: &[PathBuf],
) -> Result<()> {
    let orfs = liberty_names(
        vars.get("LIB_FILES")
            .map(String::as_str)
            .unwrap_or_default()
            .split_whitespace(),
    );
    let ours = liberty_names(
        files
            .libertys
            .iter()
            .chain(extra)
            .filter_map(|p| p.to_str()),
    );
    if orfs != ours {
        bail!(
            "the ORFS platform reads the Liberty files {orfs:?}, the kit {ours:?}: the flows would not time the same library"
        );
    }
    let site = vars
        .get("PLACE_SITE")
        .map(String::as_str)
        .unwrap_or_default();
    if site != files.site {
        bail!(
            "the ORFS platform places on the site `{site}`, the kit on `{}`",
            files.site
        );
    }
    Ok(())
}

/// The ORFS scripts that the stages of [`STAGES`] run, under `flow/scripts`.
const STAGE_SCRIPTS: [&str; 15] = [
    "load.tcl",
    "util.tcl",
    "read_liberty.tcl",
    "report_metrics.tcl",
    "synth_odb.tcl",
    "floorplan.tcl",
    "macro_place.tcl",
    "macro_place_util.tcl",
    "tapcell.tcl",
    "pdn.tcl",
    "global_place_skip_io.tcl",
    "io_placement.tcl",
    "global_place.tcl",
    "resize.tcl",
    "detail_place.tcl",
];

/// The texts of [`STAGE_SCRIPTS`] and of every Tcl file of the platform folder.
fn stage_script_texts(flow: &Path, platform: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for s in STAGE_SCRIPTS {
        let p = flow.join("scripts").join(s);
        out.push(
            std::fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?,
        );
    }
    let mut stack = vec![flow.join("platforms").join(platform)];
    while let Some(d) = stack.pop() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&d)
            .with_context(|| format!("cannot read {}", d.display()))?
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "tcl") {
                out.push(
                    std::fs::read_to_string(&p)
                        .with_context(|| format!("cannot read {}", p.display()))?,
                );
            }
        }
    }
    Ok(out)
}

/// Runs `argv` under the hidden `bench corpus measure` in `work`, with its log as `<name>.log`
/// and its measurement as `<name>.measure.json` in `logs`. Reused instead of calling
/// `proctree::measure_tree` in this process: its reported CPU time and peak memory are those of
/// every child the calling process ever waited for, so the measured run needs a fresh process.
/// The `make` variables of the environment are removed, so a `make` that runs this command
/// passes nothing to the ORFS Makefile.
pub(crate) fn measure(
    exe: &Path,
    work: &Path,
    logs: &Path,
    name: &str,
    timeout_s: u64,
    mem_cap_gib: u64,
    argv: &[String],
) -> Result<(crate::pulp::proctree::Measured, PathBuf)> {
    let log = logs.join(format!("{name}.log"));
    let out = logs.join(format!("{name}.measure.json"));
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
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS")
        .env_remove("MAKELEVEL")
        .status()
        .context("cannot start `bench corpus measure`")?;
    let m: crate::pulp::proctree::Measured = std::fs::read_to_string(&out)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .with_context(|| format!("`bench corpus measure` gave no measurement ({st})"))?;
    Ok((m, log))
}

/// The last `n` lines of the file at `path`.
pub(crate) fn tail(path: &Path, n: usize) -> String {
    let t = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = t.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// The row of a stage: name, wall time, CPU time and peak memory.
fn stage_row(name: &str, m: &crate::pulp::proctree::Measured) -> String {
    format!(
        "{name:<26} {:>9.1} {:>9.1} {:>10} {:>10}",
        m.wall_s,
        m.cpu_s,
        m.max_rss_kib / 1024,
        m.sampled_peak_kib / 1024
    )
}

/// The header of [`stage_row`], in its column widths.
fn stage_header() -> String {
    format!(
        "{:<26} {:>9} {:>9} {:>10} {:>10}",
        "stage", "wall_s", "cpu_s", "rss_mib", "sampled_mib"
    )
}

/// The commit of `nix/openroad-rev.nix`: a bare quoted string, not a nix `rev = "..."`
/// attribute, so `ref_designs::nix_rev` does not read it.
fn openroad_rev(root: &Path) -> String {
    std::fs::read_to_string(root.join("nix/openroad-rev.nix"))
        .ok()
        .and_then(|s| s.split('"').nth(1).map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The commit of `nix/orfs.nix`.
fn orfs_rev(root: &Path) -> String {
    std::fs::read_to_string(root.join("nix/orfs.nix"))
        .ok()
        .and_then(|s| crate::ref_designs::nix_rev(&s).map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The first line of `bin <arg>`, as `bench ref-tools` and `bench ref-synth` print the tools
/// they run: the version the pinned build reports, not a string read out of a nix file.
pub(crate) fn tool_version(bin: &Path, arg: &str) -> Result<String> {
    let out = Command::new(bin)
        .arg(arg)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned())
}

/// The first `program` on `PATH`.
fn on_path(program: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").context("PATH is not set")?;
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
        .with_context(|| format!("`{program}` is not on PATH (run inside `nix develop .#ref`)"))
}

/// The `METRIC <tag> cells <n> hpwl_dbu <v>` line of [`HPWL_PROC`] in a log, as `(cells, hpwl)`.
pub(crate) fn parse_metric(log: &str, tag: &str) -> Option<(u64, f64)> {
    log.lines().find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            ["METRIC", t, "cells", n, "hpwl_dbu", v] if *t == tag => {
                Some((n.parse().ok()?, v.parse().ok()?))
            }
            _ => None,
        }
    })
}

/// Removes what an earlier run left in the output folder `out`.
fn clean_outputs(out: &Path) -> Result<()> {
    for d in ["results", "logs", "objects", "reports", "stages"] {
        let p = out.join(d);
        if p.exists() {
            std::fs::remove_dir_all(&p)
                .with_context(|| format!("cannot remove {}", p.display()))?;
        }
    }
    for f in [DEF_REPAIR, DEF_NO_REPAIR, "settings.tsv", "config.mk"] {
        let p = out.join(f);
        if p.exists() {
            std::fs::remove_file(&p).with_context(|| format!("cannot remove {}", p.display()))?;
        }
    }
    Ok(())
}

/// A prepared ORFS flow: `config.mk` written, the settings resolved, checked and printed.
pub(crate) struct OrfsRun {
    pub(crate) out: PathBuf,
    /// The folder of the logs of the stages under `measure`.
    pub(crate) logs: PathBuf,
    pub(crate) exe: PathBuf,
    config: PathBuf,
    flow: PathBuf,
    make: PathBuf,
    timeout_s: u64,
    mem_cap_gib: u64,
}

impl OrfsRun {
    /// Writes `config.mk` of `cfg` and resolves, checks and prints every setting.
    fn prepare(
        cfg: &DesignConfig,
        files: &KitFiles,
        flow: PathBuf,
        make: PathBuf,
        out: PathBuf,
        (timeout_s, mem_cap_gib): (u64, u64),
    ) -> Result<OrfsRun> {
        let logs = out.join("stages");
        std::fs::create_dir_all(&logs)?;
        let config = out.join("config.mk");
        std::fs::write(&config, cfg.text())?;
        let top = &cfg.top;
        // The settings: `make vars` writes every resolved variable (`flow/util/generate-vars.sh`;
        // `PRESERVE_PATHS` keeps the paths under `WORK_HOME` as they are).
        let vars_out = Command::new(&make)
            .args(&make_argv(&make, &flow, &config, BASE, &["vars"])[1..])
            .current_dir(&out)
            .env("PRESERVE_PATHS", "1")
            .env_remove("MAKEFLAGS")
            .env_remove("MFLAGS")
            .env_remove("MAKELEVEL")
            .output()
            .context("cannot run make vars")?;
        if !vars_out.status.success() {
            bail!(
                "make vars failed:\n{}{}",
                String::from_utf8_lossy(&vars_out.stdout),
                String::from_utf8_lossy(&vars_out.stderr)
            );
        }
        let vars_file = out
            .join("objects")
            .join(cfg.platform)
            .join(top)
            .join(BASE)
            .join("vars.sh");
        let vars = parse_vars(
            &std::fs::read_to_string(&vars_file)
                .with_context(|| format!("cannot read {}", vars_file.display()))?,
        );
        let entries = cfg.entries();
        check_ours(&vars, &entries)?;
        check_library(&vars, files, &cfg.macro_libs)?;
        let mut ours: BTreeSet<String> = entries.iter().map(|(n, ..)| (*n).to_owned()).collect();
        ours.extend(["FLOW_VARIANT".to_owned(), "DESIGN_CONFIG".to_owned()]);
        let env_names: Vec<String> = std::env::vars_os()
            .filter_map(|(k, _)| k.into_string().ok())
            .collect();
        let leaked = env_overrides(&vars, &ours, env_names.iter().map(String::as_str));
        if !leaked.is_empty() {
            bail!(
                "the environment sets the ORFS variables {}, which would replace the platform and \
             ORFS values; unset them",
                leaked.join(", ")
            );
        }
        let platform_cfg = flow.join("platforms").join(cfg.platform).join("config.mk");
        let platform = assigned_names(
            &std::fs::read_to_string(&platform_cfg)
                .with_context(|| format!("cannot read {}", platform_cfg.display()))?,
        );
        let defaults = defaulted_names(
            &std::fs::read_to_string(flow.join("scripts/variables.json"))
                .context("cannot read flow/scripts/variables.json")?,
        )?;
        let words = script_words(&stage_script_texts(&flow, cfg.platform)?);
        let mut shown = settings(&vars, &ours, &platform, &defaults, &words);
        for (name, value, _) in &entries {
            if !vars.contains_key(*name) {
                shown.push(((*name).to_owned(), value.clone(), Source::Ours));
            }
        }
        shown.sort_by(|a, b| a.0.cmp(&b.0));
        println!("settings (FLOW_HOME = {}):", flow.display());
        let mut tsv = String::from("name\tvalue\tsource\n");
        for (name, value, source) in &shown {
            let label = source.label(cfg.platform);
            println!("  {name} = {value}  [{label}]");
            let _ = writeln!(tsv, "{name}\t{value}\t{label}");
        }
        std::fs::write(out.join("settings.tsv"), tsv)?;

        Ok(OrfsRun {
            exe: std::env::current_exe().context("the xtask binary")?,
            out,
            logs,
            config,
            flow,
            make,
            timeout_s,
            mem_cap_gib,
        })
    }

    /// The file with the load average before a stage.
    fn load_file(&self, s: &Stage) -> PathBuf {
        self.logs
            .join(format!("{}.load", s.name.replace([' ', '(', ')'], "_")))
    }

    /// The measurement of a stage that finished in an earlier run in this folder.
    fn finished(&self, s: &Stage) -> Option<StageRun> {
        let file = s.name.replace([' ', '(', ')'], "_");
        let text = std::fs::read_to_string(self.logs.join(format!("{file}.measure.json"))).ok()?;
        let measured: crate::pulp::proctree::Measured = serde_json::from_str(&text).ok()?;
        (measured.exit_code == Some(0)).then(|| StageRun {
            name: s.name,
            measured,
            load: std::fs::read_to_string(self.load_file(s)).unwrap_or_default(),
        })
    }

    /// Runs one stage under `measure`; the caller reads the exit code.
    fn stage(&self, s: &Stage) -> Result<(crate::pulp::proctree::Measured, PathBuf)> {
        let argv = make_argv(&self.make, &self.flow, &self.config, s.variant, s.targets);
        let file = s.name.replace([' ', '(', ')'], "_");
        measure(
            &self.exe,
            &self.out,
            &self.logs,
            &file,
            self.timeout_s,
            self.mem_cap_gib,
            &argv,
        )
    }

    /// Writes the DEF of a database and measures it with [`HPWL_PROC`]: cells and wirelength.
    pub(crate) fn export(
        &self,
        openroad: &Path,
        odb: &Path,
        def: &Path,
        tag: &str,
    ) -> Result<(u64, f64)> {
        if !odb.is_file() {
            bail!("the flow stopped before {}", odb.display());
        }
        let tcl = self.logs.join(format!("export_{tag}.tcl"));
        std::fs::write(&tcl, export_script(odb, def, tag))?;
        let argv = [
            openroad.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            tcl.display().to_string(),
        ];
        let (m, log) = measure(
            &self.exe,
            &self.out,
            &self.logs,
            &format!("export_{tag}"),
            self.timeout_s,
            self.mem_cap_gib,
            &argv,
        )?;
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        parse_metric(&text, tag)
            .filter(|_| m.exit_code == Some(0))
            .with_context(|| {
                format!(
                    "the export of {} failed ({m:?}):\n{}",
                    odb.display(),
                    tail(&log, 40)
                )
            })
    }
}

/// One stage of a run of the whole ORFS flow.
#[derive(Debug, Clone)]
pub(crate) struct StageRun {
    pub name: &'static str,
    pub measured: crate::pulp::proctree::Measured,
    /// The load average before the stage.
    pub load: String,
}

/// The inputs of a run of the whole ORFS flow from RTL.
pub(crate) struct FullJob {
    pub kit: Kit,
    pub top: String,
    pub rtl: RtlSources,
    pub sdc: PathBuf,
    pub utilisation: f64,
    pub aspect_ratio: f64,
    pub core_margin_um: f64,
    pub threads: u32,
    /// The output folder; a run removes what an earlier run left in it.
    pub out: PathBuf,
    pub timeout_s: u64,
    pub mem_cap_gib: u64,
    /// The last stage to run (`4_1_cts` for the corpus: the stage that carries the setup repair
    /// before the clock tree is final); none: every stage.
    pub stop_after: Option<&'static str>,
}

/// The stage of ORFS that carries its clock tree and its setup repair; the corpus flow stops
/// here.
pub(crate) const CTS_STAGE: &str = "4_1_cts";

/// The database the stage `4_1_cts` writes, in the results folder.
pub(crate) const CTS_ODB: &str = "4_1_cts.odb";

/// A run of the whole ORFS flow, up to the stage that failed.
pub(crate) struct FullRun {
    pub run: OrfsRun,
    pub openroad: PathBuf,
    /// The ORFS results and logs of the flow.
    pub results: PathBuf,
    pub orfs_logs: PathBuf,
    pub stages: Vec<StageRun>,
    /// The stage that did not finish and its reason.
    pub failed: Option<(&'static str, String)>,
}

impl FullJob {
    /// The stages of the run in order, up to [`FullJob::stop_after`].
    pub(crate) fn stages(&self) -> Vec<&'static Stage> {
        let mut v = Vec::new();
        for s in STAGES.iter().chain(&LATE_STAGES) {
            v.push(s);
            if self.stop_after == Some(s.name) {
                break;
            }
        }
        v
    }

    /// The folder of the databases of the stages of the run (`results/<platform>/<top>/base`).
    pub(crate) fn results_dir(&self) -> PathBuf {
        self.out
            .join("results")
            .join(self.kit.platform())
            .join(&self.top)
            .join(BASE)
    }

    /// The text of `config.mk`: what a cache key of the run reads.
    pub(crate) fn config_text(&self, root: &Path) -> Result<String> {
        Ok(self.config(root)?.0.text())
    }

    fn config(&self, root: &Path) -> Result<(DesignConfig, KitFiles)> {
        let files = match self.kit {
            Kit::Sky130 => sky130_files(root)?,
            Kit::Asap7 => asap7_files(root)?,
        };
        let cfg = DesignConfig {
            platform: self.kit.platform(),
            top: self.top.clone(),
            source: Start::Rtl(self.rtl.clone()),
            no_gpl_repair: false,
            sdc: self.sdc.clone(),
            utilisation: self.utilisation,
            floorplan: Floorplan {
                aspect_ratio: self.aspect_ratio,
                core_space_um: self.core_margin_um,
            },
            pin_layers: files.pin_layers.clone(),
            corner: self.kit.corner(),
            threads: self.threads,
            work_home: self.out.clone(),
            tools: Tools {
                openroad: crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?,
                yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
                python: on_path("python3")?,
            },
            macro_lefs: Vec::new(),
            macro_libs: Vec::new(),
            pdn_tcl: None,
        };
        Ok((cfg, files))
    }

    /// Runs every stage of the flow, each under `measure`, up to the first that fails. A stage
    /// with a finished measurement in the output folder is not run again, unless `fresh`: the
    /// folder belongs to one configuration.
    ///
    /// # Errors
    /// A missing tool or input, or settings that are not ours. A stage that fails is not an
    /// error: it is in [`FullRun::failed`].
    pub(crate) fn run(&self, root: &Path, fresh: bool) -> Result<FullRun> {
        let orfs = std::env::var_os("SC_ORFS")
            .map(PathBuf::from)
            .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
        if fresh {
            clean_outputs(&self.out)?;
        }
        std::fs::create_dir_all(&self.out)?;
        let (cfg, files) = self.config(root)?;
        let openroad = cfg.tools.openroad.clone();
        let run = OrfsRun::prepare(
            &cfg,
            &files,
            orfs.join("flow"),
            on_path("make")?,
            self.out.clone(),
            (self.timeout_s, self.mem_cap_gib),
        )?;
        let platform = cfg.platform;
        let sub = |d: &str| self.out.join(d).join(platform).join(&self.top).join(BASE);
        let mut out = FullRun {
            openroad,
            results: self.results_dir(),
            orfs_logs: sub("logs"),
            run,
            stages: Vec::new(),
            failed: None,
        };
        for s in self.stages() {
            if let Some(done) = out.run.finished(s) {
                println!("orfs: {} [kept]", stage_row(s.name, &done.measured));
                out.stages.push(StageRun {
                    name: s.name,
                    ..done
                });
                continue;
            }
            let load = crate::pulp::load_average();
            std::fs::write(out.run.load_file(s), &load)?;
            let (m, log) = out.run.stage(s)?;
            println!("orfs: {} [load {load}]", stage_row(s.name, &m));
            let ok = m.exit_code == Some(0);
            out.stages.push(StageRun {
                name: s.name,
                measured: m,
                load,
            });
            if !ok {
                out.failed = Some((s.name, tail(&log, 5)));
                break;
            }
        }
        Ok(out)
    }
}

/// The sum of the numbers before `tail` on the lines of `log` that hold `tail` (`Inserted 5 hold
/// buffers`: `before` is `Inserted`, `tail` is `hold buffers`).
pub(crate) fn sum_counts(log: &str, before: &str, tail: &str) -> f64 {
    log.lines()
        .filter_map(|l| {
            let at = l.find(tail)?;
            let w: Vec<&str> = l[..at].split_whitespace().collect();
            match w.as_slice() {
                [.., b, n] if *b == before => n.parse::<f64>().ok(),
                _ => None,
            }
        })
        .sum()
}

/// The key of a run of ORFS: the pinned flow scripts (`SC_ORFS`, whose path holds their hash),
/// the configuration (with the paths of the pinned tools and sources, which hold theirs) without
/// the folders of this run, and the constraint text.
pub(crate) fn orfs_key(orfs: &Path, config_text: &str, sdc_text: &str) -> String {
    let mut t = format!("{}\n", orfs.display());
    for l in config_text.lines() {
        if l.starts_with("export WORK_HOME") || l.starts_with("export SDC_FILE") {
            continue;
        }
        t.push_str(l);
        t.push('\n');
    }
    t.push_str(sdc_text);
    crate::place_eval::sha256_hex(t.as_bytes())[..16].to_owned()
}

/// The version of the ORFS pin, as `bench ref-pnr` prints it.
pub(crate) fn orfs_version(root: &Path) -> String {
    orfs_rev(root)
}

/// Runs the flow and prints the tools, the settings, a row per stage and the wirelength of
/// both placements.
///
/// # Errors
/// A missing tool or environment variable, a bad configuration entry, a setting that is not
/// ours or not the kit's, or a failing stage.
#[allow(
    clippy::too_many_lines,
    reason = "the inputs, the settings, the stages and the exports of one run in one place"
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
        _ => bail!("`bench ref-pnr` needs --design, --variant, or --netlist, --sdc and --top"),
    };
    let openroad = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let yosys = crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?;
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    let flow = orfs.join("flow");
    let make = on_path("make")?;
    let python = on_path("python3")?;
    std::fs::metadata(&job.netlist)
        .with_context(|| format!("cannot read {}", job.netlist.display()))?;
    let mut files = match o.kit {
        Kit::Sky130 => sky130_files(root)?,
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
        files.pin_layers = (r.io_layers_horizontal.clone(), r.io_layers_vertical.clone());
        Setting {
            value: r.utilisation,
            given: true,
        }
    } else {
        setting(o.utilisation, DEFAULT_UTILISATION)
    };
    let timeout_s = setting(o.timeout_s, DEFAULT_TIMEOUT_S);
    let mem_cap_gib = setting(o.mem_cap_gib, DEFAULT_MEM_CAP_GIB);
    let threads = setting(o.threads, crate::pulp::physical_cores());
    check_mem_cap(mem_cap_gib.value, mem_available_kib()?)?;

    let out = root.join("out/ref-pnr").join(&job.slug);
    clean_outputs(&out)?;
    let cfg = DesignConfig {
        platform: o.kit.platform(),
        top: job.top.clone(),
        source: Start::Netlist(job.netlist.clone()),
        no_gpl_repair: true,
        sdc: job.sdc.clone(),
        utilisation: utilisation.value,
        floorplan: job.floorplan,
        pin_layers: files.pin_layers.clone(),
        corner: o.kit.corner(),
        threads: threads.value,
        work_home: out.clone(),
        tools: Tools {
            openroad: openroad.clone(),
            yosys: yosys.clone(),
            python,
        },
        pdn_tcl: (o.kit == Kit::Asap7 && job.record.as_ref().is_some_and(|r| r.macros.is_some()))
            .then(|| flow.join("platforms/asap7/openRoad/pdn/BLOCKS_grid_strategy.tcl")),
        macro_lefs: job
            .record
            .as_ref()
            .and_then(|r| r.macros.as_ref())
            .map(|m| m.lefs.clone())
            .unwrap_or_default(),
        macro_libs: job
            .record
            .as_ref()
            .and_then(|r| r.macros.as_ref())
            .map(|m| m.libertys.clone())
            .unwrap_or_default(),
    };
    println!(
        "tools: sc {} (this repository), OpenROAD {} (pinned commit {} of nix/openroad-rev.nix), \
         ORFS {} (nix/orfs.nix, {}), {}, {}",
        crate::ref_designs::repo_commit(root),
        tool_version(&openroad, "-version")?,
        openroad_rev(root),
        orfs_rev(root),
        orfs.display(),
        tool_version(&yosys, "-V")?,
        tool_version(&make, "--version")?,
    );
    println!(
        "inputs: {}; kit {}; utilisation {utilisation}; threads {threads}; timeout {timeout_s} s \
         and memory cap {mem_cap_gib} GiB per stage; load average {}",
        job.design.as_deref().map_or_else(
            || format!(
                "netlist {}, sdc {}, top {}",
                job.netlist.display(),
                job.sdc.display(),
                job.top
            ),
            |name| format!("design {name}")
        ),
        o.kit.name(),
        crate::pulp::load_average(),
    );

    let run = OrfsRun::prepare(
        &cfg,
        &files,
        flow,
        make,
        out.clone(),
        (timeout_s.value, mem_cap_gib.value),
    )?;
    let base = results_dir(&out, cfg.platform, &job.top, BASE);
    let no_repair = results_dir(&out, cfg.platform, &job.top, NO_REPAIR);
    println!("{}", stage_header());
    let run_stage = |s: &Stage| -> Result<()> {
        let (m, log) = run.stage(s)?;
        println!("{}", stage_row(s.name, &m));
        if m.exit_code != Some(0) {
            bail!(
                "stage {} did not finish ({m:?}); log {}:\n{}",
                s.name,
                log.display(),
                tail(&log, 40)
            );
        }
        Ok(())
    };
    for s in &STAGES {
        run_stage(s)?;
    }
    std::fs::create_dir_all(&no_repair)?;
    for (from, to) in no_repair_inputs(&base, &no_repair) {
        std::fs::copy(&from, &to)
            .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))?;
    }
    run_stage(&NO_REPAIR_STAGE)?;

    let exports = [
        (
            "no_repair",
            no_repair.join("3_5_place_dp.odb"),
            out.join(DEF_NO_REPAIR),
            "ORFS, detailed placement without repair_design (3_3_place_gp then 3_5_place_dp)",
        ),
        (
            "repair",
            base.join("3_5_place_dp.odb"),
            out.join(DEF_REPAIR),
            "ORFS, detailed placement after repair_design (3_5_place_dp)",
        ),
    ];
    for (tag, odb, def, what) in &exports {
        let (cells, hpwl) = run.export(&openroad, odb, def, tag)?;
        println!(
            "{what}: cells {cells}, HPWL {hpwl:.0} dbu, DEF {}",
            def.display()
        );
    }
    if let Some(def) = &job.sc_def {
        let exe = &run.exe;
        let logs = &run.logs;
        let tcl = logs.join("sc_def.tcl");
        std::fs::write(&tcl, def_script(&files, &cfg.macro_lefs, def))?;
        let argv = [
            openroad.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            tcl.display().to_string(),
        ];
        let (m, log) = measure(
            exe,
            &out,
            logs,
            "sc_def",
            timeout_s.value,
            mem_cap_gib.value,
            &argv,
        )?;
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let Some((cells, hpwl)) = parse_metric(&text, "sc").filter(|_| m.exit_code == Some(0))
        else {
            bail!(
                "OpenROAD did not read {} ({m:?}):\n{}",
                def.display(),
                tail(&log, 40)
            );
        };
        println!(
            "sc placement (placed.def of the corpus run), same measure: cells {cells}, HPWL {hpwl:.0} dbu"
        );
    }
    if o.route {
        let dir = out.join("route");
        std::fs::create_dir_all(&dir)?;
        for s in &ROUTE_STAGES {
            run_stage(s)?;
        }
        let odb = base.join("5_route.odb");
        let rules = run
            .flow
            .join("platforms")
            .join(cfg.platform)
            .join("rcx_patterns.rules");
        if !rules.is_file() {
            bail!("the platform has no {}", rules.display());
        }
        let tcl = run.logs.join("route_export.tcl");
        std::fs::write(&tcl, route_script(&odb, &rules, &dir))?;
        let argv = [
            openroad.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            tcl.display().to_string(),
        ];
        let (m, log) = measure(
            &run.exe,
            &out,
            &run.logs,
            "route_export",
            timeout_s.value,
            mem_cap_gib.value,
            &argv,
        )?;
        println!("{}", stage_row("route_export", &m));
        if m.exit_code != Some(0) {
            bail!(
                "route_export did not finish ({m:?}); log {}:\n{}",
                log.display(),
                tail(&log, 40)
            );
        }
        let sdc = base.join("5_route.sdc");
        std::fs::copy(&sdc, dir.join(ROUTED_SDC))
            .with_context(|| format!("cannot copy {}", sdc.display()))?;
        for f in [ROUTED_DEF, ROUTED_NETLIST, ROUTED_SPEF] {
            compress(&dir.join(f))?;
        }
        println!("routed files in {}", dir.display());
    }
    println!("load average {}", crate::pulp::load_average());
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
            libertys: vec![PathBuf::from("/k/hd.lib")],
            site: "unithd".to_owned(),
            pin_layers: (vec!["met3".to_owned()], vec!["met2".to_owned()]),
        }
    }

    fn config(kit: Kit) -> DesignConfig {
        DesignConfig {
            platform: kit.platform(),
            top: "ibex_top".to_owned(),
            source: Start::Netlist(PathBuf::from("/r/netlist.v")),
            no_gpl_repair: true,
            sdc: PathBuf::from("/r/flow.sdc"),
            utilisation: 0.3,
            floorplan: Floorplan {
                aspect_ratio: 1.0,
                core_space_um: 5.0,
            },
            pin_layers: (
                vec!["M4".to_owned()],
                vec!["M5".to_owned(), "M7".to_owned()],
            ),
            corner: kit.corner(),
            threads: 7,
            work_home: PathBuf::from("/o"),
            tools: Tools {
                openroad: PathBuf::from("/t/openroad"),
                yosys: PathBuf::from("/t/yosys"),
                python: PathBuf::from("/t/python3"),
            },
            macro_lefs: Vec::new(),
            macro_libs: Vec::new(),
            pdn_tcl: None,
        }
    }

    /// A run from RTL names the sources, the frontend and the options, keeps the repair of
    /// global placement of ORFS and has no netlist.
    #[test]
    fn a_run_from_rtl_reads_the_sources_and_leaves_the_repair_to_orfs() {
        let mut c = config(Kit::Sky130);
        c.no_gpl_repair = false;
        c.source = Start::Rtl(RtlSources {
            files: vec![PathBuf::from("/p/a.sv"), PathBuf::from("/p/b.sv")],
            include_dirs: vec![PathBuf::from("/p/inc")],
            defines: vec!["SYNTHESIS".to_owned(), "W=3".to_owned()],
            slang_args: vec!["--allow-use-before-declare".to_owned()],
        });
        let t = c.text();
        for line in [
            "export SYNTH_HDL_FRONTEND = slang\n",
            "export VERILOG_FILES = /p/a.sv /p/b.sv\n",
            "export VERILOG_INCLUDE_DIRS = /p/inc\n",
            "export VERILOG_DEFINES = -DSYNTHESIS -DW=3\n",
            "export SYNTH_SLANG_ARGS = --allow-use-before-declare\n",
        ] {
            assert!(t.contains(line), "{line}: {t}");
        }
        assert!(!t.contains("SYNTH_NETLIST_FILES"), "{t}");
        assert!(!t.contains("GPL_KEEP_OVERFLOW"), "{t}");
    }

    /// The stages of the whole flow go on from detailed placement to the final report.
    #[test]
    fn the_route_script_extracts_from_the_routed_database_with_the_platform_rules() {
        let t = route_script(
            Path::new("/r/5_route.odb"),
            Path::new("/p/rcx_patterns.rules"),
            Path::new("/o"),
        );
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(
            lines,
            [
                "read_db /r/5_route.odb",
                "write_def /o/routed.def",
                "write_verilog /o/netlist.v",
                "extract_parasitics -ext_model_file /p/rcx_patterns.rules",
                "write_spef /o/routed-openrcx.spef",
            ]
        );
    }

    #[test]
    fn the_route_stages_are_the_orfs_stages_through_detailed_routing() {
        let names: Vec<&str> = ROUTE_STAGES.iter().map(|s| s.name).collect();
        assert_eq!(names, ["4_1_cts", "5_1_grt", "5_2_route", "5_3_fillcell"]);
        assert!(ROUTE_STAGES[3].targets.contains(&"do-5_route.sdc"));
    }

    #[test]
    fn the_late_stages_run_in_orfs_order_from_the_clock_tree_to_the_final_report() {
        let names: Vec<&str> = LATE_STAGES.iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "4_1_cts",
                "5_1_grt",
                "5_2_route",
                "5_3_fillcell",
                "6_finish"
            ]
        );
        assert!(LATE_STAGES.iter().all(|s| s.variant == BASE));
        assert!(LATE_STAGES[4].targets.contains(&"do-6_report"));
    }

    /// The views of the macros go to ORFS, and its Liberty list must then hold them.
    #[test]
    fn macro_views_are_additional_files() {
        let mut c = config(Kit::Sky130);
        c.macro_lefs = vec![PathBuf::from("/v/m.lef"), PathBuf::from("/v/n.lef")];
        c.macro_libs = vec![PathBuf::from("/v/m.lib"), PathBuf::from("/v/n.lib")];
        let t = c.text();
        assert!(
            t.contains("export ADDITIONAL_LEFS = /v/m.lef /v/n.lef\n"),
            "{t}"
        );
        assert!(
            t.contains("export ADDITIONAL_LIBS = /v/m.lib /v/n.lib\n"),
            "{t}"
        );
        let mut vars = BTreeMap::new();
        vars.insert(
            "LIB_FILES".to_owned(),
            "/p/hd.lib /v/m.lib /v/n.lib".to_owned(),
        );
        vars.insert("PLACE_SITE".to_owned(), "unithd".to_owned());
        check_library(&vars, &files(), &c.macro_libs).unwrap();
        let e = check_library(&vars, &files(), &[]).unwrap_err().to_string();
        assert!(e.contains("would not time the same library"), "{e}");
        assert!(!config(Kit::Sky130).text().contains("ADDITIONAL_"));
    }

    /// Every input lands on its ORFS variable; a mutation that writes the utilisation as a
    /// fraction (`0.3`) or drops the no-repair setting fails.
    #[test]
    fn config_mk_has_our_inputs_and_nothing_else() {
        let t = config(Kit::Asap7).text();
        for line in [
            "export PLATFORM = asap7\n",
            "export DESIGN_NAME = ibex_top\n",
            "export SYNTH_NETLIST_FILES = /r/netlist.v\n",
            "export SDC_FILE = /r/flow.sdc\n",
            "export CORE_UTILIZATION = 30\n",
            "export CORE_ASPECT_RATIO = 1\n",
            "export CORE_MARGIN = 5\n",
            "export IO_PLACER_H = M4\n",
            "export IO_PLACER_V = M5 M7\n",
            "export CORNER = TC\n",
            "export GPL_KEEP_OVERFLOW = 0\n",
            "export NUM_CORES = 7\n",
            "export WORK_HOME = /o\n",
            "export OPENROAD_EXE = /t/openroad\n",
            "export YOSYS_EXE = /t/yosys\n",
            "export PYTHON_EXE = /t/python3\n",
        ] {
            assert!(t.contains(line), "{line}: {t}");
        }
        let exports = t.lines().filter(|l| l.starts_with("export ")).count();
        assert_eq!(exports, 16, "{t}");
        // Every export line has its reason on the line before.
        let lines: Vec<&str> = t.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            if l.starts_with("export ") {
                assert!(lines[i - 1].starts_with("# "), "{l}");
            }
        }
    }

    /// sky130hd has one Liberty file and no corner; a mutation that always writes `CORNER`
    /// fails.
    #[test]
    fn sky130_sets_no_corner() {
        let t = config(Kit::Sky130).text();
        assert!(t.contains("export PLATFORM = sky130hd\n"), "{t}");
        assert!(!t.contains("CORNER"), "{t}");
    }

    #[test]
    fn the_stages_run_in_orfs_order_through_detailed_placement() {
        let names: Vec<&str> = STAGES.iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "1_synth",
                "2_1_floorplan",
                "2_2_floorplan_macro",
                "2_3_floorplan_tapcell",
                "2_4_floorplan_pdn",
                "3_1_place_gp_skip_io",
                "3_2_place_iop",
                "3_3_place_gp",
                "3_4_place_resized",
                "3_5_place_dp",
            ]
        );
        assert!(STAGES.iter().all(|s| s.variant == BASE));
        // The copies that the next stage loads run with the stage that writes their source.
        assert_eq!(
            STAGES[4].targets,
            [
                "do-2_4_floorplan_pdn",
                "do-2_floorplan",
                "do-2_floorplan.sdc"
            ]
        );
        assert_eq!(STAGES[9].targets, ["do-3_5_place_dp", "do-3_place"]);
        assert_eq!(NO_REPAIR_STAGE.targets, ["do-3_5_place_dp"]);
        assert_eq!(NO_REPAIR_STAGE.variant, NO_REPAIR);
    }

    #[test]
    fn make_runs_the_orfs_makefile_with_our_config_and_variant() {
        let a = make_argv(
            Path::new("/bin/make"),
            Path::new("/orfs/flow"),
            Path::new("/o/config.mk"),
            NO_REPAIR,
            NO_REPAIR_STAGE.targets,
        );
        assert_eq!(
            a,
            [
                "/bin/make",
                "--file=/orfs/flow/Makefile",
                "DESIGN_CONFIG=/o/config.mk",
                "FLOW_VARIANT=no_repair",
                "do-3_5_place_dp",
            ]
        );
    }

    /// The no-repair variant loads the global placement of the base variant under the name of
    /// the resized database; a mutation that copies `3_4_place_resized.odb` (with repair)
    /// fails.
    #[test]
    fn the_no_repair_variant_starts_from_the_global_placement() {
        let base = results_dir(Path::new("/o"), "asap7", "top", BASE);
        let nr = results_dir(Path::new("/o"), "asap7", "top", NO_REPAIR);
        assert_eq!(base, Path::new("/o/results/asap7/top/base"));
        assert_eq!(
            no_repair_inputs(&base, &nr),
            [
                (
                    PathBuf::from("/o/results/asap7/top/base/3_3_place_gp.odb"),
                    PathBuf::from("/o/results/asap7/top/no_repair/3_4_place_resized.odb")
                ),
                (
                    PathBuf::from("/o/results/asap7/top/base/2_floorplan.sdc"),
                    PathBuf::from("/o/results/asap7/top/no_repair/2_floorplan.sdc")
                ),
            ]
        );
    }

    /// The procedure puts an instance pin at the centre of the bounding box of its shapes in the
    /// instance, as `sc-place` does (`PlaceModel::pin_off2`), and an I/O pin at the centre of
    /// its box; the mean of the shape centres (`getAvgXY`) differs from it on cells with
    /// several pin shapes. A mutation back to `getAvgXY` fails.
    #[test]
    fn the_wirelength_procedure_takes_the_centre_of_the_pin_box() {
        assert!(
            HPWL_PROC.contains(
                "foreach it [$net getITerms] {\n      set bb [$it getBBox]\n      \
                 lappend xs [expr {([$bb xMin] + [$bb xMax]) / 2.0}]\n      \
                 lappend ys [expr {([$bb yMin] + [$bb yMax]) / 2.0}]\n    }"
            ),
            "{HPWL_PROC}"
        );
        assert!(!HPWL_PROC.contains("getAvgXY"), "{HPWL_PROC}");
        assert!(
            HPWL_PROC.contains("foreach bt [$net getBTerms]"),
            "{HPWL_PROC}"
        );
    }

    #[test]
    fn the_export_script_writes_the_def_and_measures_the_database() {
        let t = export_script(
            Path::new("/r/3_5_place_dp.odb"),
            Path::new("/o/x.def"),
            "repair",
        );
        assert!(
            t.starts_with("read_db /r/3_5_place_dp.odb\nwrite_def /o/x.def\nproc sc_report"),
            "{t}"
        );
        assert!(t.ends_with("sc_report repair\n"), "{t}");
    }

    const VARS: &str = "export FLOW_HOME=${FLOW_HOME:-$(pwd)}\n\
        export CORE_UTILIZATION=\"30\"\n\
        export PLACE_DENSITY=\"0.60\"\n\
        export GPL_TIMING_DRIVEN=\"1\"\n\
        export LIB_FILES=\"${FLOW_HOME}/platforms/sky130hd/lib/hd.lib.gz\"\n\
        export PLACE_SITE=\"unithd\"\n\
        export KLAYOUT_TECH_FILE=\"x.lyt\"\n\
        export RESULTS_DIR=\"/o/results\"\n\
        export EMPTY=\"\"\n";

    #[test]
    fn vars_are_read_from_the_generated_file() {
        let v = parse_vars(VARS);
        assert_eq!(v["CORE_UTILIZATION"], "30");
        assert_eq!(v["EMPTY"], "");
        assert_eq!(v.len(), 8, "{v:?}");
    }

    const PLATFORM_CFG: &str = "export PLACE_DENSITY ?= 0.60\n\
        export LIB_FILES += $(X)\n\
        PLACE_SITE = unithd\n\
        ifeq ($(A),)\n\
        # export COMMENTED = 1\n\
        export KLAYOUT_TECH_FILE := x\n";

    #[test]
    fn platform_assignments_are_found_with_every_operator() {
        let n = assigned_names(PLATFORM_CFG);
        let want: BTreeSet<String> = [
            "KLAYOUT_TECH_FILE",
            "LIB_FILES",
            "PLACE_DENSITY",
            "PLACE_SITE",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(n, want);
    }

    #[test]
    fn defaults_are_the_variables_json_entries_with_a_default() {
        let d = defaulted_names(
            r#"{"GPL_TIMING_DRIVEN":{"default":1},"CORE_UTILIZATION":{"stages":["floorplan"]},"X":{"default":null}}"#,
        )
        .unwrap();
        assert_eq!(d.into_iter().collect::<Vec<_>>(), ["GPL_TIMING_DRIVEN"]);
        let e = defaulted_names("[1]").unwrap_err().to_string();
        assert!(e.contains("is not an object"), "{e}");
    }

    /// Each setting gets the first source that assigns it, ours first; a variable the stage
    /// scripts never name is left out unless it is ours.
    #[test]
    fn settings_carry_their_source() {
        let vars = parse_vars(VARS);
        let ours: BTreeSet<String> = ["CORE_UTILIZATION".to_owned()].into();
        let platform = assigned_names(PLATFORM_CFG);
        let defaults: BTreeSet<String> =
            ["GPL_TIMING_DRIVEN".to_owned(), "PLACE_DENSITY".to_owned()].into();
        let words = script_words(&[
            "if { $::env(GPL_TIMING_DRIVEN) } { x $::env(PLACE_DENSITY) }\n\
             read_liberty $::env(LIB_FILES) $::env(PLACE_SITE) $::env(EMPTY) $::env(RESULTS_DIR)"
                .to_owned(),
        ]);
        let s = settings(&vars, &ours, &platform, &defaults, &words);
        let got: Vec<(&str, Source)> = s.iter().map(|(n, _, src)| (n.as_str(), *src)).collect();
        assert_eq!(
            got,
            [
                ("CORE_UTILIZATION", Source::Ours),
                ("GPL_TIMING_DRIVEN", Source::OrfsDefault),
                ("LIB_FILES", Source::Platform),
                ("PLACE_DENSITY", Source::Platform),
                ("PLACE_SITE", Source::Platform),
            ]
        );
        assert_eq!(
            source_of("RESULTS_DIR", &ours, &platform, &defaults),
            Source::OrfsMakefile
        );
        assert_eq!(
            Source::Platform.label("asap7"),
            "platform (flow/platforms/asap7/config.mk)"
        );
    }

    #[test]
    fn script_words_are_upper_case_identifiers() {
        let w = script_words(&["set x $::env(CORE_MARGIN); puts \"A b_C D2\"".to_owned()]);
        let got: Vec<&str> = w.iter().map(String::as_str).collect();
        assert_eq!(got, ["CORE_MARGIN", "D2"]);
    }

    /// The platform assigns `PLACE_SITE` with `=` after `config.mk`; a value of ours that ORFS
    /// resolves otherwise is refused with both values named.
    #[test]
    fn an_input_the_platform_overrides_is_refused() {
        let vars = parse_vars(VARS);
        check_ours(&vars, &[("CORE_UTILIZATION", "30".to_owned(), "")]).unwrap();
        check_ours(&vars, &[("NUM_CORES", "4".to_owned(), "")]).unwrap();
        let e = check_ours(&vars, &[("PLACE_SITE", "core".to_owned(), "")])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("ORFS resolves PLACE_SITE to `unithd`, not our `core`"),
            "{e}"
        );
    }

    /// A flow variable in the environment that is not ours is found, ours and other names are
    /// not; a mutation that drops the `ours` filter fails the first assert.
    #[test]
    fn flow_variables_in_the_environment_are_found() {
        let vars = parse_vars(VARS);
        let ours: BTreeSet<String> = ["CORE_UTILIZATION".to_owned()].into();
        assert_eq!(
            env_overrides(
                &vars,
                &ours,
                ["PATH", "CORE_UTILIZATION", "PLACE_DENSITY", "HOME"]
            ),
            ["PLACE_DENSITY"]
        );
        assert_eq!(env_overrides(&vars, &ours, ["PATH"]), Vec::<String>::new());
    }

    /// The Liberty files are compared by file name without `.gz`; another file or another site
    /// is refused.
    #[test]
    fn the_platform_library_must_be_the_kits() {
        let vars = parse_vars(VARS);
        check_library(&vars, &files(), &[]).unwrap();
        let mut other = files();
        other.libertys = vec![PathBuf::from("/k/ff.lib")];
        let e = check_library(&vars, &other, &[]).unwrap_err().to_string();
        assert!(
            e.contains("Liberty files {\"hd.lib\"}, the kit {\"ff.lib\"}"),
            "{e}"
        );
        let mut other = files();
        other.site = "core".to_owned();
        let e = check_library(&vars, &other, &[]).unwrap_err().to_string();
        assert!(e.contains("site `unithd`, the kit on `core`"), "{e}");
    }

    #[test]
    fn metrics_are_read_by_tag() {
        let log = "x\nMETRIC repair cells 10 hpwl_dbu 1234.0\nMETRIC no_repair cells 9 hpwl_dbu 1200\nMETRIC bad cells x hpwl_dbu 1\n";
        assert_eq!(parse_metric(log, "repair"), Some((10, 1234.0)));
        assert_eq!(parse_metric(log, "no_repair"), Some((9, 1200.0)));
        assert_eq!(parse_metric(log, "bad"), None);
        assert_eq!(parse_metric(log, "sc"), None);
    }

    /// The default utilisation (0.5) is `50`, not a rounding artefact; proved by a mutation
    /// that scales to the wrong percentage (`* 10.0` instead of `* 100.0`) giving `5`.
    #[test]
    fn default_utilisation_is_50_percent() {
        assert_eq!(pct(DEFAULT_UTILISATION), "50");
        assert_eq!(pct(0.125), "12.5");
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
    fn the_sky130_config_has_site_and_io_layers() {
        let root = crate::xtask_dir().join("..");
        let text = std::fs::read_to_string(root.join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        assert_eq!(lib.site.as_deref(), Some("unithd"));
        assert_eq!(
            (
                lib.io_layers_horizontal.as_slice(),
                lib.io_layers_vertical.as_slice()
            ),
            (
                &["met3".to_owned()][..],
                &["met2".to_owned(), "met4".to_owned()][..]
            )
        );
    }

    /// The ASAP7 kit entry of the real configuration resolves to files under `SC_ASAP7`; proved
    /// by a mutation that reads the wrong kit name (`asap7sc7p5t` instead of `asap7`).
    #[test]
    fn the_asap7_kit_has_site_and_io_layers() {
        let root = crate::xtask_dir().join("..");
        let text = std::fs::read_to_string(root.join(CONFIG)).unwrap();
        let e = crate::pulp::kit::entry(&text, "asap7").unwrap();
        assert_eq!(e.site.as_deref(), Some("asap7sc7p5t"));
        assert_eq!(
            (
                e.io_layers_horizontal.as_slice(),
                e.io_layers_vertical.as_slice()
            ),
            (
                &["M4".to_owned()][..],
                &["M5".to_owned(), "M7".to_owned()][..]
            )
        );
        assert_eq!(e.cell_lefs.len(), 1);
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
        let t = def_script(&files(), &[], Path::new("/x/placed.def"));
        assert!(
            t.starts_with(
                "read_lef tech.tlef\nread_lef a.lef\nread_lef b.lef\nread_def /x/placed.def\n"
            ),
            "{t}"
        );
        assert!(t.ends_with("sc_report sc\n"), "{t}");
        // The views of the macros come after the cells, before the DEF.
        let t = def_script(
            &files(),
            &[PathBuf::from("m.lef")],
            Path::new("/x/placed.def"),
        );
        assert!(
            t.starts_with(
                "read_lef tech.tlef\nread_lef a.lef\nread_lef b.lef\nread_lef m.lef\nread_def /x/placed.def\n"
            ),
            "{t}"
        );
    }

    fn record_dir(json: Option<&str>) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        if let Some(j) = json {
            std::fs::write(tmp.path().join(crate::pulp::pnr::KEPT_FLOORPLAN), j).unwrap();
        }
        tmp
    }

    const RECORD: &str = r#"{"utilisation":0.5,"aspect_ratio":1.0,"core_margin_um":5.0,"site":"unithd","place_density":0.6,"io_layers_horizontal":["met3"],"io_layers_vertical":["met2"],"extra_sets":[]}"#;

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

    /// `make` runs in another folder, so every path of the design configuration is absolute; a
    /// relative `--run-dir` is resolved first. A mutation that drops `std::path::absolute`
    /// fails this.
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
