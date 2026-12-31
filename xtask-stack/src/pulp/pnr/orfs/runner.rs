//! The one runner of the pinned OpenROAD-flow-scripts (ORFS, `SC_ORFS`, `nix/orfs.nix`) with the
//! `OpenROAD` of `nix develop .#ref` (`SC_OPENROAD`): `bench corpus pnr --flow orfs` runs it for
//! every stage from synthesis through the final report of the flow.
//!
//! The runner writes the design configuration (`config.mk`) from our inputs and runs the ORFS
//! Makefile (`make --file=<SC_ORFS>/flow/Makefile DESIGN_CONFIG=config.mk`), one `make` per
//! stage, each under the hidden `bench corpus measure` (`crate::pulp::proctree`), so every stage
//! has its own wall time, CPU time and peak memory. ORFS runs each stage as its own `OpenROAD`
//! process that reads and writes a database, so one `make` per stage measures exactly one stage.
//! The flow starts from the RTL ([`Start::Rtl`]) or from a netlist of ours ([`Start::Netlist`]):
//! the `synth` target then copies the netlist and reads it into the first database, as the ORFS
//! variable `SYNTH_NETLIST_FILES` says. Everything that is not our input comes from the platform
//! `config.mk` or the defaults of ORFS (`scripts/variables.yaml`); the runner prints every
//! setting the stages read with its source. The ORFS files are read unmodified.
//!
//! Our stage names (`synth`, `placement`, `cts`, `routing`) select the ORFS stages ([`select`]).
//! The key of each stage is the key of the stage before it plus the settings that stage reads
//! ([`stage_keys`]), so the stage database of an earlier run is reused ([`cache`]) and the minimum
//! period search, whose constraint file the synthesis does not read, runs synthesis once.
//!
//! With `no_repair` the run also leaves the detailed placement without repair: `GPL_KEEP_OVERFLOW
//! = 0` keeps timing-driven global placement from keeping the changes of its own `repair_design`
//! calls, so `3_3_place_gp` has no repair in it, and the ORFS stage `3_5_place_dp` is run again in
//! a second flow variant whose input is that global placement.
//!
//! The routing stages end with one `OpenROAD` process that reads the routed database, writes
//! `routed.def` and `netlist.v`, and runs the extraction of the platform (`extract_parasitics`
//! with `rcx_patterns.rules`) to write `routed-openrcx.spef`. The SDC is the one the routed stage
//! wrote (`5_route.sdc`), copied as `flow.sdc`. The four files are written as they are and
//! compressed (`.zst`) in `<out>/route/`.
//!
//! Needs `nix develop .#ref`. Not part of CI.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::cache;
use crate::pulp::kit::{Kit, OrfsSetting, orfs_settings};
use crate::pulp::kit_table::{CONFIG, Config};
use crate::pulp::proc::{HPWL_PROC, measure, parse_metric, tail};

/// The `FLOW_VARIANT` of the ORFS flow.
const BASE: &str = "base";
/// The `FLOW_VARIANT` of the detailed placement without repair.
const NO_REPAIR: &str = "no_repair";
/// The DEF of the detailed placement without repair, in the output folder.
const DEF_NO_REPAIR: &str = "orfs-no-repair.def";
/// The DEF of the ORFS result with repair, in the output folder.
const DEF_REPAIR: &str = "orfs-repair.def";

impl Kit {
    /// `CORNER` of the ORFS platform, the corner of the kit's Liberty files (TT), for the
    /// platforms that select one. The `asap7` platform defaults to `BC`; `sky130hd` has one
    /// Liberty file and no `CORNER`.
    fn corner(self) -> Option<&'static str> {
        self.facts().platform_corner.as_deref()
    }
}

/// The floorplan shape: aspect ratio and the space between die and core, in um.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Floorplan {
    aspect_ratio: f64,
    core_space_um: f64,
}

/// The files and floorplan data of one technology kit: the tech LEF, the cell LEFs, the
/// Liberty files, the row site and the I/O pin layers.
struct KitFiles {
    /// `(horizontal, vertical)` pin layers of `place_pins`, from the kit data.
    pin_layers: (Vec<String>, Vec<String>),
    libertys: Vec<PathBuf>,
    site: String,
}

/// The `(horizontal, vertical)` pin layers of `place_pins` for `kit`, from the kit data
/// (`IO_PLACER_H`, `IO_PLACER_V`).
pub(crate) fn pin_layers(root: &Path, kit: Kit) -> Result<(Vec<String>, Vec<String>)> {
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let d = crate::pulp::kit::data(&text, kit)?;
    let io =
        crate::pulp::kit::IoLayers::of(&d.label, &d.io_layers_horizontal, &d.io_layers_vertical)?;
    Ok((io.horizontal, io.vertical))
}

/// The files and layers of `kit` for the reference flow, from its entry in
/// `bench/reference/synth.toml`.
fn kit_files(root: &Path, kit: Kit) -> Result<KitFiles> {
    let f = kit.facts();
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let d = crate::pulp::kit::data(&text, kit)?;
    let site = d
        .site
        .clone()
        .with_context(|| format!("{CONFIG}: {} has no `site`", d.what()))?;
    let pin_layers = pin_layers(root, kit)?;
    let hint = |v: &str| format!("{v} is not set (run inside `nix develop .#ref`)");
    let dir = |v: &str| {
        std::env::var_os(v)
            .map(PathBuf::from)
            .with_context(|| hint(v))
    };
    let libs = dir(&f.liberty_env)?;
    if let Some(name) = &f.library {
        let cfg: Config = toml::from_str(&text).with_context(|| format!("bad {CONFIG}"))?;
        let lib = cfg
            .library
            .get(name)
            .with_context(|| format!("{CONFIG}: no library `{name}`"))?;
        return Ok(KitFiles {
            pin_layers,
            libertys: vec![libs.join(&lib.liberty)],
            site,
        });
    }
    let e = crate::pulp::kit::entry(&text, kit.entry_name())?;
    Ok(KitFiles {
        pin_layers,
        libertys: crate::pulp::kit::reference_libertys(&libs, &e),
        site,
    })
}

/// `CORE_UTILIZATION` is a percentage; `0.5` becomes `50`, trimmed of trailing zeros.
fn pct(utilisation: f64) -> String {
    let s = format!("{:.6}", utilisation * 100.0);
    let s = s.trim_end_matches('0');
    s.trim_end_matches('.').to_owned()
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

/// The files of our flow a run from `cts` or `routing` starts from: the placed design as a DEF
/// (before the clock tree for `cts`, with it for `routing`) and the constraint file.
#[derive(Debug, Clone)]
pub(crate) struct Plant {
    pub def: PathBuf,
    pub sdc: PathBuf,
    /// Our design right after `cts_refine` (`post-cts.def`): the clock tree the row judges beside
    /// the tree of the stage `4_1_cts`.
    pub ours_tree: PathBuf,
}

/// The supply nets of a run from our DEF, as the words of `PWR_NETS_VOLTAGES` and
/// `GND_NETS_VOLTAGES` (`<net> <volt> ...`).
#[derive(Debug, Clone, PartialEq)]
struct Supplies {
    power: String,
    ground: String,
}

/// The names of the nets of the section `SPECIALNETS` of a DEF with `+ USE POWER` and with
/// `+ USE GROUND`, in file order. A net statement ends with `;` and may span lines.
fn def_supply_nets(def: impl std::io::BufRead) -> Result<(Vec<String>, Vec<String>)> {
    let (mut power, mut ground) = (Vec::new(), Vec::new());
    let (mut inside, mut stmt) = (false, String::new());
    for line in def.lines() {
        let line = line?;
        let t = line.trim();
        if !inside {
            inside = t.starts_with("SPECIALNETS ");
            continue;
        }
        if t.starts_with("END SPECIALNETS") {
            break;
        }
        stmt.push(' ');
        stmt.push_str(t);
        if !t.ends_with(';') {
            continue;
        }
        let w: Vec<&str> = stmt.split_whitespace().collect();
        let name = w.get(1).copied().filter(|_| w.first() == Some(&"-"));
        let usage = w
            .iter()
            .position(|x| *x == "USE")
            .and_then(|k| w.get(k + 1));
        match (name, usage) {
            (Some(n), Some(&"POWER")) => power.push(n.to_owned()),
            (Some(n), Some(&"GROUND")) => ground.push(n.to_owned()),
            _ => {}
        }
        stmt.clear();
    }
    Ok((power, ground))
}

/// The voltages of the value of `var` in the platform file `config_mk` (`export VAR ?= VDD 1.8`):
/// the second word of each pair, as written.
fn platform_voltages(config_mk: &str, var: &str, platform: &str) -> Result<Vec<String>> {
    let line = config_mk
        .lines()
        .filter_map(|l| l.trim().strip_prefix("export "))
        .find_map(|l| {
            let (name, value) = l.split_once('=')?;
            let name = name.trim_end_matches(['?', ':', '+']).trim();
            (name == var).then(|| value.trim().to_owned())
        })
        .with_context(|| format!("the platform {platform} does not set {var}"))?;
    let w: Vec<&str> = line.trim_matches('"').split_whitespace().collect();
    if w.is_empty() || !w.len().is_multiple_of(2) {
        bail!("{var} of the platform {platform} is `{line}`: not pairs of a net and a voltage");
    }
    Ok(w.iter()
        .skip(1)
        .step_by(2)
        .map(|v| (*v).to_owned())
        .collect())
}

/// The words of `<var>` for the nets `nets` of our DEF with the voltages of the platform, one
/// voltage per net.
///
/// # Errors
/// The DEF and the platform have a different number of nets.
fn supply_words(nets: &[String], volts: &[String], var: &str, def: &Path) -> Result<String> {
    if nets.len() != volts.len() {
        bail!(
            "{} has {} nets for {var} ({}), the platform sets {} voltages",
            def.display(),
            nets.len(),
            nets.join(" "),
            volts.len()
        );
    }
    Ok(nets
        .iter()
        .zip(volts)
        .map(|(n, v)| format!("{n} {v}"))
        .collect::<Vec<_>>()
        .join(" "))
}

/// The supply nets of the DEF of a run from our flow with the voltages of the platform
/// `platform` (its `config.mk` in `orfs`).
fn supplies_of(orfs: &Path, platform: &str, def: &Path) -> Result<Supplies> {
    let file =
        std::fs::File::open(def).with_context(|| format!("cannot read {}", def.display()))?;
    let (power, ground) = def_supply_nets(std::io::BufReader::new(file))?;
    let cfg = orfs.join("flow/platforms").join(platform).join("config.mk");
    let text =
        std::fs::read_to_string(&cfg).with_context(|| format!("cannot read {}", cfg.display()))?;
    Ok(Supplies {
        power: supply_words(
            &power,
            &platform_voltages(&text, "PWR_NETS_VOLTAGES", platform)?,
            "PWR_NETS_VOLTAGES",
            def,
        )?,
        ground: supply_words(
            &ground,
            &platform_voltages(&text, "GND_NETS_VOLTAGES", platform)?,
            "GND_NETS_VOLTAGES",
            def,
        )?,
    })
}

/// Whether a run leaves out the repair of the stage `4_1_cts`: it starts from our placement
/// (`plant`) at the stage `cts`, so that its tree compares with ours before any repair.
fn skips_cts_repair(plant: bool, from: &str) -> bool {
    plant && from == "cts"
}

/// The names of the database and the constraint file the stage `stage` loads.
fn planted_names(stage: &str) -> Result<(&'static str, &'static str)> {
    match stage {
        CTS_STAGE => Ok(("3_place.odb", "3_place.sdc")),
        "5_1_grt" => Ok(("4_cts.odb", "4_cts.sdc")),
        other => {
            bail!("a run from the files of our flow starts at 4_1_cts or 5_1_grt, not {other}")
        }
    }
}

/// The LEF files the platform and the design read, in the order the ORFS scripts read them:
/// technology, cells, the additional ones.
fn lef_files(vars: &BTreeMap<String, String>) -> Result<Vec<PathBuf>> {
    let one = |name: &str| {
        vars.get(name)
            .map(PathBuf::from)
            .with_context(|| format!("`make vars` has no {name}"))
    };
    let mut v = vec![one("TECH_LEF")?, one("SC_LEF")?];
    if let Some(more) = vars.get("ADDITIONAL_LEFS") {
        v.extend(more.split_whitespace().map(PathBuf::from));
    }
    Ok(v)
}

/// The Tcl that reads the LEF files and the DEF `def` and writes the database `odb`.
fn plant_script(lefs: &[PathBuf], def: &Path, odb: &Path) -> String {
    let mut t = String::new();
    for l in lefs {
        let _ = writeln!(t, "read_lef {}", l.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    let _ = writeln!(t, "write_db {}", odb.display());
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
    /// The headers the sources reach: not in `config.mk`, but what the key of the run hashes.
    pub headers: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    /// The defines of the file list: `NAME` or `NAME=VALUE`.
    pub defines: Vec<String>,
    /// The further options of `read_slang`.
    pub slang_args: Vec<String>,
}

/// The memory macros of a run: the generated views of the variant (`ADDITIONAL_LEFS` and
/// `ADDITIONAL_LIBS`, which ORFS reads as black boxes) and the source files that bind the memory
/// modules of the RTL to them. The files are in a folder whose name holds their content, so the
/// key of a stage that reads them changes with them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MacroInputs {
    pub lefs: Vec<PathBuf>,
    pub libs: Vec<PathBuf>,
    /// The source files that the job reads in place of the files of the RTL: the file that has a
    /// memory module, as a copy whose module instances the view of its parameter set
    /// (`from`, `to`).
    pub sources: Vec<(PathBuf, PathBuf)>,
}

/// The hand floorplan of a variant: the die and core in place of the utilisation, the macros at
/// the positions of its DEF and the pin exclusions of its pin rules (`DIE_AREA`, `CORE_AREA`,
/// `MACRO_PLACEMENT_TCL`, `PLACE_PINS_ARGS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandInputs {
    pub die_area: String,
    pub core_area: String,
    /// The Tcl of `MACRO_PLACEMENT_TCL`.
    pub placement: PathBuf,
    /// `PLACE_PINS_ARGS`; empty: none.
    pub pin_args: String,
}

/// What the ORFS flow starts from.
#[derive(Clone)]
pub(crate) enum Start {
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
    /// `GPL_KEEP_OVERFLOW = 0`, the placement without repair (`--no-repair`). A run of the
    /// whole flow leaves the variable to ORFS.
    no_gpl_repair: bool,
    /// `SKIP_CTS_REPAIR_TIMING = 1`: the stage `4_1_cts` builds the clock tree and legalises, and
    /// leaves out `repair_timing_helper` (the setup and hold repair after the tree): a run that
    /// starts from our placement compares our tree at `cts_refine` with the tree of the stage
    /// `4_1_cts` before any repair.
    skip_cts_repair: bool,
    /// `PWR_NETS_VOLTAGES` and `GND_NETS_VOLTAGES` of a run from the files of our flow: the supply
    /// nets of our DEF with the voltages of the platform, so that the final report finds them.
    supplies: Option<Supplies>,
    sdc: PathBuf,
    utilisation: f64,
    /// The memory macros of the variant.
    macros: Option<MacroInputs>,
    /// The hand floorplan of the variant: its die replaces the utilisation.
    hand: Option<HandInputs>,
    /// The ORFS settings of the kit table (`orfs` of `bench/reference/synth.toml`).
    kit_settings: Vec<OrfsSetting>,
    floorplan: Floorplan,
    pin_layers: (Vec<String>, Vec<String>),
    corner: Option<&'static str>,
    threads: u32,
    work_home: PathBuf,
    tools: Tools,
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
        if let Some(m) = &self.macros {
            e.extend([
                (
                    "ADDITIONAL_LEFS",
                    words(&m.lefs),
                    "the generated LEF views of the memory macros",
                ),
                (
                    "ADDITIONAL_LIBS",
                    words(&m.libs),
                    "the generated Liberty views of the memory macros",
                ),
            ]);
        }
        e.push(("SDC_FILE", p(&self.sdc), "the SDC of the design"));
        match &self.hand {
            Some(h) => {
                e.extend([
                    (
                        "DIE_AREA",
                        h.die_area.clone(),
                        "the die of the hand floorplan, in um",
                    ),
                    (
                        "CORE_AREA",
                        h.core_area.clone(),
                        "the core of the hand floorplan, in um",
                    ),
                    (
                        "MACRO_PLACEMENT_TCL",
                        p(&h.placement),
                        "the macros at the positions of the hand floorplan (place_macro for each)",
                    ),
                ]);
                if !h.pin_args.is_empty() {
                    e.push((
                        "PLACE_PINS_ARGS",
                        h.pin_args.clone(),
                        "the pin exclusions of the hand floorplan",
                    ));
                }
            }
            None => e.extend([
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
            ]),
        }
        e.extend([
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
        if self.skip_cts_repair {
            e.push((
                "SKIP_CTS_REPAIR_TIMING",
                "1".to_owned(),
                "4_1_cts builds the clock tree and leaves out repair_timing_helper (setup and hold repair), so its tree compares with ours at cts_refine",
            ));
        }
        if let Some(s) = &self.supplies {
            e.extend([
                (
                    "PWR_NETS_VOLTAGES",
                    s.power.clone(),
                    "the power nets of our DEF with the voltages of the platform (its PWR_NETS_VOLTAGES), so the final report finds them",
                ),
                (
                    "GND_NETS_VOLTAGES",
                    s.ground.clone(),
                    "the ground nets of our DEF with the voltages of the platform (its GND_NETS_VOLTAGES), so the final report finds them",
                ),
            ]);
        }
        e.extend(
            self.kit_settings
                .iter()
                .map(|k| (k.name, k.value.clone(), k.source)),
        );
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
            "# The design configuration of `bench corpus pnr --flow orfs`: our inputs only. Every\n\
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
#[derive(Debug)]
pub(crate) struct Stage {
    pub(crate) name: &'static str,
    targets: &'static [&'static str],
    variant: &'static str,
}

impl Stage {
    /// Whether the cache holds the files of the stage. The stage `1_synth` writes the constraint
    /// file of the run in canonical form, so what it leaves is that of the run that made it.
    pub(crate) fn cacheable(&self) -> bool {
        self.name != SYNTH_STAGE
    }
}

/// The stage of the Yosys half of the synthesis (canonicalize and synthesize); the only stage of
/// the synthesis that the cache holds.
const YOSYS_STAGE: &str = "1_yosys";

/// The stage that loads the Yosys netlist with the constraint file of the run into the database
/// (`synth_odb`). It writes `1_synth.sdc` in canonical form, so its files carry the period of the
/// run that made them: it always runs, and the cache does not hold it.
const SYNTH_STAGE: &str = "1_synth";

/// The stages of the ORFS flow up to detailed placement, in order.
const STAGES: [Stage; 11] = [
    Stage {
        name: YOSYS_STAGE,
        targets: &["do-yosys-canonicalize", "do-yosys"],
        variant: BASE,
    },
    Stage {
        name: SYNTH_STAGE,
        targets: &["do-1_synth"],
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
    /// The `orfs` table of the kit (`bench/reference/synth.toml`), with its stated source.
    Kit(&'static str),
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
            Source::Kit(s) => format!("our input from the kit table: {s}"),
            Source::Platform => format!("platform (flow/platforms/{platform}/config.mk)"),
            Source::OrfsDefault => "ORFS default (flow/scripts/variables.yaml)".to_owned(),
            Source::OrfsMakefile => "ORFS Makefile".to_owned(),
        }
    }
}

/// Gives each setting of the kit table the source that table states.
fn with_kit_sources(shown: &mut [(String, String, Source)], kit: &[OrfsSetting]) {
    for (name, _, source) in shown {
        if let Some(k) = kit.iter().find(|k| k.name == name) {
            *source = Source::Kit(k.source);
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
/// of the kit plus `extra` (the generated views of the memory macros, which `ADDITIONAL_LIBS`
/// adds to `LIB_FILES`), or whose row site
/// (`PLACE_SITE`) is not the kit's: both flows time and place with the same library.
fn check_library(
    vars: &BTreeMap<String, String>,
    files: &KitFiles,
    extra: &[PathBuf],
) -> Result<()> {
    let views = liberty_names(extra.iter().filter_map(|p| p.to_str()));
    let mut orfs = liberty_names(
        vars.get("LIB_FILES")
            .map(String::as_str)
            .unwrap_or_default()
            .split_whitespace(),
    );
    for v in &views {
        if !orfs.remove(v) {
            bail!("the ORFS platform does not read the view Liberty file {v}");
        }
    }
    let ours = liberty_names(files.libertys.iter().filter_map(|p| p.to_str()));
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

/// The commit of `nix/orfs.nix`, as the sweep records the version of the ORFS pin.
pub(crate) fn orfs_rev(root: &Path) -> String {
    std::fs::read_to_string(root.join("nix/orfs.nix"))
        .ok()
        .and_then(|s| crate::sc_tools::nix_rev(&s).map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The first `program` on `PATH`.
fn on_path(program: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").context("PATH is not set")?;
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
        .with_context(|| format!("`{program}` is not on PATH (run inside `nix develop .#ref`)"))
}

/// Removes what an earlier run left in the output folder `out`.
fn clean_outputs(out: &Path) -> Result<()> {
    for d in ["results", "logs", "objects", "reports", "stages", "route"] {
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
    /// Every variable `make vars` resolved.
    vars: BTreeMap<String, String>,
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
        check_library(
            &vars,
            files,
            cfg.macros.as_ref().map_or(&[][..], |m| &m.libs),
        )?;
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
        with_kit_sources(&mut shown, &cfg.kit_settings);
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
            vars,
        })
    }

    /// Makes the input database of the first stage of the run from the files of our flow, under
    /// the names the stage loads (`3_place.odb` and `3_place.sdc` for the clock tree,
    /// `4_cts.odb` and `4_cts.sdc` for the routing).
    fn plant(
        &self,
        openroad: &Path,
        results: &Path,
        first: Option<&&Stage>,
        files: &Plant,
    ) -> Result<()> {
        let stage = first.map_or("", |s| s.name);
        let (odb, sdc) = planted_names(stage)?;
        std::fs::create_dir_all(results)?;
        // `make vars` prints the platform paths with `${FLOW_HOME}` unexpanded.
        let lefs: Vec<PathBuf> = lef_files(&self.vars)?
            .into_iter()
            .map(|l| {
                PathBuf::from(
                    l.to_string_lossy()
                        .replace("${FLOW_HOME}", &self.flow.to_string_lossy()),
                )
            })
            .collect();
        let script = plant_script(&lefs, &files.def, &results.join(odb));
        let (m, log) = self.openroad(openroad, "plant", &script)?;
        if m.exit_code != Some(0) || !results.join(odb).is_file() {
            bail!(
                "the import of {} failed ({m:?}):\n{}",
                files.def.display(),
                tail(&log, 40)
            );
        }
        std::fs::copy(&files.sdc, results.join(sdc))
            .with_context(|| format!("cannot copy {}", files.sdc.display()))?;
        Ok(())
    }

    /// The file with the load average before a stage.
    fn load_file(&self, s: &Stage) -> PathBuf {
        self.logs
            .join(format!("{}.load", s.name.replace([' ', '(', ')'], "_")))
    }

    /// The measurement of a stage whose files were restored from the cache.
    fn restored(&self, s: &Stage) -> Option<StageRun> {
        let file = s.name.replace([' ', '(', ')'], "_");
        let text = std::fs::read_to_string(self.logs.join(format!("{file}.measure.json"))).ok()?;
        let measured: crate::pulp::proctree::Measured = serde_json::from_str(&text).ok()?;
        (measured.exit_code == Some(0)).then(|| StageRun {
            name: s.name,
            cached: true,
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

    /// Runs the Tcl `script` in an `OpenROAD` process under `measure`, as the step `name`.
    fn openroad(
        &self,
        openroad: &Path,
        name: &str,
        script: &str,
    ) -> Result<(crate::pulp::proctree::Measured, PathBuf)> {
        let tcl = self.logs.join(format!("{name}.tcl"));
        std::fs::write(&tcl, script)?;
        let argv = [
            openroad.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            tcl.display().to_string(),
        ];
        measure(
            &self.exe,
            &self.out,
            &self.logs,
            name,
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
        let (m, log) = self.openroad(
            openroad,
            &format!("export_{tag}"),
            &export_script(odb, def, tag),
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

/// One stage of a run of the ORFS flow.
#[derive(Debug, Clone)]
pub(crate) struct StageRun {
    pub name: &'static str,
    pub measured: crate::pulp::proctree::Measured,
    /// The load average before the stage.
    pub load: String,
    /// Restored from the stage cache: the measurement is that of the run that made it.
    pub cached: bool,
}

/// Our stage names, in flow order: the names of `--from` and `--to`.
pub(crate) const OURS: [&str; 4] = ["synth", "placement", "cts", "routing"];

/// The place of `name` in [`OURS`]; a stage ORFS has no counterpart for (`elaborate`) is refused.
fn rank(name: &str) -> Result<usize> {
    OURS.iter().position(|o| *o == name).with_context(|| {
        format!(
            "the stage `{name}` has no counterpart in ORFS; ORFS runs {}",
            OURS.join(", ")
        )
    })
}

/// The name in [`OURS`] of `name`, or the refusal of [`rank`].
pub(crate) fn our_stage(name: &str) -> Result<&'static str> {
    Ok(OURS[rank(name)?])
}

/// The ORFS stages that run from our stage `from` through our stage `to`: `synth` is `1_synth`,
/// `placement` the floorplan and placement stages (`2_*`, `3_*`), `cts` `4_1_cts`, `routing`
/// global and detailed routing, the filler cells and the final report (`5_*`, `6_*`). A run from
/// `placement` starts with our netlist, which `1_synth` imports, so it runs that stage too; a run
/// from `cts` or `routing` starts from the databases of the folder.
///
/// # Errors
/// A stage that ORFS has no counterpart for, or `from` after `to`.
pub(crate) fn select(from: &str, to: &str) -> Result<Vec<&'static Stage>> {
    let (f, t) = (rank(from)?, rank(to)?);
    if f > t {
        bail!("--from {from} is after --to {to}");
    }
    let first = if f == 1 { 0 } else { f };
    Ok(STAGES
        .iter()
        .chain(&LATE_STAGES)
        .filter(|s| {
            let r = crate::pulp::pnr::stage_of(s.name).and_then(|n| rank(n).ok());
            r.is_some_and(|r| (first..=t).contains(&r))
        })
        .collect())
}

/// The part of the flow that reads a setting: the key of a stage holds the settings of its own
/// part and the key of the stage before it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    /// Read by every stage: the tools, the platform and the threads. Every stage's own key holds
    /// them, so a run that starts past synthesis (`--from cts`) still names the tools it ran.
    Run,
    Synth,
    Floorplan,
    Place,
    Later,
}

fn phase_of(stage: &str) -> Phase {
    match stage.as_bytes().first() {
        Some(b'1') => Phase::Synth,
        Some(b'2') => Phase::Floorplan,
        Some(b'3') => Phase::Place,
        _ => Phase::Later,
    }
}

/// The part that reads the `config.mk` variable `name`; none for the folders and the constraint
/// file of the run, which the key leaves out (the constraint text is added by the stages that read it).
fn read_by(name: &str) -> Option<Phase> {
    match name {
        "WORK_HOME" | "SDC_FILE" => None,
        // The floorplan stage already reads the density with its lower bound and the repair
        // variables (`variables.yaml`, `stages`).
        "CORE_UTILIZATION"
        | "CORE_ASPECT_RATIO"
        | "CORE_MARGIN"
        | "IO_PLACER_H"
        | "IO_PLACER_V"
        | "ADDITIONAL_LEFS"
        | "DIE_AREA"
        | "CORE_AREA"
        | "MACRO_PLACEMENT_TCL"
        | "PDN_TCL"
        | "PLACE_DENSITY"
        | "PLACE_DENSITY_LB_ADDON"
        | "TNS_END_PERCENT"
        | "SETUP_SLACK_MARGIN"
        | "HOLD_SLACK_MARGIN"
        | "SKIP_LAST_GASP" => Some(Phase::Floorplan),
        "GPL_KEEP_OVERFLOW"
        | "GPL_TIMING_DRIVEN"
        | "GPL_ROUTABILITY_DRIVEN"
        | "PLACE_PINS_ARGS" => Some(Phase::Place),
        "CTS_BUF_DISTANCE"
        | "SKIP_CTS_REPAIR_TIMING"
        | "PWR_NETS_VOLTAGES"
        | "GND_NETS_VOLTAGES" => Some(Phase::Later),
        "OPENROAD_EXE" | "YOSYS_EXE" | "PYTHON_EXE" | "NUM_CORES" | "PLATFORM" | "CORNER" => {
            Some(Phase::Run)
        }
        _ => Some(Phase::Synth),
    }
}

/// The logs of the Yosys steps of ORFS synthesis, in `logs/`.
const SYNTH_LOGS: [&str; 2] = ["1_1_yosys_canonicalize.log", "1_2_yosys.log"];

/// The warning of Yosys when it connects a port to a signal of another width and cuts or pads
/// the signal: a memory module that a black box of another parameter set stands for, a port
/// that a module and its use disagree on. The result is a design that is not the RTL.
const RESIZED_PORT: &str = "Resizing cell port";

/// The lines with [`RESIZED_PORT`] in the logs of the Yosys stage `stage` in the log folder
/// `logs`, as a message; none for another stage or without a line. It runs before the stage is
/// cached, so no cut netlist is stored.
///
/// # Errors
/// A log of the stage is missing or does not read.
fn resized_ports(logs: &Path, stage: &str) -> Result<Option<String>> {
    if stage != YOSYS_STAGE {
        return Ok(None);
    }
    let mut hits = Vec::new();
    let mut n = 0;
    for name in SYNTH_LOGS {
        let path = logs.join(name);
        if !path.is_file() {
            bail!("{YOSYS_STAGE} wrote no {}", path.display());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        for l in text.lines().filter(|l| l.contains(RESIZED_PORT)) {
            n += 1;
            if hits.len() < 3 {
                hits.push(format!("{name}: {}", l.trim()));
            }
        }
    }
    Ok((n > 0).then(|| {
        format!(
            "{n} `{RESIZED_PORT}` warnings in the Yosys logs (a port connected to a signal of another width); first: {}",
            hits.join(" | ")
        )
    }))
}

/// The key of each stage of `stages`: [`orfs_key`] of the stage name, the settings its part reads
/// and the key of the stage before it (`base` for the first one: what the run starts from).
/// ORFS synthesis does not read the constraint file, so the key of `1_synth` leaves the text
/// out and a search over the period runs it once.
pub(crate) fn stage_keys(
    orfs: &Path,
    entries: &[(&'static str, String, &'static str)],
    sdc_text: &str,
    base: &str,
    stages: &[&Stage],
) -> Vec<String> {
    let mut prev = base.to_owned();
    stages
        .iter()
        .map(|s| {
            let p = phase_of(s.name);
            let mut own = format!("{prev}\n{}\n", s.name);
            for (name, value, _) in entries {
                if read_by(name).is_some_and(|r| r == p || r == Phase::Run) {
                    let _ = writeln!(own, "export {name} = {value}");
                }
            }
            prev = orfs_key(orfs, &own, if p == Phase::Synth { "" } else { sdc_text });
            prev.clone()
        })
        .collect()
}

/// The inputs of a run of the ORFS flow.
pub(crate) struct FullJob {
    pub kit: Kit,
    pub top: String,
    /// The RTL, or a netlist of ours.
    pub source: Start,
    pub sdc: PathBuf,
    pub utilisation: f64,
    /// The memory macros of the variant; none: it has none.
    pub macros: Option<MacroInputs>,
    /// The hand floorplan of the variant; none: the utilisation gives the die.
    pub hand: Option<HandInputs>,
    pub aspect_ratio: f64,
    pub core_margin_um: f64,
    pub threads: u32,
    /// The output folder (`WORK_HOME`).
    pub out: PathBuf,
    pub timeout_s: u64,
    pub mem_cap_gib: u64,
    /// Our first and last stage of the run ([`OURS`]). From `cts` or `routing` the folder `out`
    /// holds the databases of an earlier run to continue from; nothing is removed.
    pub from: &'static str,
    pub to: &'static str,
    /// Also leave the detailed placement without repair ([`DEF_NO_REPAIR`]).
    pub no_repair: bool,
    /// The files of our flow the first stage of a run from `cts` or `routing` starts from; none:
    /// the folder `out` holds the databases of an earlier run of ORFS.
    pub plant: Option<Plant>,
    /// The folder of the stage cache; none: every stage runs.
    pub cache: Option<PathBuf>,
}

/// Writes the constraint file that `synth_odb` loads (`1_2_yosys.sdc`): a copy of the text of
/// the run, as the Makefile of ORFS makes it from `SDC_FILE`.
fn write_yosys_sdc(results: &Path, sdc_text: &str) -> Result<()> {
    std::fs::create_dir_all(results)?;
    let file = results.join("1_2_yosys.sdc");
    std::fs::write(&file, sdc_text).with_context(|| format!("cannot write {}", file.display()))
}

/// The stage of ORFS that carries its clock tree and its setup repair.
pub(crate) const CTS_STAGE: &str = "4_1_cts";

/// The database the stage `4_1_cts` writes, in the results folder.
pub(crate) const CTS_ODB: &str = "4_1_cts.odb";

/// The stage that writes the files of the routed export.
const ROUTE_EXPORT: &str = "6_2_route_export";

/// A run of the ORFS flow, up to the stage that failed.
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
    /// The stages of the run in order.
    pub(crate) fn stages(&self) -> Result<Vec<&'static Stage>> {
        select(self.from, self.to)
    }

    /// The folder of the databases of the stages of the run (`results/<platform>/<top>/base`).
    pub(crate) fn results_dir(&self) -> Result<PathBuf> {
        Ok(results_dir(
            &self.out,
            self.kit.platform()?,
            &self.top,
            BASE,
        ))
    }

    fn config(&self, root: &Path) -> Result<(DesignConfig, KitFiles)> {
        let files = kit_files(root, self.kit)?;
        let cfg = DesignConfig {
            platform: self.kit.platform()?,
            top: self.top.clone(),
            source: self.source.clone(),
            no_gpl_repair: self.no_repair,
            skip_cts_repair: skips_cts_repair(self.plant.is_some(), self.from),
            supplies: self
                .plant
                .as_ref()
                .map(|p| {
                    let orfs = std::env::var_os("SC_ORFS")
                        .map(PathBuf::from)
                        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
                    supplies_of(&orfs, self.kit.platform()?, &p.def)
                })
                .transpose()?,
            sdc: self.sdc.clone(),
            utilisation: self.utilisation,
            macros: self.macros.clone(),
            hand: self.hand.clone(),
            kit_settings: orfs_settings(root, self.kit)?,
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
        };
        Ok((cfg, files))
    }

    /// What the first stage of the run starts from: the sources or our netlist, or the
    /// database of the folder.
    pub(super) fn base_key(&self, stages: &[&Stage]) -> Result<String> {
        let files = match (&self.source, stages.first()) {
            (_, Some(s)) if s.name != YOSYS_STAGE && self.plant.is_some() => self
                .plant
                .iter()
                .flat_map(|p| [p.def.clone(), p.sdc.clone()])
                .collect(),
            (_, Some(s)) if s.name != YOSYS_STAGE => {
                vec![self.results_dir()?.join(if s.name == CTS_STAGE {
                    "3_place.odb"
                } else {
                    "4_cts.odb"
                })]
            }
            (Start::Rtl(r), _) => r.files.iter().chain(&r.headers).cloned().collect(),
            (Start::Netlist(n), _) => vec![n.clone()],
        };
        cache::files_hash(&files)
    }

    /// Runs every stage of the run, each under `measure`, up to the first that fails. A stage
    /// whose key has an entry in the cache is restored, not run.
    ///
    /// # Errors
    /// A missing tool or input, or settings that are not ours. A stage that fails is not an
    /// error: it is in [`FullRun::failed`].
    pub(crate) fn run(&self, root: &Path) -> Result<FullRun> {
        let orfs = std::env::var_os("SC_ORFS")
            .map(PathBuf::from)
            .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
        let stages = self.stages()?;
        let continued = self.from == "cts" || self.from == "routing";
        if !continued {
            clean_outputs(&self.out)?;
        }
        std::fs::create_dir_all(&self.out)?;
        let (cfg, files) = self.config(root)?;
        let entries = cfg.entries();
        let sdc_text = std::fs::read_to_string(&self.sdc)
            .with_context(|| format!("cannot read {}", self.sdc.display()))?;
        let keys = stage_keys(
            &orfs,
            &entries,
            &sdc_text,
            &self.base_key(&stages)?,
            &stages,
        );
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
        if let Some(p) = &self.plant {
            run.plant(&openroad, &self.results_dir()?, stages.first(), p)?;
        }
        let sub = |d: &str| self.out.join(d).join(platform).join(&self.top).join(BASE);
        let mut out = FullRun {
            openroad,
            results: self.results_dir()?,
            orfs_logs: sub("logs"),
            run,
            stages: Vec::new(),
            failed: None,
        };
        println!("{}", stage_header());
        for (s, key) in stages.iter().zip(&keys) {
            if s.name == SYNTH_STAGE {
                write_yosys_sdc(&out.results, &sdc_text)?;
            }
            let entry = self
                .cache
                .as_deref()
                .filter(|_| s.cacheable())
                .map(|c| cache::entry(c, s.name, key));
            if let Some(dir) = &entry
                && cache::restore(dir, &self.out)?
                && let Some(done) = out.run.restored(s)
            {
                println!("{} [cached]", stage_row(s.name, &done.measured));
                out.stages.push(done);
                continue;
            }
            let before = cache::snapshot(&self.out)?;
            let load = crate::pulp::host::load_average();
            std::fs::write(out.run.load_file(s), &load)?;
            let (m, log) = out.run.stage(s)?;
            println!("{} [load {load}]", stage_row(s.name, &m));
            let warned = if m.exit_code == Some(0) {
                resized_ports(&out.orfs_logs, s.name)?
            } else {
                None
            };
            let ok = m.exit_code == Some(0) && warned.is_none();
            if ok && let Some(dir) = &entry {
                // A cache that cannot be written never fails the run.
                if let Err(e) = cache::store(dir, &self.out, &before) {
                    println!("note: stage cache not written: {e:#}");
                }
            }
            out.stages.push(StageRun {
                name: s.name,
                measured: m,
                load,
                cached: false,
            });
            if !ok {
                out.failed = Some((s.name, warned.unwrap_or_else(|| tail(&log, 5))));
                return Ok(out);
            }
        }
        if self.no_repair {
            self.leave_no_repair(&mut out)?;
        }
        if stages.iter().any(|s| s.name == "6_finish") {
            self.export_routed(&mut out, &cfg)?;
        }
        Ok(out)
    }

    /// Runs the detailed placement on the global placement without repair, and writes the DEFs
    /// of both placements ([`DEF_REPAIR`] and [`DEF_NO_REPAIR`]).
    fn leave_no_repair(&self, out: &mut FullRun) -> Result<()> {
        let platform = self.kit.platform()?;
        let base = results_dir(&self.out, platform, &self.top, BASE);
        let no_repair = results_dir(&self.out, platform, &self.top, NO_REPAIR);
        std::fs::create_dir_all(&no_repair)?;
        for (from, to) in no_repair_inputs(&base, &no_repair) {
            std::fs::copy(&from, &to)
                .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))?;
        }
        let (m, log) = out.run.stage(&NO_REPAIR_STAGE)?;
        println!("{}", stage_row(NO_REPAIR_STAGE.name, &m));
        if m.exit_code != Some(0) {
            bail!(
                "stage {} did not finish ({m:?}); log {}:\n{}",
                NO_REPAIR_STAGE.name,
                log.display(),
                tail(&log, 40)
            );
        }
        for (tag, odb, def) in [
            (
                "no_repair",
                no_repair.join("3_5_place_dp.odb"),
                DEF_NO_REPAIR,
            ),
            ("repair", base.join("3_5_place_dp.odb"), DEF_REPAIR),
        ] {
            let (cells, hpwl) = out
                .run
                .export(&out.openroad, &odb, &self.out.join(def), tag)?;
            println!("{tag}: cells {cells}, HPWL {hpwl:.0} dbu, DEF {def}");
        }
        Ok(())
    }

    /// The routed export: the DEF, netlist, SDC and `OpenRCX` SPEF of the routed database, in
    /// `route/` of the output folder, as they are and compressed (`.zst`).
    fn export_routed(&self, out: &mut FullRun, cfg: &DesignConfig) -> Result<()> {
        let dir = self.out.join("route");
        std::fs::create_dir_all(&dir)?;
        let rules = out
            .run
            .flow
            .join("platforms")
            .join(cfg.platform)
            .join("rcx_patterns.rules");
        if !rules.is_file() {
            bail!("the platform has no {}", rules.display());
        }
        let odb = out.results.join("5_route.odb");
        let load = crate::pulp::host::load_average();
        let (m, log) = out.run.openroad(
            &out.openroad,
            ROUTE_EXPORT,
            &route_script(&odb, &rules, &dir),
        )?;
        println!("{} [load {load}]", stage_row(ROUTE_EXPORT, &m));
        let ok = m.exit_code == Some(0);
        out.stages.push(StageRun {
            name: ROUTE_EXPORT,
            measured: m,
            load,
            cached: false,
        });
        if !ok {
            out.failed = Some((ROUTE_EXPORT, tail(&log, 5)));
            return Ok(());
        }
        let sdc = out.results.join("5_route.sdc");
        std::fs::copy(&sdc, dir.join(ROUTED_SDC))
            .with_context(|| format!("cannot copy {}", sdc.display()))?;
        for f in [ROUTED_DEF, ROUTED_NETLIST, ROUTED_SPEF] {
            compress(&dir.join(f))?;
        }
        Ok(())
    }
}

/// The number of hold buffers that the timing repair of the CTS stage inserted: the metric
/// `cts__design__instance__count__hold_buffer` of the stage's `4_1_cts.json`. `None` when the
/// file is no JSON object or has no such number; it never reads as zero. The pinned ORFS has no
/// metric of the clock buffers that CTS creates, so there is none to read.
pub(crate) fn cts_hold_buffers(metrics_json: &str) -> Option<f64> {
    serde_json::from_str::<serde_json::Value>(metrics_json)
        .ok()?
        .get("cts__design__instance__count__hold_buffer")?
        .as_f64()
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
    crate::pulp::results::sha256_hex(t.as_bytes())[..16].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulp::kit::ORFS_KEYS;

    #[test]
    fn the_hold_buffers_come_from_the_metrics_of_the_stage() {
        let json = r#"{"cts__design__instance__count__setup_buffer": 32,
            "cts__design__instance__count__hold_buffer": 140, "cts__design__instance__area": 163587}"#;
        assert_eq!(cts_hold_buffers(json), Some(140.0));
        // A missing key, a text that is no JSON and a number of another kind are no zero.
        assert_eq!(
            cts_hold_buffers(r#"{"cts__design__instance__count": 5}"#),
            None
        );
        assert_eq!(cts_hold_buffers("Inserted 5 hold buffers"), None);
        assert_eq!(
            cts_hold_buffers(r#"{"cts__design__instance__count__hold_buffer": "x"}"#),
            None
        );
    }

    fn files() -> KitFiles {
        KitFiles {
            libertys: vec![PathBuf::from("/k/hd.lib")],
            site: "unithd".to_owned(),
            pin_layers: (vec!["met3".to_owned()], vec!["met2".to_owned()]),
        }
    }

    fn config(kit: Kit) -> DesignConfig {
        DesignConfig {
            platform: kit.platform().unwrap(),
            top: "ibex_top".to_owned(),
            source: Start::Netlist(PathBuf::from("/r/netlist.v")),
            no_gpl_repair: true,
            skip_cts_repair: false,
            supplies: None,
            sdc: PathBuf::from("/r/flow.sdc"),
            utilisation: 0.3,
            macros: None,
            hand: None,
            kit_settings: Vec::new(),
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
        }
    }

    /// A run from RTL names the sources, the frontend and the options, keeps the repair of
    /// global placement of ORFS and has no netlist.
    #[test]
    fn a_run_from_rtl_reads_the_sources_and_leaves_the_repair_to_orfs() {
        let mut c = config(Kit::SKY130);
        c.no_gpl_repair = false;
        c.source = Start::Rtl(RtlSources {
            files: vec![PathBuf::from("/p/a.sv"), PathBuf::from("/p/b.sv")],
            headers: Vec::new(),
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

    /// The stages of the whole flow go on from detailed placement to the final report.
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

    #[test]
    fn config_mk_has_our_inputs_and_nothing_else() {
        let t = config(Kit::ASAP7).text();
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

    /// The import of our DEF reads the LEF files before the DEF and writes the database the stage
    /// loads; the stage names its input, and no other stage can be planted.
    #[test]
    fn the_planting_script_reads_the_lefs_then_the_def_and_writes_the_database() {
        let lefs = [PathBuf::from("/p/tech.lef"), PathBuf::from("/p/cells.lef")];
        let t = plant_script(
            &lefs,
            Path::new("/i/pre-cts.def"),
            Path::new("/o/3_place.odb"),
        );
        assert_eq!(
            t,
            "read_lef /p/tech.lef\nread_lef /p/cells.lef\nread_def /i/pre-cts.def\nwrite_db /o/3_place.odb\n"
        );
        assert_eq!(
            planted_names(CTS_STAGE).unwrap(),
            ("3_place.odb", "3_place.sdc")
        );
        assert_eq!(
            planted_names("5_1_grt").unwrap(),
            ("4_cts.odb", "4_cts.sdc")
        );
        let e = planted_names("5_2_route").unwrap_err().to_string();
        assert!(e.contains("4_1_cts or 5_1_grt, not 5_2_route"), "{e}");
    }

    /// The technology and cell LEF files come first, the additional ones follow in order; a
    /// missing technology file is named.
    #[test]
    fn the_lef_files_come_from_the_resolved_variables() {
        let vars = parse_vars(
            "export TECH_LEF=\"/p/t.lef\"\nexport SC_LEF=\"/p/c.lef\"\nexport ADDITIONAL_LEFS=\"/m/a.lef /m/b.lef\"\n",
        );
        let l = lef_files(&vars).unwrap();
        let l: Vec<_> = l.iter().map(|p| p.display().to_string()).collect();
        assert_eq!(l, ["/p/t.lef", "/p/c.lef", "/m/a.lef", "/m/b.lef"]);
        let e = lef_files(&parse_vars("export SC_LEF=\"/p/c.lef\"\n"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("no TECH_LEF"), "{e}");
    }

    /// A run that starts from our placement leaves the setup repair of `4_1_cts` out; the setting
    /// is in the key of the clock tree stage and not in those before it.
    #[test]
    fn a_run_from_our_placement_skips_the_cts_repair_and_keys_it() {
        let mut c = config(Kit::SKY130);
        assert!(!c.text().contains("SKIP_CTS_REPAIR_TIMING"));
        let before = c.entries();
        c.skip_cts_repair = true;
        let t = c.text();
        assert!(t.contains("export SKIP_CTS_REPAIR_TIMING = 1\n"), "{t}");
        let stages: Vec<&Stage> = STAGES.iter().chain(&LATE_STAGES).collect();
        let orfs = Path::new("/orfs");
        let a = stage_keys(orfs, &before, "sdc", "b", &stages);
        let b = stage_keys(orfs, &c.entries(), "sdc", "b", &stages);
        for (i, s) in stages.iter().enumerate() {
            assert_eq!(a[i] != b[i], i >= 11, "{}", s.name);
        }
    }

    fn kit_setting(name: &'static str, value: &str, source: &'static str) -> OrfsSetting {
        OrfsSetting {
            name,
            value: value.to_owned(),
            source,
        }
    }

    /// An empty `orfs` table of the kit leaves `config.mk` as it was: the file is exactly our
    /// inputs, in order, with a reason above each line.
    #[test]
    fn an_empty_kit_table_leaves_config_mk_as_it_was() {
        let c = config(Kit::ASAP7);
        assert_eq!(c.kit_settings, Vec::new());
        let expected = "# The design configuration of `bench corpus pnr --flow orfs`: our inputs only. Every\n\
            # other setting comes from the platform config.mk or the ORFS defaults.\n\
            # the platform of the kit\nexport PLATFORM = asap7\n\
            # the top module\nexport DESIGN_NAME = ibex_top\n\
            # our netlist; ORFS skips synthesis\nexport SYNTH_NETLIST_FILES = /r/netlist.v\n\
            # the SDC of the design\nexport SDC_FILE = /r/flow.sdc\n\
            # the utilisation of our floorplan, in percent\nexport CORE_UTILIZATION = 30\n\
            # the aspect ratio of our floorplan\nexport CORE_ASPECT_RATIO = 1\n\
            # the core margin of our floorplan, in um\nexport CORE_MARGIN = 5\n\
            # the horizontal pin layers of our floorplan\nexport IO_PLACER_H = M4\n\
            # the vertical pin layers of our floorplan\nexport IO_PLACER_V = M5 M7\n\
            # the corner of the kit's Liberty files (TT)\nexport CORNER = TC\n\
            # global placement keeps no repair_design change, so 3_3_place_gp is a placement without repair\nexport GPL_KEEP_OVERFLOW = 0\n\
            # the threads of every OpenROAD process (--threads)\nexport NUM_CORES = 7\n\
            # the folder of the results, logs and reports\nexport WORK_HOME = /o\n\
            # the OpenROAD of nix develop .#ref\nexport OPENROAD_EXE = /t/openroad\n\
            # the Yosys of nix develop .#ref\nexport YOSYS_EXE = /t/yosys\n\
            # the Python of nix develop .#ref\nexport PYTHON_EXE = /t/python3\n";
        assert_eq!(c.text(), expected);
    }

    /// A setting of the kit table is a line of `config.mk` with its source above it, and is
    /// printed with that source.
    #[test]
    fn a_kit_setting_is_in_config_mk_and_printed_with_its_source() {
        let mut c = config(Kit::ASAP7);
        c.kit_settings = vec![kit_setting(
            "PLACE_DENSITY",
            "0.55",
            "sweep 2026-12-30, design page",
        )];
        let t = c.text();
        assert!(
            t.contains("# sweep 2026-12-30, design page\nexport PLACE_DENSITY = 0.55\n"),
            "{t}"
        );
        let mut shown = vec![
            ("PLACE_DENSITY".to_owned(), "0.55".to_owned(), Source::Ours),
            ("CORE_UTILIZATION".to_owned(), "30".to_owned(), Source::Ours),
        ];
        with_kit_sources(&mut shown, &c.kit_settings);
        assert_eq!(
            shown[0].2.label("asap7"),
            "our input from the kit table: sweep 2026-12-30, design page"
        );
        assert_eq!(shown[1].2.label("asap7"), "our input (config.mk)");
    }

    /// A setting of the kit table changes the keys of the stages from the part that reads it on,
    /// and not before: a mutation of `read_by` for any of the variables fails.
    #[test]
    fn a_kit_setting_changes_the_stage_keys_from_its_phase_on() {
        let stages: Vec<&Stage> = STAGES.iter().chain(&LATE_STAGES).collect();
        let orfs = Path::new("/orfs");
        let base = config(Kit::SKY130);
        let a = stage_keys(orfs, &base.entries(), "sdc", "b", &stages);
        for (name, phase) in [
            ("ABC_AREA", Phase::Synth),
            ("PLACE_DENSITY", Phase::Floorplan),
            ("PLACE_DENSITY_LB_ADDON", Phase::Floorplan),
            ("TNS_END_PERCENT", Phase::Floorplan),
            ("SETUP_SLACK_MARGIN", Phase::Floorplan),
            ("HOLD_SLACK_MARGIN", Phase::Floorplan),
            ("SKIP_LAST_GASP", Phase::Floorplan),
            ("GPL_TIMING_DRIVEN", Phase::Place),
            ("GPL_ROUTABILITY_DRIVEN", Phase::Place),
            ("CTS_BUF_DISTANCE", Phase::Later),
        ] {
            let known = ORFS_KEYS.iter().find(|k| **k == name).unwrap();
            let mut c = config(Kit::SKY130);
            c.kit_settings = vec![kit_setting(known, "1", "test")];
            let b = stage_keys(orfs, &c.entries(), "sdc", "b", &stages);
            let first = stages
                .iter()
                .position(|s| phase_of(s.name) == phase)
                .unwrap();
            for (i, s) in stages.iter().enumerate() {
                assert_eq!(a[i] != b[i], i >= first, "{name} at {}", s.name);
            }
        }
    }

    /// Only a run that starts at the clock tree from our placement leaves the repair out: a
    /// mutation of the rule to `false` fails.
    #[test]
    fn the_cts_repair_is_left_out_for_a_run_from_our_files_at_cts_only() {
        assert!(skips_cts_repair(true, "cts"));
        assert!(!skips_cts_repair(true, "routing"));
        assert!(!skips_cts_repair(false, "cts"));
        assert!(!skips_cts_repair(false, "synth"));
        let mut c = config(Kit::SKY130);
        c.skip_cts_repair = skips_cts_repair(true, "cts");
        let t = c.text();
        assert!(t.contains("export SKIP_CTS_REPAIR_TIMING = 1\n"), "{t}");
        assert!(t.contains("repair_timing_helper"), "{t}");
    }

    /// The supply nets of our DEF take the voltages of the platform, so that the final report
    /// finds them: our DEF has `VPWR` and `VGND`, the platform sets `VDD 1.8` and `VSS 0.0`.
    #[test]
    fn the_supply_nets_of_our_def_take_the_voltages_of_the_platform() {
        let def = "VERSION 5.8 ;\nNETS 1 ;\n- n ( a b ) + USE SIGNAL ;\nEND NETS\n\
            SPECIALNETS 2 ;\n - VPWR ( * VPB ) ( * VPWR )\n  + ROUTED met1 0 ( 1 2 ) ( 3 2 )\n  + USE POWER ;\n \
            - VGND ( * VGND ) ( * VNB ) + USE GROUND ;\nEND SPECIALNETS\n";
        let nets = def_supply_nets(std::io::Cursor::new(def)).unwrap();
        assert_eq!(nets, (vec!["VPWR".to_owned()], vec!["VGND".to_owned()]));
        let none = def_supply_nets(std::io::Cursor::new("NETS 0 ;\n")).unwrap();
        assert!(none.0.is_empty() && none.1.is_empty());
        let mk =
            "# x\nexport PWR_NETS_VOLTAGES  ?= VDD 1.8\nexport GND_NETS_VOLTAGES  ?= VSS 0.0\n";
        let pv = platform_voltages(mk, "PWR_NETS_VOLTAGES", "sky130hd").unwrap();
        assert_eq!(pv, ["1.8"]);
        let words = supply_words(
            &["VPWR".to_owned()],
            &pv,
            "PWR_NETS_VOLTAGES",
            Path::new("/d"),
        )
        .unwrap();
        assert_eq!(words, "VPWR 1.8");
        let e = platform_voltages(mk, "OTHER", "sky130hd")
            .unwrap_err()
            .to_string();
        assert!(e.contains("does not set OTHER"), "{e}");
        let e = supply_words(&[], &pv, "PWR_NETS_VOLTAGES", Path::new("/d"))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("PWR_NETS_VOLTAGES") && e.contains("0 nets"),
            "{e}"
        );
        // The settings reach the config text, printed with their reason, and the key of the
        // stages from the clock tree on.
        let mut c = config(Kit::SKY130);
        c.supplies = Some(Supplies {
            power: words,
            ground: "VGND 0.0".to_owned(),
        });
        let t = c.text();
        assert!(t.contains("export PWR_NETS_VOLTAGES = VPWR 1.8\n"), "{t}");
        assert!(t.contains("export GND_NETS_VOLTAGES = VGND 0.0\n"), "{t}");
        assert!(!config(Kit::SKY130).text().contains("NETS_VOLTAGES"));
        assert_eq!(
            read_by("PWR_NETS_VOLTAGES").map(|p| p == Phase::Later),
            Some(true)
        );
    }

    /// sky130hd has one Liberty file and no corner; a mutation that always writes `CORNER`
    /// fails.
    #[test]
    fn sky130_sets_no_corner() {
        let t = config(Kit::SKY130).text();
        assert!(t.contains("export PLATFORM = sky130hd\n"), "{t}");
        assert!(!t.contains("CORNER"), "{t}");
    }

    #[test]
    fn the_stages_run_in_orfs_order_through_detailed_placement() {
        let names: Vec<&str> = STAGES.iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "1_yosys",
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
            STAGES[5].targets,
            [
                "do-2_4_floorplan_pdn",
                "do-2_floorplan",
                "do-2_floorplan.sdc"
            ]
        );
        assert_eq!(STAGES[10].targets, ["do-3_5_place_dp", "do-3_place"]);
        assert_eq!(NO_REPAIR_STAGE.targets, ["do-3_5_place_dp"]);
        assert_eq!(NO_REPAIR_STAGE.variant, NO_REPAIR);
    }

    /// The Yosys half of the synthesis is the only synthesis stage the cache holds: `1_synth`
    /// writes `1_synth.sdc` from the constraint file of its run, so a restored copy of it would
    /// carry the period of the run that stored it.
    #[test]
    fn only_the_yosys_half_of_the_synthesis_is_cached_and_the_synth_step_gets_the_period_of_the_run()
     {
        let cached: Vec<&str> = STAGES
            .iter()
            .chain(&LATE_STAGES)
            .filter(|s| s.cacheable())
            .map(|s| s.name)
            .collect();
        assert_eq!(cached[0], "1_yosys");
        assert!(!cached.contains(&"1_synth"), "{cached:?}");
        assert_eq!(cached.len(), STAGES.len() + LATE_STAGES.len() - 1);
        assert_eq!(STAGES[1].targets, ["do-1_synth"]);
        // A run stores the Yosys stage, then `1_synth` leaves its canonical constraint file.
        let (home, cache, other) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let results = |h: &Path| h.join("results/p/t/base");
        std::fs::create_dir_all(results(home.path())).unwrap();
        let before = cache::snapshot(home.path()).unwrap();
        std::fs::write(results(home.path()).join("1_2_yosys.v"), "netlist").unwrap();
        let dir = cache::entry(cache.path(), YOSYS_STAGE, "k");
        cache::store(&dir, home.path(), &before).unwrap();
        write_yosys_sdc(&results(home.path()), "period 10").unwrap();
        std::fs::write(results(home.path()).join("1_synth.sdc"), "period 10").unwrap();
        // A later run with another period restores the netlist, and the step gets its own text.
        assert!(cache::restore(&dir, other.path()).unwrap());
        write_yosys_sdc(&results(other.path()), "period 20").unwrap();
        let read = |f: &str| std::fs::read_to_string(results(other.path()).join(f)).unwrap();
        assert_eq!(read("1_2_yosys.v"), "netlist");
        assert_eq!(read("1_2_yosys.sdc"), "period 20");
        assert!(!results(other.path()).join("1_synth.sdc").exists());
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

    /// A synthesis that resized a port is a failed stage, with the count and the first lines;
    /// logs without the warning and the other stages pass.
    #[test]
    fn a_resized_port_in_the_yosys_logs_fails_the_yosys_stage() {
        let dir = tempfile::tempdir().unwrap();
        let w = |a: &str, b: &str| {
            std::fs::write(dir.path().join("1_1_yosys_canonicalize.log"), a).unwrap();
            std::fs::write(dir.path().join("1_2_yosys.log"), b).unwrap();
        };
        w("Warning: fine\n", "done\n");
        assert_eq!(resized_ports(dir.path(), YOSYS_STAGE).unwrap(), None);
        w(
            "Warning: Resizing cell port top.u1.rdata_o from 128 bits to 45 bits.\nx\n",
            "Warning: Resizing cell port top.u2.wdata_i from 128 bits to 45 bits.\n",
        );
        let m = resized_ports(dir.path(), YOSYS_STAGE).unwrap().unwrap();
        assert!(
            m.starts_with("2 `Resizing cell port` warnings")
                && m.contains(
                    "1_1_yosys_canonicalize.log: Warning: Resizing cell port top.u1.rdata_o"
                )
                && m.contains("1_2_yosys.log: Warning: Resizing cell port top.u2.wdata_i"),
            "{m}"
        );
        assert_eq!(resized_ports(dir.path(), SYNTH_STAGE).unwrap(), None);
        std::fs::remove_file(dir.path().join("1_2_yosys.log")).unwrap();
        let e = resized_ports(dir.path(), YOSYS_STAGE)
            .unwrap_err()
            .to_string();
        assert!(
            e.starts_with("1_yosys wrote no ") && e.ends_with("1_2_yosys.log"),
            "{e}"
        );
    }

    fn rtl_source() -> Start {
        Start::Rtl(RtlSources {
            files: vec![PathBuf::from("/s/a.sv")],
            headers: vec![],
            include_dirs: vec![],
            defines: vec![],
            slang_args: vec![],
        })
    }

    fn macro_inputs() -> MacroInputs {
        MacroInputs {
            lefs: vec![PathBuf::from("/v/m.lef"), PathBuf::from("/v/n.lef")],
            libs: vec![PathBuf::from("/v/m.lib"), PathBuf::from("/v/n.lib")],
            sources: vec![(PathBuf::from("/s/a.sv"), PathBuf::from("/v/a.sv"))],
        }
    }

    /// A run with macros has the two entries of the views (the binding is in the sources), and a
    /// run without macros none, and no run has a black-box or canonicalize entry; the floorplan of
    /// a macro variant is the one of the others (the hand floorplan comes with its own entries).
    #[test]
    fn macro_views_are_entries_of_config_mk() {
        let rtl = rtl_source;
        let mut c = config(Kit::SKY130);
        c.source = rtl();
        c.macros = Some(macro_inputs());
        let t = c.text();
        for line in [
            "export ADDITIONAL_LEFS = /v/m.lef /v/n.lef\n",
            "export ADDITIONAL_LIBS = /v/m.lib /v/n.lib\n",
        ] {
            assert!(t.contains(line), "{line}: {t}");
        }
        let mut plain = config(Kit::SKY130);
        plain.source = rtl();
        assert_eq!(
            t.lines().filter(|l| l.starts_with("export ")).count(),
            plain
                .text()
                .lines()
                .filter(|l| l.starts_with("export "))
                .count()
                + 2
        );
        assert!(!t.contains("SYNTH_BLACKBOXES") && !t.contains("SYNTH_CANONICALIZE_TCL"));
        assert!(!plain.text().contains("ADDITIONAL_"));
        // From our netlist: the views for the later stages.
        let mut n = config(Kit::SKY130);
        n.macros = Some(macro_inputs());
        assert!(n.text().contains("ADDITIONAL_LIBS"));
    }

    /// The views are read by synthesis: a change of a view file name (the folder
    /// holds the hash of the content) changes every stage key, a change of the later settings
    /// leaves the key of the Yosys stage alone.
    #[test]
    fn new_views_change_the_key_of_synthesis() {
        let stages: Vec<&Stage> = STAGES.iter().chain(&LATE_STAGES).collect();
        let orfs = Path::new("/orfs");
        let mut a = config(Kit::SKY130);
        a.source = rtl_source();
        a.macros = Some(macro_inputs());
        let ka = stage_keys(orfs, &a.entries(), "sdc", "b", &stages);
        let mut b = config(Kit::SKY130);
        b.source = rtl_source();
        let mut m = macro_inputs();
        m.libs = vec![PathBuf::from("/w/m.lib"), PathBuf::from("/w/n.lib")];
        b.macros = Some(m);
        let kb = stage_keys(orfs, &b.entries(), "sdc", "b", &stages);
        assert!(ka.iter().zip(&kb).all(|(x, y)| x != y));
    }

    /// The generated Liberty files are read through `ADDITIONAL_LIBS`: they are dropped from
    /// `LIB_FILES` before the comparison, and the platform must read them; a foreign file is
    /// still refused.
    #[test]
    fn the_views_are_allowed_in_the_platform_library_and_nothing_else() {
        let mut vars = parse_vars(VARS);
        vars.insert(
            "LIB_FILES".to_owned(),
            "/p/hd.lib /v/m.lib /v/n.lib".to_owned(),
        );
        let libs = macro_inputs().libs;
        check_library(&vars, &files(), &libs).unwrap();
        let e = check_library(&vars, &files(), &[]).unwrap_err().to_string();
        assert!(e.contains("would not time the same library"), "{e}");
        vars.insert("LIB_FILES".to_owned(), "/p/hd.lib /v/m.lib".to_owned());
        let e = check_library(&vars, &files(), &libs)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("does not read the view Liberty file n.lib"),
            "{e}"
        );
        vars.insert(
            "LIB_FILES".to_owned(),
            "/p/hd.lib /v/m.lib /v/n.lib /x/foreign.lib".to_owned(),
        );
        let e = check_library(&vars, &files(), &libs)
            .unwrap_err()
            .to_string();
        assert!(e.contains("foreign.lib"), "{e}");
    }

    fn hand_inputs() -> HandInputs {
        HandInputs {
            die_area: "0 0 400 500".to_owned(),
            core_area: "5 5 395 495".to_owned(),
            placement: PathBuf::from("/h/macro_placement.tcl"),
            pin_args: "-exclude top:0-10 -exclude left:0-500".to_owned(),
        }
    }

    /// A hand floorplan replaces the utilisation, the aspect ratio and the margin by the die and
    /// the core, and adds the macro placement and the pin exclusions; without exclusions no
    /// `PLACE_PINS_ARGS`.
    #[test]
    fn a_hand_floorplan_replaces_the_utilisation_entries() {
        let mut c = config(Kit::SKY130);
        c.hand = Some(hand_inputs());
        let t = c.text();
        for line in [
            "export DIE_AREA = 0 0 400 500\n",
            "export CORE_AREA = 5 5 395 495\n",
            "export MACRO_PLACEMENT_TCL = /h/macro_placement.tcl\n",
            "export PLACE_PINS_ARGS = -exclude top:0-10 -exclude left:0-500\n",
        ] {
            assert!(t.contains(line), "{line}: {t}");
        }
        for gone in ["CORE_UTILIZATION", "CORE_ASPECT_RATIO", "CORE_MARGIN"] {
            assert!(!t.contains(gone), "{gone}: {t}");
        }
        // Exports: the plain config has 3 utilisation entries, this one has 4 of its own.
        let n = |c: &DesignConfig| {
            c.text()
                .lines()
                .filter(|l| l.starts_with("export "))
                .count()
        };
        let plain = config(Kit::SKY130);
        assert_eq!(n(&c), n(&plain) + 1);
        let mut none = config(Kit::SKY130);
        let mut h = hand_inputs();
        h.pin_args.clear();
        none.hand = Some(h);
        assert!(!none.text().contains("PLACE_PINS_ARGS"));
    }

    /// A new placement of the macros changes the keys from the floorplan on and leaves the key of
    /// the Yosys stage alone; new pin exclusions change the placement stages only.
    #[test]
    fn a_new_macro_placement_keeps_the_key_of_synthesis() {
        let stages: Vec<&Stage> = STAGES.iter().chain(&LATE_STAGES).collect();
        let orfs = Path::new("/orfs");
        let keys = |h: HandInputs| {
            let mut c = config(Kit::SKY130);
            c.hand = Some(h);
            stage_keys(orfs, &c.entries(), "sdc", "b", &stages)
        };
        let base = keys(hand_inputs());
        let first = |phase: Phase| {
            stages
                .iter()
                .position(|s| phase_of(s.name) == phase)
                .unwrap()
        };
        let mut h = hand_inputs();
        h.placement = PathBuf::from("/h2/macro_placement.tcl");
        let moved = keys(h);
        let at = first(Phase::Floorplan);
        assert_eq!(base[..at], moved[..at]);
        assert!(base[at..].iter().zip(&moved[at..]).all(|(a, b)| a != b));
        let mut h = hand_inputs();
        h.pin_args = "-exclude top:0-20".to_owned();
        let pins = keys(h);
        let at = first(Phase::Place);
        assert_eq!(base[..at], pins[..at]);
        assert!(base[at..].iter().zip(&pins[at..]).all(|(a, b)| a != b));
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
    }
}
