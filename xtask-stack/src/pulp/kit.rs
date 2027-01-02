//! The technology kits of the corpus flows.
//!
//! A kit is an entry `[kit.<name>]` of `bench/reference/synth.toml`: its Liberty files, the
//! compiled library built from all of them with the LEF files of the kit (`siliconcraft lib
//! build`, one library in `out/designs/`), the `dont_use` list, the result targets and the
//! per-kit choices of the flows. The identity and platform facts of the entry are [`KitFacts`];
//! the units are read from the Liberty files. A new kit is a new entry, not a new `match` arm.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::timing::{LoadRule, Reference, SdcUnits};
use crate::pulp::kit_table::{CONFIG, Config};

/// The text of `bench/reference/synth.toml` of the workspace, read once: the kit table and the
/// data of the flows come from the same text. A kit that no command asks for reads no Liberty
/// file; the table text is read when the first kit is looked up.
fn table() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| {
        let path = crate::workspace_root().join(CONFIG);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    })
}

/// How the reference flow builds the clock tree on a kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CtsReference {
    /// With the buffers of our `cts_cells`.
    SameCells,
    /// With the buffers it infers after `repair_clock_inverters` and the `dont_use` list.
    Inferred,
}

/// Where the routing track rules of `floorplan.init` come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TrackSource {
    /// The LEF pitches and offsets, which `floorplan.init` takes without rules (`FLP0045`).
    Lef,
    /// The `tracks` rows of the kit entry (the platform rules differ from the LEF).
    Table,
}

/// The identity and platform facts of a kit entry (`bench/reference/synth.toml`): the keys of
/// [`FACT_KEYS`]. The numeric and list data of the flows are [`KitData`].
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitFacts {
    /// The name of the kit in the manifests, the overlay, result targets and `--kit`.
    pub id: String,
    /// The technology: the constraint folder of the package and the kit name of the macro view
    /// tables, shared by the kits of one process.
    pub technology: String,
    /// The `[library.<name>]` table that holds the data of this kit when it is not in the entry.
    #[serde(default)]
    pub library: Option<String>,
    /// The environment variable of the folder of the (plain, NLDM) Liberty files.
    pub liberty_env: String,
    /// The environment variable of the folder of the CCS Liberty files, when it is another one.
    #[serde(default)]
    pub ccs_liberty_env: Option<String>,
    /// The environment variable of the folder of the LEF files named by the entry and the macro
    /// view tables.
    pub lef_env: String,
    /// The environment variable of the I/O cell package; none: the kit has no I/O cells.
    #[serde(default)]
    pub io_package_env: Option<String>,
    /// The platform folder of the reference flow scripts (`flow/platforms/<name>`); none: the
    /// reference flow has no platform for this kit (`no_orfs_flow` says why).
    #[serde(default)]
    pub platform: Option<String>,
    /// `TECH_LEF` and `SC_LEF` of the platform, relative to its folder; both or none, as the
    /// platform.
    #[serde(default)]
    pub platform_tech_lef: Option<String>,
    #[serde(default)]
    pub platform_cell_lef: Option<String>,
    /// `CORNER` of the platform, for the platforms that select one.
    #[serde(default)]
    pub platform_corner: Option<String>,
    /// The name of the compiled library of an entry kit (`out/designs/<name>.sclib`).
    #[serde(default)]
    pub sclib: Option<String>,
    /// Why the reference flow does not run this kit; none: it runs it.
    #[serde(default)]
    pub no_orfs_flow: Option<String>,
    /// Why our corpus flow (`bench corpus pnr`) runs this kit to the stage `synth` only; none:
    /// it runs the whole flow. Any other `--to` and every front mode is refused with the reason.
    #[serde(default)]
    pub synth_only: Option<String>,
    /// How the reference flow builds the clock tree; none: the kit has no reference flow
    /// (`no_orfs_flow`).
    #[serde(default)]
    pub cts_reference: Option<CtsReference>,
    pub track_source: TrackSource,
    /// The extraction rules file of the kit, relative to the workspace root (a file of the
    /// repository); none: see `platform_rcx_rules`.
    #[serde(default)]
    pub rcx_rules: Option<String>,
    /// The extraction rules file of the kit as the reference flow scripts have it, relative to
    /// `flow/platforms` of `SC_ORFS` (read from there, never copied); none, and no `rcx_rules`:
    /// the kit has no extraction tables.
    #[serde(default)]
    pub platform_rcx_rules: Option<String>,
    /// The model of the wires and vias of the kit for a run with `corpus.rc=model`
    /// ([`Kit::with_model`]): it is then the one source of wire data of the library. The rows
    /// `layer_rc`, `via_rc` and the extraction rules are not read, and our flows set no wire
    /// knob; the rows `wire_signal` and `wire_clock` stay for the reference tools.
    #[serde(default)]
    pub rc_model: Option<KitRcModel>,
}

/// The model of a kit: the parameter `rc_model` of `lib.build`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitRcModel {
    /// The environment variable of the folder that `file` is in; none: the workspace root.
    #[serde(default, skip_serializing)]
    pub file_env: Option<String>,
    /// The interconnect model file, relative to that folder or absolute.
    pub file: String,
    /// The corner of the file.
    pub corner: String,
    /// The temperature in degrees Celsius.
    pub temp_c: f64,
    /// The share of occupied tracks of the estimate before placement.
    pub track_fill: f64,
    /// `LEF=name` for the layers with another name in the file, `LEF=` to leave one out.
    #[serde(default)]
    pub layer_map: Vec<String>,
    /// The layers and vias of the file that are taken at their nominal resistance.
    #[serde(default)]
    pub nominal_resistance: Vec<String>,
}

impl KitRcModel {
    /// The model file; `root` is the workspace root.
    ///
    /// # Errors
    /// The variable of its folder is not set, or the file is not there.
    pub(crate) fn path(&self, root: &Path) -> Result<PathBuf> {
        let file = match &self.file_env {
            Some(v) => env_dir(v)?.join(&self.file),
            None => root.join(&self.file),
        };
        if !file.is_file() {
            bail!("the wire model {} is not a file", file.display());
        }
        Ok(file)
    }

    /// The arguments of `lib build`, with the path of the file.
    ///
    /// # Errors
    /// As [`KitRcModel::path`].
    fn args(&self, root: &Path) -> Result<Vec<String>> {
        let file = self.path(root)?;
        let with_path = KitRcModel {
            file: file.display().to_string(),
            ..self.clone()
        };
        Ok(vec![
            "--rc-model".into(),
            serde_json::to_string(&with_path)?,
        ])
    }
}

/// The keys of an entry that are [`KitFacts`] and not [`KitEntry`].
const FACT_KEYS: [&str; 19] = [
    "id",
    "technology",
    "library",
    "liberty_env",
    "ccs_liberty_env",
    "lef_env",
    "io_package_env",
    "platform",
    "platform_tech_lef",
    "platform_cell_lef",
    "platform_corner",
    "sclib",
    "no_orfs_flow",
    "synth_only",
    "cts_reference",
    "track_source",
    "rcx_rules",
    "platform_rcx_rules",
    "rc_model",
];

/// A kit of the table: its entry name and facts.
#[derive(Debug)]
pub(crate) struct Loaded {
    pub entry: String,
    pub facts: KitFacts,
}

/// The kits of a table, by id.
#[derive(Debug)]
pub(crate) struct Registry {
    pub kits: BTreeMap<String, Loaded>,
}

impl Registry {
    /// Reads the kit entries of the text of `bench/reference/synth.toml`.
    ///
    /// # Errors
    /// An entry misses a fact or has an unknown one, or two entries have one id.
    pub(crate) fn parse(text: &str) -> Result<Registry> {
        let t: KitTable = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
        let libs: LibraryOrfs = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
        for (name, l) in &libs.library {
            orfs_settings_of(&format!("library `{name}`"), &l.orfs)?;
        }
        let mut kits = BTreeMap::new();
        let mut sclibs: BTreeMap<String, String> = BTreeMap::new();
        for name in t.kit.keys() {
            let (facts, rest) = split_entry(&t, name)?;
            let facts: KitFacts = facts
                .try_into()
                .with_context(|| format!("{CONFIG}: kit `{name}`"))?;
            if facts.library.is_some() {
                // The data of this kit is its library table: nothing else may be in the entry.
                let left: Vec<&str> = rest
                    .as_table()
                    .map(|r| r.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                if !left.is_empty() {
                    bail!(
                        "{CONFIG}: kit `{name}` takes its data from library `{}`; unknown key {}",
                        facts.library.as_deref().unwrap_or_default(),
                        left.iter()
                            .map(|k| format!("`{k}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            } else {
                let e: KitEntry = rest
                    .try_into()
                    .with_context(|| format!("{CONFIG}: kit `{name}`"))?;
                orfs_settings_of(&format!("kit `{name}`"), &e.orfs)?;
            }
            let platform = [
                facts.platform.is_some(),
                facts.platform_tech_lef.is_some(),
                facts.platform_cell_lef.is_some(),
            ];
            if platform.iter().any(|p| *p) != platform.iter().all(|p| *p) {
                bail!(
                    "{CONFIG}: kit `{name}` has some of `platform`, `platform_tech_lef` and `platform_cell_lef`, not all"
                );
            }
            if facts.rcx_rules.is_some() && facts.platform_rcx_rules.is_some() {
                bail!(
                    "{CONFIG}: kit `{name}` has both `rcx_rules` and `platform_rcx_rules`; give one"
                );
            }
            if !platform[0] && facts.no_orfs_flow.is_none() {
                bail!(
                    "{CONFIG}: kit `{name}` has no `platform`, so it needs `no_orfs_flow` with the reason"
                );
            }
            if facts.cts_reference.is_none() && facts.no_orfs_flow.is_none() {
                bail!(
                    "{CONFIG}: kit `{name}` has no `cts_reference`, so it needs `no_orfs_flow` with the reason"
                );
            }
            if let Some(sclib) = &facts.sclib
                && let Some(other) = sclibs.insert(sclib.clone(), name.clone())
            {
                bail!("{CONFIG}: kits `{other}` and `{name}` build one library `{sclib}`");
            }
            if let Some(p) = kits.insert(
                facts.id.clone(),
                Loaded {
                    entry: name.clone(),
                    facts,
                },
            ) {
                bail!("{CONFIG}: kits `{}` and `{name}` have one id", p.entry);
            }
        }
        Ok(Registry { kits })
    }

    /// The ids of the kits, sorted.
    pub(crate) fn ids(&self) -> Vec<&str> {
        self.kits.keys().map(String::as_str).collect()
    }
}

fn registry() -> &'static Registry {
    static R: OnceLock<std::result::Result<Registry, String>> = OnceLock::new();
    match R.get_or_init(|| Registry::parse(table()).map_err(|e| format!("{e:#}"))) {
        Ok(r) => r,
        // The table is the checked-in file and a test parses it: a failure here is a broken checkout.
        Err(e) => panic!("{e}"),
    }
}

/// The text `s` as a string that lives for the whole run (a derived target name is made once).
fn intern(s: String) -> &'static str {
    static NAMES: Mutex<BTreeMap<String, &'static str>> = Mutex::new(BTreeMap::new());
    let mut names = NAMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(n) = names.get(&s) {
        return n;
    }
    let leaked: &'static str = Box::leak(s.clone().into_boxed_str());
    names.insert(s, leaked);
    leaked
}

/// A technology kit of the corpus: a handle on its entry in `bench/reference/synth.toml`, which
/// the facts are read from. The kits are those of the table (`--kit` names them).
///
/// A handle also says whether the libraries are built with the model of the wires of the kit. It is the
/// same kit either way: two handles are equal when their ids are.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kit {
    id: &'static str,
    model: bool,
}

impl PartialEq for Kit {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Kit {}

impl PartialOrd for Kit {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Kit {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.id.cmp(other.id)
    }
}

impl Kit {
    const fn of(id: &'static str) -> Kit {
        Kit { id, model: false }
    }

    /// The kit with its libraries built with its interconnect model file.
    ///
    /// # Errors
    /// The entry has no `rc_model`.
    pub(crate) fn with_model(self) -> Result<Kit> {
        if self.facts().rc_model.is_none() {
            bail!("{CONFIG}: kit `{}` has no `rc_model`", self.id);
        }
        Ok(Kit {
            model: true,
            ..self
        })
    }

    /// The model that the libraries are built with; `None` without [`Kit::with_model`].
    pub(crate) fn rc_model(self) -> Option<&'static KitRcModel> {
        self.facts().rc_model.as_ref().filter(|_| self.model)
    }

    /// The name of the compiled library `name` of this kit: one with the model has its own file.
    pub(crate) fn library_name(self, name: &str) -> String {
        if self.model {
            format!("{name}-model")
        } else {
            name.to_owned()
        }
    }

    /// `sky130_fd_sc_hd`, TT 025C 1v80. Named in code only where a rule is tied to this process
    /// (see the comparisons with it).
    pub(crate) const SKY130: Kit = Kit::of("sky130");
    /// asap7sc7p5t RVT TT CCS (the LEF files of `SC_ASAP7`).
    pub(crate) const ASAP7: Kit = Kit::of("asap7");
    /// asap7sc7p5t in the three Vt classes R, L and SL on one site, TT CCS.
    /// `[kit.asap7_mvt]` of `bench/reference/synth.toml` lists what differs from `[kit.asap7]`.
    #[cfg(test)]
    pub(crate) const ASAP7_MVT: Kit = Kit::of("asap7-mvt");

    /// The kit with the id `name`.
    ///
    /// # Errors
    /// No kit has the id; the error lists the known ones.
    pub(crate) fn named(name: &str) -> Result<Kit> {
        let r = registry();
        match r.kits.get_key_value(name) {
            // The registry lives for the whole run, so its keys are `'static`.
            Some((id, _)) => Ok(Kit::of(id.as_str())),
            None => bail!(
                "unknown kit `{name}`; the kits of {CONFIG} are {}",
                r.ids().join(", ")
            ),
        }
    }

    /// Every kit of the table, by id.
    pub(crate) fn all() -> Vec<Kit> {
        registry()
            .kits
            .keys()
            .map(|k| Kit::of(k.as_str()))
            .collect()
    }

    fn loaded(self) -> &'static Loaded {
        registry()
            .kits
            .get(self.id)
            .unwrap_or_else(|| panic!("{CONFIG}: no kit with the id `{}`", self.id))
    }

    /// The facts of the entry.
    pub(crate) fn facts(self) -> &'static KitFacts {
        &self.loaded().facts
    }

    /// The name of the kit in the manifests and the overlay.
    pub(crate) fn id(self) -> &'static str {
        self.id
    }

    /// The platform folder of the reference flow scripts and its `TECH_LEF` and `SC_LEF`,
    /// relative to it.
    ///
    /// # Errors
    /// The kit has no platform (`no_orfs_flow` gives the reason).
    pub(crate) fn platform_files(self) -> Result<(&'static str, [&'static str; 2])> {
        let f = self.facts();
        match (&f.platform, &f.platform_tech_lef, &f.platform_cell_lef) {
            (Some(p), Some(t), Some(c)) => Ok((p.as_str(), [t.as_str(), c.as_str()])),
            // A kit with no platform has `no_orfs_flow` (checked when the table is read).
            _ => bail!(
                "kit {} has no platform of the reference flow: {}",
                self.id,
                f.no_orfs_flow.as_deref().unwrap_or_default()
            ),
        }
    }

    /// The extraction rules file of the kit: the file of the repository (`rcx_rules`, below
    /// `root`) or the one of the reference flow scripts (`platform_rcx_rules`, below
    /// `flow/platforms` of `SC_ORFS`); `None` for a kit with no tables.
    ///
    /// # Errors
    /// `SC_ORFS` is not set, or the file is not there.
    pub(crate) fn rcx_rules_file(self, root: &Path) -> Result<Option<PathBuf>> {
        let f = self.facts();
        let path = match (&f.rcx_rules, &f.platform_rcx_rules) {
            (Some(r), _) => root.join(r),
            (None, Some(r)) => env_dir("SC_ORFS")?.join("flow/platforms").join(r),
            (None, None) => return Ok(None),
        };
        if !path.is_file() {
            bail!("the extraction rules {} are not a file", path.display());
        }
        Ok(Some(path))
    }

    /// The platform folder name of the reference flow scripts.
    ///
    /// # Errors
    /// The kit has no platform.
    pub(crate) fn platform(self) -> Result<&'static str> {
        Ok(self.platform_files()?.0)
    }

    /// Refuses a kit that the reference flow does not run (`no_orfs_flow`), with the reason.
    ///
    /// # Errors
    /// The entry of the kit gives a reason.
    pub(crate) fn require_orfs_flow(self) -> Result<()> {
        match &self.facts().no_orfs_flow {
            Some(why) => bail!("--kit {} has no flow of ORFS: {why}", self.id),
            None => Ok(()),
        }
    }

    /// Refuses a run of our corpus flow past the stage `synth` on a kit that has `synth_only`,
    /// with the reason. `to` is the stage each variant runs to (`--to`; empty: the whole flow);
    /// `front` says that the run is a front mode, which runs through the placement.
    ///
    /// # Errors
    /// The entry of the kit gives a reason and the run goes past the stage `synth`.
    pub(crate) fn require_flow_to(
        self,
        to: &std::collections::BTreeMap<String, String>,
        front: bool,
    ) -> Result<()> {
        match &self.facts().synth_only {
            Some(why) if front || to.is_empty() || to.values().any(|s| s != "synth") => {
                bail!(
                    "--kit {} runs to the stage synth only (`--to synth`): {why}",
                    self.id
                )
            }
            _ => Ok(()),
        }
    }

    /// The name of the kit table of `bench/reference/synth.toml` (`[kit.<name>]`).
    pub(crate) fn entry_name(self) -> &'static str {
        &self.loaded().entry
    }

    /// The technology: the constraint folder of the package, shared by the kits of one process.
    pub(crate) fn technology(self) -> &'static str {
        &self.facts().technology
    }

    /// `<prefix>-<id>`: the result target of a flow on this kit.
    pub(crate) fn target_of(self, prefix: &str) -> &'static str {
        intern(format!("{prefix}-{}", self.id))
    }

    /// The target of a synthesis sweep.
    pub(crate) fn target(self) -> &'static str {
        self.target_of("sc-synth")
    }

    /// The target of a sweep that also checks each netlist (`--equiv`).
    pub(crate) fn equiv_target(self) -> &'static str {
        self.target_of("sc-synth-equiv")
    }

    /// The time unit of the Liberty files, in ns: the unit `OpenSTA` reports in and the unit
    /// in which the constraint file is read.
    ///
    /// # Errors
    /// The Liberty file of the kit is not there or does not state the unit.
    pub(crate) fn time_unit_ns(self) -> Result<f64> {
        Ok(self.units()?.0)
    }

    /// The capacitance unit of the Liberty files, in pF: the unit in which the constraint file
    /// is read.
    ///
    /// # Errors
    /// The Liberty file of the kit is not there or does not state the unit.
    pub(crate) fn cap_unit_pf(self) -> Result<f64> {
        Ok(self.units()?.1)
    }

    /// The time unit (ns) and the capacitance unit (pF) of the first Liberty file of the kit,
    /// read once for the run (`time_unit` and `capacitive_load_unit` of the file).
    fn units(self) -> Result<(f64, f64)> {
        static UNITS: Mutex<BTreeMap<&'static str, (f64, f64)>> = Mutex::new(BTreeMap::new());
        if let Some(u) = UNITS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(self.id)
        {
            return Ok(*u);
        }
        let file = self.unit_liberty()?;
        let bytes = std::fs::read(&file).with_context(|| file.display().to_string())?;
        let (l, _) = craft_liberty::read(&bytes, &file.display().to_string())
            .map_err(|d| anyhow::anyhow!("{}: {d:?}", file.display()))?;
        let time = l
            .time_unit
            .as_ref()
            .with_context(|| format!("{}: no time_unit", file.display()))?;
        let u = (
            time_unit_ns(&time.value).with_context(|| file.display().to_string())?,
            cap_unit_pf(&l).with_context(|| file.display().to_string())?,
        );
        UNITS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(self.id, u);
        Ok(u)
    }

    /// The first Liberty file that the reference tools read for this kit.
    fn unit_liberty(self) -> Result<PathBuf> {
        let f = self.facts();
        let dir = env_dir(&f.liberty_env)?;
        if let Some(name) = &f.library {
            let cfg: Config = toml::from_str(table()).with_context(|| format!("bad {CONFIG}"))?;
            let lib = cfg
                .library
                .get(name)
                .with_context(|| format!("{CONFIG}: no library `{name}`"))?;
            return Ok(dir.join(&lib.liberty));
        }
        let e = entry(table(), self.entry_name())?;
        reference_libertys(&dir, &e)
            .into_iter()
            .next()
            .with_context(|| format!("{CONFIG}: kit `{}` has no Liberty file", self.id))
    }
}

/// The `time_unit` of a Liberty file (`1ns`, `1ps`) in ns.
fn time_unit_ns(unit: &str) -> Result<f64> {
    let split = unit
        .find(|c: char| c.is_ascii_alphabetic())
        .with_context(|| format!("time_unit `{unit}` has no unit name"))?;
    let n: f64 = unit[..split]
        .trim()
        .parse()
        .with_context(|| format!("time_unit `{unit}` has no number"))?;
    let per = match unit[split..].to_ascii_lowercase().as_str() {
        "s" => 1e9,
        "ms" => 1e6,
        "us" => 1e3,
        "ns" => 1.0,
        "ps" => 0.001,
        "fs" => 1e-6,
        other => bail!("time_unit {other} is not known"),
    };
    Ok(n * per)
}

/// The `capacitive_load_unit` of a Liberty library in pF.
fn cap_unit_pf(l: &craft_liberty::Library) -> Result<f64> {
    let unit = l
        .capacitive_load_unit
        .as_ref()
        .context("no capacitive_load_unit")?;
    let (n, name) = &unit.value;
    Ok(n.value
        * match name.to_ascii_lowercase().as_str() {
            "pf" => 1.0,
            "ff" => 0.001,
            other => bail!("capacitive_load_unit {other} is not known"),
        })
}

impl std::str::FromStr for Kit {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Kit, String> {
        Kit::named(s).map_err(|e| e.to_string())
    }
}

/// The command line parser of a kit name: the ids of the table are the possible values.
#[derive(Clone)]
pub(crate) struct KitParser;

impl clap::builder::TypedValueParser for KitParser {
    type Value = Kit;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> std::result::Result<Kit, clap::Error> {
        let known = clap::builder::PossibleValuesParser::new(registry().ids());
        let name = clap::builder::TypedValueParser::parse_ref(&known, cmd, arg, value)?;
        Kit::named(&name).map_err(|e| clap::Error::raw(clap::error::ErrorKind::InvalidValue, e))
    }

    fn possible_values(
        &self,
    ) -> Option<Box<dyn Iterator<Item = clap::builder::PossibleValue> + '_>> {
        Some(Box::new(
            registry()
                .ids()
                .into_iter()
                .map(clap::builder::PossibleValue::new),
        ))
    }
}

impl clap::builder::ValueParserFactory for Kit {
    type Parser = KitParser;

    fn value_parser() -> KitParser {
        KitParser
    }
}

/// The data of a kit entry of `bench/reference/synth.toml` that has no library table: the keys
/// that are not [`KitFacts`].
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitEntry {
    /// The Liberty files, relative to the kit folder, in load order.
    pub liberty: Vec<String>,
    /// The declared Vt class of each Liberty file above (`lib.build` `vt_classes`), in the same
    /// order; none: the kit has one class.
    #[serde(default)]
    pub vt_classes: Vec<String>,
    /// The Vt classes that synthesis may map to; none: all of them. The cells of every other
    /// declared class are added to `synth.dont_use` of the synthesis steps only, so the steps
    /// after them (the timing repair) still choose among all classes.
    #[serde(default)]
    pub synth_vt_classes: Vec<String>,
    /// The pattern of the cell names of a class, with `{}` for its label (`*_75t_{}`); needed
    /// when `synth_vt_classes` is set.
    #[serde(default)]
    pub vt_cell_pattern: Option<String>,
    pub tech_lef: String,
    pub cell_lefs: Vec<String>,
    pub dont_use: Vec<String>,
    /// Patterns added to `synth.dont_use` of the synthesis steps only: cells that logic
    /// synthesis may not map to but the timing repair steps may still use.
    #[serde(default)]
    pub synth_only_dont_use: Vec<String>,
    /// The buffers of the stage `buffer` (`opt.buffers`).
    #[serde(default)]
    pub buffers: Vec<String>,
    /// The row site of the trial placement of the stage `buffer` (`synth.wire.site`).
    #[serde(default)]
    pub site: Option<String>,
    /// The I/O pin layers of the left and right edges of that trial placement
    /// (`synth.wire.io_layers_horizontal`); the kit data says how they were chosen.
    #[serde(default)]
    pub io_layers_horizontal: Vec<String>,
    /// The I/O pin layers of the bottom and top edges (`synth.wire.io_layers_vertical`).
    #[serde(default)]
    pub io_layers_vertical: Vec<String>,
    /// The well tap cell of `floorplan.tapcells` in `bench corpus pnr`.
    #[serde(default)]
    pub tap_master: Option<String>,
    /// The tap distance of `floorplan.tapcells` in microns.
    #[serde(default)]
    pub tap_distance_um: Option<f64>,
    /// The end cap cell of `floorplan.tapcells`; none: no end caps.
    #[serde(default)]
    pub tap_endcap_master: Option<String>,
    /// The filler cells of `finish.fillers` in `bench corpus pnr`; none: the flow fills no row.
    #[serde(default)]
    pub fill_masters: Vec<String>,
    /// The decap cells of `finish.fillers`; none: no decap cells.
    #[serde(default)]
    pub decap_masters: Vec<String>,
    /// The layer map of `io.write_gds` in `bench corpus pnr`: a `KLayout` technology file, relative
    /// to `flow/platforms` of the reference flow scripts (`SC_ORFS`); none: no stream is written.
    #[serde(default)]
    pub gds_layer_map: Option<String>,
    /// The cell stream files of `io.write_gds`, relative to `flow/platforms` of `SC_ORFS`.
    #[serde(default)]
    pub gds_cells: Vec<String>,
    /// The power grid of `bench corpus pnr`; none: the flow builds no grid.
    #[serde(default)]
    pub pdn: Option<PdnKit>,
    /// The buffers of `cts.build` in `bench corpus pnr`; none: no clock tree data.
    #[serde(default)]
    pub cts_cells: Vec<String>,
    /// The slew limit of the clock nets in ps; none: the knob stays unset.
    #[serde(default)]
    pub cts_max_slew_ps: Option<f64>,
    /// The `GCell` side of `route.global` in `bench corpus pnr` in microns; none: the kit is
    /// not routed.
    #[serde(default)]
    pub route_tile_um: Option<f64>,
    /// The lowest routing layer of `route.global`.
    #[serde(default)]
    pub route_min_layer: Option<String>,
    /// The highest routing layer of `route.global`.
    #[serde(default)]
    pub route_max_layer: Option<String>,
    /// The capacity reserve of `route.global` (`route.estimate.reserve_*`).
    #[serde(default)]
    pub route_reserve: Option<crate::pulp::kit_wire::ReserveKit>,
    /// The target density of the global placements of `bench corpus pnr`
    /// (`place.global.target_density`).
    #[serde(default)]
    pub place_density: Option<f64>,
    /// The wire RC of the routing layers (`lib.build` `layer_rc`), for a tech LEF without it.
    #[serde(default)]
    pub layer_rc: Vec<LayerRcRow>,
    /// The via resistance of the cut layers (`lib.build` `via_rc`).
    #[serde(default)]
    pub via_rc: Vec<ViaRcRow>,
    /// The signal estimate of a timing flow on the kit (`wire.signal_*` knobs).
    #[serde(default)]
    pub wire_signal: Option<WireRcRow>,
    /// The signal estimate of the corpus flow where it differs from `wire_signal`: the
    /// resistance alone leaves the capacitance to the table of the kit by net length.
    #[serde(default)]
    pub flow_wire_signal: Option<FlowSignalRow>,
    /// The clock estimate of a timing flow on the kit (`wire.clock_*` knobs).
    #[serde(default)]
    pub wire_clock: Option<WireRcRow>,
    /// The kit has no wire rows and the timer takes the mean RC of the routing layers of the
    /// library (`wire.signal_layer_range` unset). A kit without wire rows must say so.
    #[serde(default)]
    pub wire_layers: bool,
    /// The routing track rules of `floorplan.init` (`tracks`), those of the reference platform.
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
    /// The driving cell and the load of the constraint files of the flow when the kit has not
    /// the cells of the corpus files; none: the files are read as written.
    #[serde(default)]
    pub reference: Option<FixedReference>,
    /// The tie cells by name, each with the constants it is used for (`low`, `high` or `both`):
    /// the knob `tie.cell`. A kit whose Liberty file flags its tie cells `dont_use` names them.
    #[serde(default)]
    pub tie_cells: BTreeMap<String, String>,
    /// The ORFS settings of the reference flow for this kit (`[kit.<name>.orfs.<VARIABLE>]`).
    #[serde(default)]
    pub orfs: BTreeMap<String, OrfsRow>,
}

/// The variables of the reference flow (ORFS) that a kit table may set, each in the earliest
/// stage that reads it (`flow/scripts/variables.yaml`, `stages`). `CORE_UTILIZATION` is not
/// one: the utilisation of a variant has one source, the variant table of the corpus.
pub(crate) const ORFS_KEYS: [&str; 10] = [
    "ABC_AREA",
    "CTS_BUF_DISTANCE",
    "GPL_ROUTABILITY_DRIVEN",
    "GPL_TIMING_DRIVEN",
    "HOLD_SLACK_MARGIN",
    "PLACE_DENSITY",
    "PLACE_DENSITY_LB_ADDON",
    "SETUP_SLACK_MARGIN",
    "SKIP_LAST_GASP",
    "TNS_END_PERCENT",
];

/// One entry of an `orfs` table of `bench/reference/synth.toml`: the value of the variable and
/// where it comes from (a published source or a measurement).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OrfsRow {
    /// A number or a string; written to `config.mk` as it is.
    pub value: toml::Value,
    /// Where the value comes from: the platform default, a shipped design configuration at a
    /// revision, or a measurement with its date and page.
    pub source: String,
}

/// A validated ORFS setting of a kit table: the variable, its value and its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OrfsSetting {
    pub name: &'static str,
    pub value: String,
    pub source: &'static str,
}

/// The validated settings of an `orfs` table, in the order of [`ORFS_KEYS`].
///
/// # Errors
/// A variable that is not in [`ORFS_KEYS`], a value that is not a number or a string, or an
/// empty value or source.
fn orfs_settings_of(label: &str, rows: &BTreeMap<String, OrfsRow>) -> Result<Vec<OrfsSetting>> {
    let mut out = Vec::new();
    for (name, row) in rows {
        let Some(known) = ORFS_KEYS.iter().find(|k| **k == name) else {
            bail!(
                "{CONFIG}: {label}: unknown ORFS variable `{name}` in `orfs`; the known ones are {}",
                ORFS_KEYS.join(", ")
            );
        };
        let value = match &row.value {
            toml::Value::String(v) => v.clone(),
            toml::Value::Integer(v) => v.to_string(),
            toml::Value::Float(v) if v.is_finite() => v.to_string(),
            toml::Value::Float(v) => {
                bail!("{CONFIG}: {label}: `orfs.{name}.value` is {v}, not a finite number")
            }
            other => bail!(
                "{CONFIG}: {label}: `orfs.{name}.value` is {}, not a number or a string",
                other.type_str()
            ),
        };
        if value.is_empty() || row.source.trim().is_empty() {
            bail!("{CONFIG}: {label}: `orfs.{name}` needs a non-empty `value` and `source`");
        }
        // Both texts go into `config.mk`: the source as a comment, the value after `=`.
        let source = row.source.trim();
        if source.chars().any(char::is_control) || source.ends_with('\\') {
            bail!(
                "{CONFIG}: {label}: `orfs.{name}.source` has a control character or ends in a backslash"
            );
        }
        if matches!(row.value, toml::Value::String(_))
            && value.chars().any(|c| c.is_control() || "#$\\".contains(c))
        {
            bail!(
                "{CONFIG}: {label}: `orfs.{name}.value` has a control character, `#`, `$` or `\\`"
            );
        }
        out.push(OrfsSetting {
            name: known,
            value,
            source: intern(row.source.trim().to_owned()),
        });
    }
    Ok(out)
}

/// The ORFS settings of the table of `kit` in the configuration of the workspace `root`: none
/// when it has no `orfs` table.
///
/// # Errors
/// The configuration cannot be read, or an `orfs` table has an unknown variable, a value that
/// is not a number or a string, or no source.
pub(crate) fn orfs_settings(root: &Path, kit: Kit) -> Result<Vec<OrfsSetting>> {
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    Ok(data(&text, kit)?.orfs)
}

/// A driving cell and a fixed load for the constraint files of a kit (`set_driving_cell`,
/// `set_load`), with the source of the values in the comment of the entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FixedReference {
    pub driving_cell: String,
    pub driving_pin: String,
    /// `set_load` in fF; written in the capacitance unit of the Liberty files of the kit.
    pub load_ff: f64,
}

/// A track rule of `bench/reference/synth.toml`: the `tracks` parameter of `floorplan.init`.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrackRow {
    pub layer: String,
    pub x_offset_um: f64,
    pub x_pitch_um: f64,
    pub y_offset_um: f64,
    pub y_pitch_um: f64,
}

/// The track rules of `floorplan.init` for `kit`: none for a kit whose platform rules are the
/// LEF pitches and offsets, which `floorplan.init` takes without rules (note `FLP0045`); the
/// `tracks` of the entry for a kit whose platform rules differ from the LEF.
pub(crate) fn track_rules(root: &Path, kit: Kit) -> Result<Vec<TrackRow>> {
    match kit.facts().track_source {
        TrackSource::Lef => Ok(Vec::new()),
        TrackSource::Table => {
            let text =
                std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
            let d = data(&text, kit)?;
            if d.tracks.is_empty() {
                bail!("{CONFIG}: kit `{}` has no `tracks`", d.label);
            }
            Ok(d.tracks)
        }
    }
}

/// A wire estimate of `bench/reference/synth.toml`: kOhm and fF per um.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct WireRcRow {
    pub resistance_kohm_per_um: f64,
    pub capacitance_ff_per_um: f64,
}

/// The `flow_wire_signal` row of `bench/reference/synth.toml`: the resistance, and the
/// capacitance when the flow sets one; without it the capacitance of signal wires is the table
/// of the kit.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlowSignalRow {
    pub resistance_kohm_per_um: f64,
    #[serde(default)]
    pub capacitance_ff_per_um: Option<f64>,
}

/// A `layer_rc` row of `bench/reference/synth.toml`.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayerRcRow {
    pub layer: String,
    pub resistance_kohm_per_um: f64,
    pub capacitance_ff_per_um: f64,
}

/// A `via_rc` row of `bench/reference/synth.toml`.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ViaRcRow {
    pub layer: String,
    pub resistance_kohm: f64,
}

/// The `orfs` tables of the library tables, to check them with the kits.
#[derive(Debug, Deserialize)]
struct LibraryOrfs {
    #[serde(default)]
    library: BTreeMap<String, LibraryOrfsTable>,
}

#[derive(Debug, Deserialize)]
struct LibraryOrfsTable {
    #[serde(default)]
    orfs: BTreeMap<String, OrfsRow>,
}

#[derive(Debug, Deserialize)]
struct KitTable {
    #[serde(default)]
    kit: BTreeMap<String, toml::Value>,
}

/// The data of a kit as the flows read it, from its entry or from the library table that the
/// entry names. `label` names it in messages.
#[derive(Debug, Clone)]
pub(crate) struct KitData {
    pub label: String,
    /// The library table (`library.<name>`) or kit entry that the data comes from.
    pub from_library: bool,
    pub buffers: Vec<String>,
    pub site: Option<String>,
    pub io_layers_horizontal: Vec<String>,
    pub io_layers_vertical: Vec<String>,
    pub tap_master: Option<String>,
    pub tap_distance_um: Option<f64>,
    pub tap_endcap_master: Option<String>,
    pub fill_masters: Vec<String>,
    pub decap_masters: Vec<String>,
    pub gds_layer_map: Option<String>,
    pub gds_cells: Vec<String>,
    pub pdn: Option<PdnKit>,
    pub cts_cells: Vec<String>,
    pub cts_max_slew_ps: Option<f64>,
    pub route_tile_um: Option<f64>,
    pub route_min_layer: Option<String>,
    pub route_max_layer: Option<String>,
    pub route_reserve: Option<crate::pulp::kit_wire::ReserveKit>,
    pub place_density: Option<f64>,
    pub wire_signal: Option<WireRcRow>,
    pub wire_clock: Option<WireRcRow>,
    pub flow_wire_signal: Option<FlowSignalRow>,
    pub flow_wire_clock: Option<WireRcRow>,
    pub wire_layers: bool,
    pub layer_rc: Vec<LayerRcRow>,
    pub via_rc: Vec<ViaRcRow>,
    pub tracks: Vec<TrackRow>,
    pub orfs: Vec<OrfsSetting>,
}

impl KitData {
    /// How the wire estimate names the table it reads (`library `x``, `kit `x``).
    pub(crate) fn what(&self) -> String {
        if self.from_library {
            format!("library `{}`", self.label)
        } else {
            format!("kit `{}`", self.label)
        }
    }
}

/// The data of `kit` in the text of the configuration: the entry, or the library table the
/// entry names (`library`).
pub(crate) fn data(text: &str, kit: Kit) -> Result<KitData> {
    if let Some(name) = &kit.facts().library {
        let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
        let l = cfg
            .library
            .get(name)
            .with_context(|| format!("{CONFIG}: no library `{name}`"))?;
        return Ok(KitData {
            label: name.clone(),
            from_library: true,
            buffers: l.buffers.clone(),
            site: l.site.clone(),
            io_layers_horizontal: l.io_layers_horizontal.clone(),
            io_layers_vertical: l.io_layers_vertical.clone(),
            tap_master: l.tap_master.clone(),
            tap_distance_um: l.tap_distance_um,
            tap_endcap_master: l.tap_endcap_master.clone(),
            fill_masters: l.fill_masters.clone(),
            decap_masters: l.decap_masters.clone(),
            gds_layer_map: l.gds_layer_map.clone(),
            gds_cells: l.gds_cells.clone(),
            pdn: l.pdn.clone(),
            cts_cells: l.cts_cells.clone(),
            cts_max_slew_ps: l.cts_max_slew_ps,
            route_tile_um: l.route_tile_um,
            route_min_layer: l.route_min_layer.clone(),
            route_max_layer: l.route_max_layer.clone(),
            route_reserve: l.route_reserve.clone(),
            place_density: l.place_density,
            wire_signal: l.wire_signal,
            wire_clock: l.wire_clock,
            flow_wire_signal: l.flow_wire_signal,
            flow_wire_clock: l.flow_wire_clock,
            wire_layers: false,
            layer_rc: Vec::new(),
            via_rc: l.via_rc.clone(),
            tracks: Vec::new(),
            orfs: orfs_settings_of(&format!("library `{name}`"), &l.orfs)?,
        });
    }
    let e = entry(text, kit.entry_name())?;
    Ok(KitData {
        label: kit.entry_name().to_owned(),
        from_library: false,
        buffers: e.buffers,
        site: e.site,
        io_layers_horizontal: e.io_layers_horizontal,
        io_layers_vertical: e.io_layers_vertical,
        tap_master: e.tap_master,
        tap_distance_um: e.tap_distance_um,
        tap_endcap_master: e.tap_endcap_master,
        fill_masters: e.fill_masters,
        decap_masters: e.decap_masters,
        gds_layer_map: e.gds_layer_map,
        gds_cells: e.gds_cells,
        pdn: e.pdn,
        cts_cells: e.cts_cells,
        cts_max_slew_ps: e.cts_max_slew_ps,
        route_tile_um: e.route_tile_um,
        route_min_layer: e.route_min_layer,
        route_max_layer: e.route_max_layer,
        route_reserve: e.route_reserve,
        place_density: e.place_density,
        wire_signal: e.wire_signal,
        wire_clock: e.wire_clock,
        flow_wire_signal: e.flow_wire_signal,
        flow_wire_clock: None,
        wire_layers: e.wire_layers,
        layer_rc: e.layer_rc,
        via_rc: e.via_rc,
        tracks: e.tracks,
        orfs: orfs_settings_of(&format!("kit `{}`", kit.entry_name()), &e.orfs)?,
    })
}

/// The I/O pin layers of a kit: those of the left and right edges (horizontal) and of the
/// bottom and top edges (vertical).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct IoLayers {
    pub horizontal: Vec<String>,
    pub vertical: Vec<String>,
}

impl IoLayers {
    /// The two lists of a kit entry; an empty list is an error (no silent default).
    pub(crate) fn of(kit: &str, horizontal: &[String], vertical: &[String]) -> Result<IoLayers> {
        for (name, list) in [
            ("io_layers_horizontal", horizontal),
            ("io_layers_vertical", vertical),
        ] {
            if list.is_empty() {
                bail!("{CONFIG}: kit `{kit}` has no `{name}`");
            }
        }
        Ok(IoLayers {
            horizontal: horizontal.to_vec(),
            vertical: vertical.to_vec(),
        })
    }
}

/// The parameters of `floorplan.tapcells` for a kit (`bench corpus pnr`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TapKit {
    pub master: String,
    pub distance_um: f64,
    /// None: no end caps.
    pub endcap_master: Option<String>,
    /// The filler masters of `finish.fillers`; none: the flow fills no row.
    pub fill_masters: Vec<String>,
    /// The decap masters of `finish.fillers`.
    pub decap_masters: Vec<String>,
    /// The layer map and the cell stream files of `io.write_gds`, relative to
    /// `flow/platforms` of `SC_ORFS`; none: no stream is written.
    pub gds: Option<(String, Vec<String>)>,
}

impl TapKit {
    /// The three fields of a kit entry; a missing master or distance is an error (no silent
    /// default).
    pub(crate) fn of(
        kit: &str,
        master: Option<&str>,
        distance_um: Option<f64>,
        endcap_master: Option<&str>,
    ) -> Result<TapKit> {
        let miss = |what: &str| anyhow::anyhow!("{CONFIG}: kit `{kit}` has no {what}");
        let distance_um = distance_um.ok_or_else(|| miss("`tap_distance_um`"))?;
        if !(distance_um.is_finite() && distance_um > 0.0) {
            bail!("{CONFIG}: kit `{kit}` has a `tap_distance_um` that is not above 0");
        }
        Ok(TapKit {
            master: master.ok_or_else(|| miss("`tap_master`"))?.to_owned(),
            distance_um,
            endcap_master: endcap_master.map(str::to_owned),
            fill_masters: Vec::new(),
            decap_masters: Vec::new(),
            gds: None,
        })
    }

    /// `self` with the stream data of the kit entry.
    pub(crate) fn with_gds(mut self, layer_map: Option<&str>, cells: &[String]) -> TapKit {
        self.gds = layer_map
            .filter(|_| !cells.is_empty())
            .map(|m| (m.to_owned(), cells.to_vec()));
        self
    }

    /// The `params` of the `io.write_gds` step, or the reason there are none: the kit has no
    /// stream data, `SC_ORFS` is not set or a file is not there.
    pub(crate) fn gds_params(&self) -> Result<serde_json::Value, String> {
        let (map, cells) = self.gds.as_ref().ok_or("the kit has no stream data")?;
        let root = std::env::var_os("SC_ORFS").ok_or("SC_ORFS is not set")?;
        let base = std::path::Path::new(&root).join("flow/platforms");
        let file = |rel: &String| {
            let p = base.join(rel);
            if p.is_file() {
                Ok(p.to_string_lossy().into_owned())
            } else {
                Err(format!("{} is not a file", p.display()))
            }
        };
        let cells: Result<Vec<String>, String> = cells.iter().map(file).collect();
        Ok(serde_json::json!({
            "out": format!("out/{}", super::pnr::KEPT_GDS),
            "layer_map": file(map)?,
            "cells": cells?,
        }))
    }

    /// `self` with the filler and decap masters of the kit entry.
    pub(crate) fn with_fill(mut self, fill: &[String], decap: &[String]) -> TapKit {
        self.fill_masters = fill.to_vec();
        self.decap_masters = decap.to_vec();
        self
    }

    /// The `params` of the `finish.fillers` step.
    pub(crate) fn fill_params(&self) -> serde_json::Value {
        let mut p = serde_json::json!({"filler_masters": self.fill_masters});
        if !self.decap_masters.is_empty() {
            p["decap_masters"] = serde_json::json!(self.decap_masters);
        }
        p
    }

    /// The `params` of the `floorplan.tapcells` step.
    pub(crate) fn params(&self) -> serde_json::Value {
        let mut p = serde_json::json!({
            "tap_master": self.master,
            "distance_um": self.distance_um,
        });
        if let Some(e) = &self.endcap_master {
            p["endcap_master"] = serde_json::json!(e);
        }
        p
    }
}

/// The tap kit of `kit` in the text of the configuration.
pub(crate) fn tap_kit(text: &str, kit: Kit) -> Result<TapKit> {
    let d = data(text, kit)?;
    TapKit::of(
        &d.label,
        d.tap_master.as_deref(),
        d.tap_distance_um,
        d.tap_endcap_master.as_deref(),
    )
    .map(|t| {
        t.with_fill(&d.fill_masters, &d.decap_masters)
            .with_gds(d.gds_layer_map.as_deref(), &d.gds_cells)
    })
}

/// The power grid of a kit: what `floorplan.supply_nets` and `floorplan.pdn_plan` take, user
/// data with its sources in the kit file.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PdnKit {
    /// The `nets` parameter of `floorplan.supply_nets`.
    pub supply_nets: serde_json::Value,
    /// The parameters of `floorplan.pdn_plan`; empty is the default plan of the `pdn` knobs.
    pub plan: serde_json::Value,
    /// The fields of the patterns of `plan`, by pattern name, that differ on a design with
    /// memory macros.
    #[serde(default)]
    pub macro_patterns: BTreeMap<String, serde_json::Value>,
}

impl PdnKit {
    /// The grid of a design with memory macros.
    pub(crate) fn for_macros(&self) -> PdnKit {
        let mut plan = self.plan.clone();
        if let Some(patterns) = plan.get_mut("patterns").and_then(|p| p.as_array_mut()) {
            for p in patterns {
                let over = p
                    .get("name")
                    .and_then(|n| n.as_str())
                    .and_then(|n| self.macro_patterns.get(n));
                if let (Some(fields), Some(over)) =
                    (p.as_object_mut(), over.and_then(|o| o.as_object()))
                {
                    fields.extend(over.clone());
                }
            }
        }
        PdnKit {
            supply_nets: self.supply_nets.clone(),
            plan,
            macro_patterns: BTreeMap::new(),
        }
    }
}

/// The power grid of `kit` (`bench corpus pnr`), none when the kit has no data.
pub(crate) fn pdn_kit(text: &str, kit: Kit) -> Result<Option<PdnKit>> {
    Ok(data(text, kit)?.pdn)
}

/// The clock tree data of a kit (`bench corpus pnr`): the knobs of the clock tree steps.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CtsKit {
    /// `cts.cells`.
    pub cells: Vec<String>,
    /// `cts.max_slew_ps`; none: unset (the Liberty `max_transition` limits).
    pub max_slew_ps: Option<f64>,
    /// The wire estimate of the kit: `wire.signal_*` and `wire.clock_*`. None with a model of the wires: the library has
    /// every value.
    pub wire: Option<crate::pulp::kit_wire::WireRc>,
}

impl CtsKit {
    /// The knobs of the clock tree steps.
    pub(crate) fn knobs(&self) -> serde_json::Value {
        let mut k = serde_json::Map::new();
        k.insert("cts.cells".into(), serde_json::json!(self.cells));
        if let Some(s) = self.max_slew_ps {
            k.insert("cts.max_slew_ps".into(), serde_json::json!(s));
        }
        k.insert("timing.delay_calc".into(), serde_json::json!("correlate"));
        for (name, v) in self
            .wire
            .iter()
            .flat_map(crate::pulp::kit_wire::WireRc::knobs)
        {
            k.insert(name.into(), serde_json::json!(v));
        }
        serde_json::Value::Object(k)
    }
}

/// The clock tree data of `kit` in the text of the configuration; none when the kit lists no
/// `cts_cells`. A slew limit without cells, or not above 0, is an error.
pub(crate) fn cts_kit(text: &str, kit: Kit) -> Result<Option<CtsKit>> {
    let d = data(text, kit)?;
    let (name, cells, slew) = (d.label, d.cts_cells, d.cts_max_slew_ps);
    if cells.is_empty() {
        if slew.is_some() {
            bail!("{CONFIG}: kit `{name}` has `cts_max_slew_ps` but no `cts_cells`");
        }
        return Ok(None);
    }
    if let Some(s) = slew
        && !(s.is_finite() && s > 0.0)
    {
        bail!("{CONFIG}: kit `{name}` has a `cts_max_slew_ps` that is not above 0");
    }
    Ok(Some(CtsKit {
        cells,
        max_slew_ps: slew,
        wire: match kit.rc_model() {
            Some(_) => None,
            None => Some(crate::pulp::kit_wire::kit_wire(text, kit)?),
        },
    }))
}

/// The target density of the global placements of `kit` in the text of the configuration
/// (`place_density`). A kit without it, or with a value outside (0, 1], is an error.
pub(crate) fn place_density(text: &str, kit: Kit) -> Result<f64> {
    let d = data(text, kit)?;
    let name = d.label;
    let density = d
        .place_density
        .with_context(|| format!("{CONFIG}: kit `{name}` has no `place_density`"))?;
    if !(density > 0.0 && density <= 1.0) {
        bail!("{CONFIG}: kit `{name}` has a `place_density` outside (0, 1]");
    }
    Ok(density)
}

/// The routing grid of `kit` in the text of the configuration (`route_tile_um`,
/// `route_min_layer`, `route_max_layer`); none when the kit lists no `route_tile_um`. A tile not
/// above 0, or a tile without both layers, is an error.
pub(crate) fn route_kit(text: &str, kit: Kit) -> Result<Option<crate::pulp::kit_wire::RouteGrid>> {
    let d = data(text, kit)?;
    let (name, tile, lo, hi, reserve) = (
        d.label,
        d.route_tile_um,
        d.route_min_layer,
        d.route_max_layer,
        d.route_reserve,
    );
    let Some(tile) = tile else {
        if lo.is_some() || hi.is_some() {
            bail!("{CONFIG}: kit `{name}` has routing layers but no `route_tile_um`");
        }
        return Ok(None);
    };
    if !(tile.is_finite() && tile > 0.0) {
        bail!("{CONFIG}: kit `{name}` has a `route_tile_um` that is not above 0");
    }
    let (Some(min_layer), Some(max_layer)) = (lo, hi) else {
        bail!("{CONFIG}: kit `{name}` has `route_tile_um` but not both routing layers");
    };
    Ok(Some(crate::pulp::kit_wire::RouteGrid {
        tile_um: tile,
        min_layer,
        max_layer,
        reserve,
    }))
}

/// The buffering knobs that depend on the kit: the buffers it may insert, the site and the
/// I/O pin layers of its trial placement, and the wire estimate (`wire_signal`, `wire_clock`:
/// the setRC values of the reference platform, the estimate of the sign-off timers).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BufferingKit {
    pub buffers: Vec<String>,
    pub site: String,
    pub io_layers: IoLayers,
    /// The unit RC of the signal and clock wires, the knobs `wire.*`; none: the kit has no rows
    /// and the timer takes the mean over the routing layers of the library.
    pub wire: Option<crate::pulp::kit_wire::WireRc>,
    /// The target density of the trial placement (`place.global.target_density`): that of the
    /// global placements of the corpus flow (`place_density`), so the trial models the
    /// placement it predicts.
    pub place_density: f64,
    /// The tap cells of the trial floorplan (`synth.wire.tap_*`), those of the corpus
    /// placement flow; none places no tap cells.
    pub tap: Option<TapKit>,
    /// The driving cell and the load that replace those of the corpus constraint files; none:
    /// the files are read as written (ASAP7).
    pub reference: Option<Reference>,
    /// The tie cells of the kit (`tie.cell`); empty: the stage `ties` chooses by function.
    pub tie_cells: BTreeMap<String, String>,
}

impl BufferingKit {
    /// The kit data of the configuration; a missing field is an error (no silent default).
    pub(crate) fn new(
        kit: &str,
        buffers: &[String],
        site: Option<&str>,
        io_layers: IoLayers,
        wire: Option<crate::pulp::kit_wire::WireRc>,
        place_density: Option<f64>,
    ) -> Result<BufferingKit> {
        let miss = |what: &str| {
            anyhow::anyhow!("{CONFIG}: kit `{kit}` has no {what} for the stage `buffer`")
        };
        if buffers.is_empty() {
            return Err(miss("`buffers`"));
        }
        let place_density = place_density.ok_or_else(|| miss("`place_density`"))?;
        if !(place_density > 0.0 && place_density <= 1.0) {
            bail!("{CONFIG}: kit `{kit}` has a `place_density` outside (0, 1]");
        }
        Ok(BufferingKit {
            buffers: buffers.to_vec(),
            site: site.ok_or_else(|| miss("`site`"))?.to_owned(),
            io_layers,
            wire,
            place_density,
            tap: None,
            reference: None,
            tie_cells: BTreeMap::new(),
        })
    }

    /// The units of the constraint file as the flow of `kit` reads it.
    pub(crate) fn sdc_units(&self, kit: Kit) -> Result<SdcUnits<'_>> {
        Ok(SdcUnits {
            time_ns: kit.time_unit_ns()?,
            cap_pf: kit.cap_unit_pf()?,
            reference: self.reference.as_ref(),
        })
    }

    /// The `--set` arguments of the knobs of the kit. The target density of the trial placement
    /// is not among them: a `--set` of it reaches every placement of a flow that has them, so it
    /// goes to the step `synthesize` as a step knob (`synth::synthesize_knobs`).
    pub(crate) fn sets(&self) -> Result<Vec<String>> {
        let one = |name: &str, v: String| ["--set".to_owned(), format!("{name}={v}")];
        let mut out = Vec::new();
        out.extend(one("opt.buffers", serde_json::to_string(&self.buffers)?));
        out.extend(one(
            "synth.wire.site",
            serde_json::to_string(&[&self.site])?,
        ));
        out.extend(one(
            "synth.wire.io_layers_horizontal",
            serde_json::to_string(&self.io_layers.horizontal)?,
        ));
        out.extend(one(
            "synth.wire.io_layers_vertical",
            serde_json::to_string(&self.io_layers.vertical)?,
        ));
        for (k, v) in self
            .wire
            .iter()
            .flat_map(crate::pulp::kit_wire::WireRc::knobs)
        {
            out.extend(one(k, format!("{v:?}")));
        }
        if let Some(t) = &self.tap {
            out.extend(one(
                "synth.wire.tap_master",
                serde_json::to_string(&[&t.master])?,
            ));
            out.extend(one(
                "synth.wire.tap_distance_um",
                format!("{:?}", t.distance_um),
            ));
            if let Some(e) = &t.endcap_master {
                out.extend(one(
                    "synth.wire.tap_endcap_master",
                    serde_json::to_string(&[e])?,
                ));
            }
        }
        if !self.tie_cells.is_empty() {
            // A TOML inline table, as the knob reads its value.
            let rows: Vec<String> = self
                .tie_cells
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{} = {}",
                        serde_json::to_string(k).unwrap_or_default(),
                        serde_json::to_string(v).unwrap_or_default()
                    )
                })
                .collect();
            out.extend(one("tie.cell", format!("{{ {} }}", rows.join(", "))));
        }
        Ok(out)
    }
}

/// The plain (NLDM) Liberty files of the cells of an ASAP7 entry, relative to `base`
/// (`SC_ASAP7`). The entry lists the `_ccs_` files, which carry the same delay and slew tables;
/// the reference tools (the reference judge, Yosys and ABC, `OpenROAD`) read these.
pub(crate) fn reference_libertys(base: &Path, e: &KitEntry) -> Vec<PathBuf> {
    e.liberty
        .iter()
        .map(|l| base.join(l.replace("_ccs_", "_nldm_")))
        .collect()
}

/// The files of a kit, ready for a sweep.
pub(crate) struct KitFiles {
    /// The Liberty files the reference tools read.
    pub libertys: Vec<PathBuf>,
    pub sclibs: Vec<PathBuf>,
    /// The library of the result file: the Liberty file names without extension, joined by
    /// `+`.
    pub library: String,
    pub dont_use: Vec<String>,
    /// The `dont_use` list of the synthesis steps: `dont_use` and the cells of the Vt classes
    /// synthesis may not map to ([`synth_dont_use`]).
    pub synth_dont_use: Vec<String>,
    pub buffering: BufferingKit,
}

/// The `dont_use` list of the synthesis steps of a kit: its base list, its `synth_only_dont_use`
/// patterns, then one pattern for
/// each declared Vt class that is not in `synth_vt_classes` (in order of first appearance in
/// `vt_classes`). A kit without `synth_vt_classes` has the base list.
pub(crate) fn synth_dont_use(e: &KitEntry) -> Result<Vec<String>> {
    let mut out = e.dont_use.clone();
    for p in &e.synth_only_dont_use {
        if !out.contains(p) {
            out.push(p.clone());
        }
    }
    if e.synth_vt_classes.is_empty() {
        return Ok(out);
    }
    let pattern = e
        .vt_cell_pattern
        .as_deref()
        .filter(|p| p.contains("{}"))
        .with_context(|| {
            format!("{CONFIG}: `synth_vt_classes` needs a `vt_cell_pattern` with `{{}}`")
        })?;
    for c in &e.synth_vt_classes {
        if !e.vt_classes.contains(c) {
            bail!("{CONFIG}: `synth_vt_classes` names `{c}`, which `vt_classes` does not declare");
        }
    }
    for c in &e.vt_classes {
        let p = pattern.replace("{}", c);
        if !e.synth_vt_classes.contains(c) && !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(out)
}

fn env_dir(var: &str) -> Result<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .with_context(|| format!("{var} is not set (run inside `nix develop .#synth`)"))
}

fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The table `name` of the kit tables of `t` with `extends` resolved (a kit with `extends =
/// "<kit>"` is that kit with its own keys put over it), split into the fact keys and the rest.
fn split_entry(t: &KitTable, name: &str) -> Result<(toml::Value, toml::Value)> {
    let mut value = t
        .kit
        .get(name)
        .cloned()
        .with_context(|| format!("{CONFIG}: no kit `{name}`"))?;
    let table = value
        .as_table_mut()
        .with_context(|| format!("{CONFIG}: kit `{name}` is not a table"))?;
    if let Some(base) = table.remove("extends") {
        let base = base
            .as_str()
            .with_context(|| format!("{CONFIG}: `extends` of kit `{name}` is not a string"))?
            .to_owned();
        let mut merged = t
            .kit
            .get(&base)
            .and_then(toml::Value::as_table)
            .cloned()
            .with_context(|| format!("{CONFIG}: kit `{name}` extends `{base}`, which is no kit"))?;
        if merged.contains_key("extends") {
            bail!("{CONFIG}: kit `{base}` extends another kit, which `{name}` does not take");
        }
        for (k, v) in std::mem::take(table) {
            merged.insert(k, v);
        }
        value = toml::Value::Table(merged);
    }
    let mut rest = value
        .as_table()
        .cloned()
        .with_context(|| format!("{CONFIG}: kit `{name}` is not a table"))?;
    let mut facts = toml::map::Map::new();
    for k in FACT_KEYS {
        if let Some(v) = rest.remove(k) {
            facts.insert(k.to_owned(), v);
        }
    }
    Ok((toml::Value::Table(facts), toml::Value::Table(rest)))
}

/// Reads the kit entry of the configuration text (its data; the facts are [`KitFacts`]).
pub(crate) fn entry(text: &str, name: &str) -> Result<KitEntry> {
    let t: KitTable = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
    let (_, rest) = split_entry(&t, name)?;
    rest.try_into()
        .with_context(|| format!("{CONFIG}: kit `{name}`"))
}

/// Refuses a library table that `prepare` does not build: `build_sclib` has the Liberty file, LEF
/// files and via RC of `sky130_hd`.
fn check_buildable_library(kit: &str, library: &str) -> Result<()> {
    if library != "sky130_hd" {
        bail!(
            "{CONFIG}: kit `{kit}` takes library `{library}`; the build of a library table is \
             written for `sky130_hd` only"
        );
    }
    Ok(())
}

/// Builds the compiled libraries of `kit` with `siliconcraft` and returns its files.
pub(crate) fn prepare(root: &Path, kit: Kit, sc: &Path) -> Result<KitFiles> {
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let files = match &kit.facts().library {
        Some(name) => prepare_library(root, kit, sc, &text, name),
        None => prepare_entry(root, kit, sc, &text),
    }?;
    if kit.rc_model().is_some() {
        for sclib in &files.sclibs {
            answers_all(&std::fs::read(sclib)?).with_context(|| sclib.display().to_string())?;
        }
    }
    Ok(files)
}

/// The files of a kit whose data is a library table of `bench/reference/synth.toml`.
fn prepare_library(root: &Path, kit: Kit, sc: &Path, text: &str, name: &str) -> Result<KitFiles> {
    let f = kit.facts();
    // A kit whose data is a library table is built from the platform LEF files of the
    // reference flow (`build_sclib`): its tech LEF has the layer RC, the via resistance is
    // a parameter. `build_sclib` is the sky130 library (its Liberty file, LEF files and via
    // RC are those of `sky130_hd`), so another library is refused instead of built wrong.
    check_buildable_library(kit.entry_name(), name)?;
    let hd = env_dir(&f.liberty_env)?;
    let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
    let lib = cfg
        .library
        .get(name)
        .with_context(|| format!("{CONFIG}: no library `{name}`"))?;
    let sclib = crate::sc_tools::build_kit_sclib(root, &hd, sc, kit)?;
    let liberty = hd.join(&lib.liberty);
    let d = data(text, kit)?;
    let bytes = std::fs::read(&liberty).with_context(|| liberty.display().to_string())?;
    let (parsed, _) = craft_liberty::read(&bytes, &liberty.display().to_string())
        .map_err(|d| anyhow::anyhow!("{}: {d:?}", liberty.display()))?;
    let cap_pf = cap_unit_pf(&parsed).with_context(|| liberty.display().to_string())?;
    Ok(KitFiles {
        library: stem(&liberty),
        libertys: vec![liberty.clone()],
        sclibs: vec![sclib],
        dont_use: lib.dont_use.clone(),
        synth_dont_use: lib.dont_use.clone(),
        buffering: BufferingKit {
            reference: Some(reference(&liberty, &parsed, lib, cap_pf)?),
            tap: Some(tap_kit(text, kit)?),
            ..BufferingKit::new(
                name,
                &d.buffers,
                d.site.as_deref(),
                IoLayers::of(name, &d.io_layers_horizontal, &d.io_layers_vertical)?,
                crate::pulp::kit_wire::flow_wire_or_layers(text, kit)?,
                d.place_density,
            )?
        },
    })
}

/// The files of a kit whose data is its own entry of `bench/reference/synth.toml`.
fn prepare_entry(root: &Path, kit: Kit, sc: &Path, text: &str) -> Result<KitFiles> {
    let f = kit.facts();
    let e = entry(text, kit.entry_name())?;
    let dir = env_dir(&f.lef_env)?;
    let lib_dir = match &f.ccs_liberty_env {
        Some(v) => env_dir(v)?,
        None => env_dir(&f.liberty_env)?,
    };
    if e.liberty.is_empty() {
        bail!("{CONFIG}: kit `{}` has no Liberty file", kit.entry_name());
    }
    let sclib = f
        .sclib
        .as_deref()
        .with_context(|| format!("{CONFIG}: kit `{}` has no `sclib`", kit.entry_name()))?;
    let tech = dir.join(&e.tech_lef);
    let cells: Vec<PathBuf> = e.cell_lefs.iter().map(|c| dir.join(c)).collect();
    // The library of the kit is built from the CCS files; every reference tool reads the
    // plain files of the same cells (`reference_libertys`).
    let ccs: Vec<PathBuf> = e.liberty.iter().map(|l| lib_dir.join(l)).collect();
    let libertys = reference_libertys(&env_dir(&f.liberty_env)?, &e);
    let sclibs = vec![build_kit(
        root,
        &kit.library_name(sclib),
        &ccs,
        &tech,
        &cells,
        (&rc_args(text, kit)?, &e.vt_classes),
        sc,
    )?];
    let name = kit.entry_name();
    let e_reference = e.reference.clone();
    let e_ties = e.tie_cells.clone();
    Ok(KitFiles {
        library: libertys
            .iter()
            .map(|l| stem(l))
            .collect::<Vec<_>>()
            .join("+"),
        libertys,
        sclibs,
        buffering: BufferingKit {
            tap: Some(tap_kit(text, kit)?),
            ..BufferingKit::new(
                name,
                &e.buffers,
                e.site.as_deref(),
                IoLayers::of(name, &e.io_layers_horizontal, &e.io_layers_vertical)?,
                crate::pulp::kit_wire::flow_wire_or_layers(text, kit)?,
                e.place_density,
            )?
        },
        synth_dont_use: synth_dont_use(&e)?,
        dont_use: e.dont_use,
    })
    .and_then(|mut files| {
        files.buffering.tie_cells.clone_from(&e_ties);
        check_named_cells(&files.libertys, e_reference.as_ref(), &e_ties)?;
        if let Some(r) = &e_reference {
            files.buffering.reference = Some(Reference {
                driving_cell: r.driving_cell.clone(),
                driving_pin: r.driving_pin.clone(),
                load_rule: LoadRule::Fixed,
                load: r.load_ff * 0.001 / kit.cap_unit_pf()?,
            });
        }
        Ok(files)
    })
}

/// Checks that the wire model of the library with the bytes `bytes` has an answer for every kind of wire, end and cut that
/// its layers and vias allow. A flow would only find those that its nets have, and count them as 0.
///
/// # Errors
/// The library has no model, or one without an answer; the message has the first of them.
fn answers_all(bytes: &[u8]) -> Result<()> {
    const SHOWN: usize = 8;
    let (library, digest, _) = craft_db::library::decode(bytes)?;
    let loaded = craft_db::LoadedLib {
        path: library.name.clone(),
        digest,
        library: std::sync::Arc::new(library),
    };
    let libs = craft_db::LibSet::from_libraries("kit", vec![loaded])?;
    let rc = libs
        .rc_model()
        .context("the library has no model of its wires")?;
    let open = sc_extract::unanswered(&libs, rc).map_err(|d| anyhow::anyhow!("{d:?}"))?;
    if open.is_empty() {
        return Ok(());
    }
    let text: Vec<String> = open
        .iter()
        .take(SHOWN)
        .map(|u| {
            format!(
                "{} ({} times, first {}): {}",
                u.what, u.count, u.first, u.reason
            )
        })
        .collect();
    bail!(
        "the wire model has no answer for {} kinds of questions:\n{}",
        open.len(),
        text.join("\n")
    );
}

/// Checks the cells that the entry names against the Liberty files of the kit: the driving cell
/// of `reference` with its output pin, and each tie cell. An unknown cell or pin is an error
/// before any run.
fn check_named_cells(
    libertys: &[PathBuf],
    reference: Option<&FixedReference>,
    ties: &BTreeMap<String, String>,
) -> Result<()> {
    if reference.is_none() && ties.is_empty() {
        return Ok(());
    }
    let mut cells: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for l in libertys {
        let bytes = std::fs::read(l).with_context(|| l.display().to_string())?;
        let (parsed, _) = craft_liberty::read(&bytes, &l.display().to_string())
            .map_err(|d| anyhow::anyhow!("{}: {d:?}", l.display()))?;
        for c in parsed.cells {
            cells.insert(c.name, c.pins.into_iter().map(|p| p.name).collect());
        }
    }
    if let Some(r) = reference {
        let pins = cells.get(&r.driving_cell).with_context(|| {
            format!(
                "{CONFIG}: the `reference` driving cell `{}` is not a cell of the Liberty files of the kit",
                r.driving_cell
            )
        })?;
        if !pins.contains(&r.driving_pin) {
            bail!(
                "{CONFIG}: the `reference` driving cell `{}` has no pin `{}`",
                r.driving_cell,
                r.driving_pin
            );
        }
    }
    for (cell, what) in ties {
        if !cells.contains_key(cell) {
            bail!(
                "{CONFIG}: the `tie_cells` cell `{cell}` ({what}) is not a cell of the Liberty files of the kit"
            );
        }
    }
    Ok(())
}

/// The reference cells of a library entry, with the load read from its Liberty file: `fanout`
/// times the capacitance of the input pin of the reference inverter, in the capacitance unit of
/// the kit (`kit_cap_pf` pF). The unit of the file is read from its `capacitive_load_unit`.
fn reference(
    liberty: &Path,
    l: &craft_liberty::Library,
    lib: &crate::pulp::kit_table::Library,
    kit_cap_pf: f64,
) -> Result<Reference> {
    let r = lib
        .reference
        .as_ref()
        .with_context(|| format!("{CONFIG}: library `sky130_hd` has no `reference`"))?;
    let per_unit_pf = cap_unit_pf(l).with_context(|| liberty.display().to_string())?;
    let cell = l
        .cells
        .iter()
        .find(|c| c.name == r.cell)
        .with_context(|| format!("{}: no cell {}", liberty.display(), r.cell))?;
    let cap = cell
        .pins
        .iter()
        .find(|p| p.name == r.input_pin)
        .and_then(|p| p.capacitance.as_ref())
        .with_context(|| {
            format!(
                "{}: no capacitance of {} {}",
                liberty.display(),
                r.cell,
                r.input_pin
            )
        })?
        .value;
    Ok(Reference {
        driving_cell: r.cell.clone(),
        driving_pin: r.output_pin.clone(),
        load_rule: LoadRule::FanoutOf {
            input_pin: r.input_pin.clone(),
            fanout: r.fanout,
        },
        load: f64::from(r.fanout) * cap * per_unit_pf / kit_cap_pf,
    })
}

/// The `siliconcraft lib build` arguments of the wire RC of `kit`, for a library that joins the kit library:
/// the libraries of a set have equal layers. The model of the kit alone when it has one, else the
/// rows of the config ([`rc_row_args`]) and the extraction tables of the kit.
pub(crate) fn rc_args(text: &str, kit: Kit) -> Result<Vec<String>> {
    let root = crate::workspace_root();
    if let Some(m) = kit.rc_model() {
        return m.args(&root);
    }
    let mut args = rc_row_args(text, kit)?;
    if let Some(r) = kit.rcx_rules_file(&root)? {
        args.extend(["--rcx-rules".into(), r.display().to_string()]);
    }
    Ok(args)
}

/// The arguments of [`rc_args`] that the config `text` holds itself. A kit whose tech LEF has the
/// layer RC lists only the via resistance.
fn rc_row_args(text: &str, kit: Kit) -> Result<Vec<String>> {
    let d = data(text, kit)?;
    let mut args = Vec::new();
    if !d.layer_rc.is_empty() {
        args.extend(["--layer-rc".into(), serde_json::to_string(&d.layer_rc)?]);
    }
    if !d.via_rc.is_empty() {
        args.extend(["--via-rc".into(), serde_json::to_string(&d.via_rc)?]);
    }
    Ok(args)
}

/// The wire RC of [`rc_args`] as the [`sc_libbuild::TechRc`] of an in-process build
/// (`sc_libbuild::build_files_multi`), so a library built here has the layers of the kit library.
///
/// # Errors
/// The kit data of `text` is missing or a row does not read.
pub(crate) fn tech_rc(text: &str, kit: Kit) -> Result<sc_libbuild::TechRc> {
    tech_rc_of(&rc_args(text, kit)?)
}

/// The [`sc_libbuild::TechRc`] of the arguments `args` of [`rc_args`].
fn tech_rc_of(args: &[String]) -> Result<sc_libbuild::TechRc> {
    #[derive(serde::Deserialize)]
    struct Via {
        layer: String,
        resistance_kohm: f64,
    }
    #[derive(serde::Deserialize)]
    struct LayerRow {
        layer: String,
        resistance_kohm_per_um: f64,
        capacitance_ff_per_um: f64,
    }
    let mut rc = sc_libbuild::TechRc::default();
    for pair in args.chunks(2) {
        match pair {
            [flag, json] if flag == "--via-rc" => {
                let rows: Vec<Via> = serde_json::from_str(json)?;
                rc.vias.extend(rows.into_iter().map(|v| sc_libbuild::ViaRc {
                    layer: v.layer,
                    resistance_kohm: v.resistance_kohm,
                }));
            }
            [flag, json] if flag == "--layer-rc" => {
                let rows: Vec<LayerRow> = serde_json::from_str(json)?;
                rc.layers
                    .extend(rows.into_iter().map(|l| sc_libbuild::LayerRc {
                        layer: l.layer,
                        resistance_kohm_per_um: l.resistance_kohm_per_um,
                        capacitance_ff_per_um: l.capacitance_ff_per_um,
                    }));
            }
            [flag, path] if flag == "--rcx-rules" => {
                let bytes = std::fs::read(path)
                    .with_context(|| format!("cannot read the extraction rules {path}"))?;
                rc.rcx = Some(sc_libbuild::RcxInput {
                    name: path.clone(),
                    bytes,
                });
            }
            [flag, json] if flag == "--rc-model" => {
                let m: KitRcModel = serde_json::from_str(json)?;
                let bytes = std::fs::read(&m.file)
                    .with_context(|| format!("cannot read the wire model {}", m.file))?;
                rc.model = Some(sc_libbuild::RcModelInput {
                    name: m.file,
                    bytes,
                    corner: m.corner,
                    temp_c: m.temp_c,
                    track_fill: m.track_fill,
                    layer_map: m.layer_map,
                    nominal_resistance: m.nominal_resistance,
                });
            }
            other => anyhow::bail!("unexpected wire RC arguments {other:?}"),
        }
    }
    Ok(rc)
}

/// `siliconcraft lib build` of the Liberty files of a kit (the first as `--liberty`, the others as
/// `--extra-liberty`, one library) with its LEF files into `out/designs/<name>.sclib`.
fn build_kit(
    root: &Path,
    name: &str,
    libertys: &[PathBuf],
    tech: &Path,
    cells: &[PathBuf],
    (wire_data, vt_classes): (&[String], &[String]),
    sc: &Path,
) -> Result<PathBuf> {
    let dir = root.join("out/designs");
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(format!("{name}.sclib"));
    let (first, more) = libertys.split_first().context("no Liberty file")?;
    if out.exists() {
        std::fs::remove_file(&out)?;
    }
    let mut args: Vec<String> = vec![
        "lib".into(),
        "build".into(),
        "--liberty".into(),
        first.display().to_string(),
    ];
    if !more.is_empty() {
        args.push("--extra-liberty".into());
        args.extend(more.iter().map(|p| p.display().to_string()));
    }
    args.extend([
        "--tech-lef".into(),
        tech.display().to_string(),
        "--cell-lefs".into(),
    ]);
    args.extend(cells.iter().map(|p| p.display().to_string()));
    if !vt_classes.is_empty() {
        args.push("--vt-classes".into());
        args.extend(vt_classes.iter().cloned());
    }
    args.extend(wire_data.iter().cloned());
    args.extend(["--out".into(), out.display().to_string()]);
    crate::sc_tools::sc(sc, &args)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks when a choice of the model of a kit does not reach the build, or a file that is not
    /// there is left to the build.
    #[test]
    fn the_wire_model_of_a_kit_reaches_the_build() {
        let text = "file = \"k.json\"\ncorner = \"typical\"\ntemp_c = 30.0\n\
            track_fill = 0.5\nlayer_map = [\"Pad=\"]\nnominal_resistance = [\"Via1\"]\n";
        let m: KitRcModel = toml::from_str(text).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let e = m.args(dir.path()).unwrap_err().to_string();
        assert!(e.contains("k.json is not a file"), "{e}");
        std::fs::write(dir.path().join("k.json"), b"model").unwrap();
        let rc = tech_rc_of(&m.args(dir.path()).unwrap()).unwrap();
        assert!(rc.layers.is_empty() && rc.vias.is_empty() && rc.rcx.is_none());
        let got = rc.model.unwrap();
        assert_eq!(
            (
                got.bytes,
                got.corner,
                got.temp_c,
                got.track_fill,
                got.layer_map,
                got.nominal_resistance
            ),
            (
                b"model".to_vec(),
                "typical".to_owned(),
                30.0,
                0.5,
                vec!["Pad=".to_owned()],
                vec!["Via1".to_owned()]
            )
        );
        toml::from_str::<KitRcModel>(&format!("{text}scale = 1.0\n")).unwrap_err();
    }

    /// The kit libraries are built with the extraction tables of the kit: the stored library
    /// has them, with as many metals as routing layers. Needs `nix develop .#synth` (the
    /// libraries and `SC_ORFS`) and a built `siliconcraft` (`cargo build -p siliconcraft`).
    #[test]
    #[ignore = "builds the kit libraries; needs the synth shell and target/debug/siliconcraft"]
    fn the_kit_libraries_store_the_extraction_tables() {
        let root = crate::workspace_root();
        let sc = xtask::claim::target_dir(&root).join("debug/siliconcraft");
        for (kit, metals) in [(Kit::SKY130, 6), (Kit::ASAP7, 10), (Kit::ASAP7_MVT, 10)] {
            let files = prepare(&root, kit, &sc).unwrap();
            for path in &files.sclibs {
                let bytes = std::fs::read(path).unwrap();
                let (lib, _, _) = craft_db::library::decode(&bytes).unwrap();
                let rules = lib
                    .rcx_rules()
                    .unwrap_or_else(|| panic!("{}: no tables", kit.id()));
                let routing = lib
                    .layers
                    .iter()
                    .filter(|l| l.kind == craft_db::library::LayerKind::Routing)
                    .count();
                eprintln!(
                    "{}: {} metals, {} routing layers, {} tables",
                    kit.id(),
                    rules.layer_count,
                    routing,
                    rules.tables.len()
                );
                assert_eq!(usize::from(rules.layer_count), routing);
                assert_eq!(usize::from(rules.layer_count), metals);
            }
        }
    }

    /// A library that joins the kit library has the layers of the kit library, whose cut
    /// layers carry the via resistance of the config.
    #[test]
    fn a_macro_view_gets_the_via_rc_of_the_kit_library() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let args = rc_args(&text, Kit::SKY130).unwrap();
        assert_eq!(args.first().map(String::as_str), Some("--via-rc"));
    }

    /// The in-process builds (the stub views and the I/O cells of rtl-bench) get the same wire
    /// RC as the `siliconcraft lib build` of the kit library: every via row, and the layer rows on ASAP7.
    #[test]
    fn an_in_process_build_gets_the_wire_rc_of_the_kit_library() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let sky = tech_rc(&text, Kit::SKY130).unwrap();
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&rc_args(&text, Kit::SKY130).unwrap()[1]).unwrap();
        assert_eq!(sky.vias.len(), rows.len());
        assert!(!sky.vias.is_empty() && sky.layers.is_empty());
        assert_eq!(sky.vias[0].layer, rows[0]["layer"].as_str().unwrap());
        assert_eq!(
            sky.vias[0].resistance_kohm,
            rows[0]["resistance_kohm"].as_f64().unwrap()
        );
        // The rows alone: the extraction tables of ASAP7 are a file of `SC_ORFS`.
        let asap7 = tech_rc_of(&rc_row_args(&text, Kit::ASAP7).unwrap()).unwrap();
        assert!(!asap7.layers.is_empty() && !asap7.vias.is_empty());
    }

    /// Breaks when the model file of a kit has no value for a wire, an end or a cut that the technology LEF of the kit
    /// allows, or when a layer of it is not found in the file.
    #[test]
    fn the_wire_models_of_the_kits_answer_all_that_their_layers_allow() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut asked = Vec::new();
        for kit in Kit::all() {
            let Ok(kit) = kit.with_model() else { continue };
            // The default shell does not have the files of the reference flow scripts.
            let var = &kit.facts().lef_env;
            let Ok(lefs) = env_dir(var) else {
                assert_eq!(var, "SC_ORFS");
                println!("skipped: {}, {var} is not set", kit.id());
                continue;
            };
            let tech = if kit.facts().library.is_some() {
                let (platform, [tech, _]) = kit.platform_files().unwrap();
                lefs.join("flow/platforms").join(platform).join(tech)
            } else {
                lefs.join(entry(&text, kit.entry_name()).unwrap().tech_lef)
            };
            // The layers and the vias are those of the kit library also without a Liberty file.
            let built = sc_libbuild::build_files_multi(
                &[],
                &tech,
                &[],
                &dir.path().join("kit.sclib"),
                &sc_libbuild::FitKnobs::default(),
                &tech_rc(&text, kit).unwrap(),
                &[],
                "test",
            );
            let built = built.unwrap_or_else(|d| panic!("{}: {d:#?}", kit.id()));
            answers_all(&built.bytes).unwrap_or_else(|e| panic!("{}: {e}", kit.id()));
            asked.push(kit.id());
        }
        asked.retain(|id| *id != "sky130");
        assert_eq!(asked, ["asap7", "asap7-mvt", "ics55"]);
    }

    #[test]
    fn the_kit_table_has_the_corpus_kits_and_names_them_by_id() {
        let ids: Vec<&str> = Kit::all().iter().map(|k| k.id()).collect();
        assert_eq!(ids, ["asap7", "asap7-mvt", "ics55", "sky130"]);
        assert_eq!(Kit::named("asap7-mvt").unwrap(), Kit::ASAP7_MVT);
        assert_eq!("sky130".parse::<Kit>().unwrap(), Kit::SKY130);
        // The id and the entry name differ for the multi-Vt kit; the technology is shared.
        assert_eq!(Kit::ASAP7_MVT.entry_name(), "asap7_mvt");
        assert_eq!(Kit::SKY130.technology(), "sky130");
        assert_eq!(Kit::ASAP7_MVT.technology(), "asap7");
        assert_eq!(Kit::ASAP7_MVT.target(), "sc-synth-asap7-mvt");
        assert_eq!(Kit::SKY130.target_of("sc-pnr"), "sc-pnr-sky130");
        // `extends` gives the multi-Vt kit the platform of the RVT kit and its own id.
        let (rvt, mvt) = (Kit::ASAP7.facts(), Kit::ASAP7_MVT.facts());
        assert_eq!(rvt.platform, mvt.platform);
        assert_eq!(rvt.sclib.as_deref(), Some("asap7sc7p5t_rvt_tt"));
        assert_eq!(mvt.sclib.as_deref(), Some("asap7sc7p5t_mvt_tt"));
        assert!(rvt.no_orfs_flow.is_none() && mvt.no_orfs_flow.is_some());
    }

    /// The kit without a platform of the reference flow: its facts and the errors that name why.
    #[test]
    fn the_named_reference_and_tie_cells_are_checked_against_the_liberty_files() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("x.lib");
        std::fs::write(
            &lib,
            "library (x) {\n  capacitive_load_unit (1, pf);\n  cell (INV) {\n    pin (A) { direction : input; capacitance : 0.001; }\n    pin (Y) { direction : output; function : \"!A\"; }\n  }\n  cell (TIE) {\n    pin (Y) { direction : output; function : \"1\"; }\n  }\n}\n",
        )
        .unwrap();
        let libs = [lib];
        let r = |cell: &str, pin: &str| FixedReference {
            driving_cell: cell.into(),
            driving_pin: pin.into(),
            load_ff: 1.0,
        };
        let ties = |c: &str| BTreeMap::from([(c.to_owned(), "high".to_owned())]);
        check_named_cells(&libs, Some(&r("INV", "Y")), &ties("TIE")).unwrap();
        let e = check_named_cells(&libs, Some(&r("NOPE", "Y")), &ties("TIE"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("driving cell `NOPE` is not a cell"), "{e}");
        let e = check_named_cells(&libs, Some(&r("INV", "Z")), &ties("TIE"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("driving cell `INV` has no pin `Z`"), "{e}");
        let e = check_named_cells(&libs, Some(&r("INV", "Y")), &ties("TIEX"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("`tie_cells` cell `TIEX`"), "{e}");
    }

    #[test]
    fn a_kit_without_wire_rows_must_say_it_takes_the_layers() {
        let k = Kit::named("ics55").unwrap();
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        assert!(
            crate::pulp::kit_wire::flow_wire_or_layers(&text, k)
                .unwrap()
                .is_none()
        );
        let without = text.replace("wire_layers = true\n", "");
        assert_ne!(without, text);
        let e = crate::pulp::kit_wire::flow_wire_or_layers(&without, k)
            .unwrap_err()
            .to_string();
        assert!(e.contains("no `wire_layers = true`"), "{e}");
    }

    #[test]
    fn a_synth_only_kit_refuses_a_run_past_the_stage_synth_with_the_reason() {
        let ics = Kit::named("ics55").unwrap();
        let to = |s: &str| std::collections::BTreeMap::from([("a.x".to_owned(), s.to_owned())]);
        ics.require_flow_to(&to("synth"), false).unwrap();
        for (t, front) in [
            (to("placement"), false),
            (std::collections::BTreeMap::new(), false),
            (to("synth"), true),
        ] {
            let e = ics.require_flow_to(&t, front).unwrap_err().to_string();
            assert!(
                e.contains("--kit ics55 runs to the stage synth only")
                    && e.contains("finish.fillers refuses (PLC1001)"),
                "{e}"
            );
        }
        // A kit without the fact runs the whole flow.
        Kit::named("sky130")
            .unwrap()
            .require_flow_to(&std::collections::BTreeMap::new(), true)
            .unwrap();
    }

    #[test]
    fn the_ics55_kit_has_three_vt_classes_synthesis_maps_to_one_and_no_reference_flow() {
        let k = Kit::named("ics55").unwrap();
        assert_eq!((k.technology(), k.entry_name()), ("ics55", "ics55"));
        assert_eq!(k.target(), "sc-synth-ics55");
        let e = k.require_orfs_flow().unwrap_err().to_string();
        assert!(e.contains("--kit ics55 has no flow of ORFS"), "{e}");
        let e = k.platform_files().unwrap_err().to_string();
        assert!(
            e.contains("kit ics55 has no platform of the reference flow: no platform"),
            "{e}"
        );
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let e = entry(&text, "ics55").unwrap();
        assert_eq!(e.vt_classes, ["HVT", "SVT", "LVT"]);
        assert_eq!(e.liberty.len(), 3);
        assert_eq!(e.cell_lefs.len(), 3);
        // Synthesis takes the SVT cells: the other two classes are out of its list, the base
        // list stays in both.
        let synth = synth_dont_use(&e).unwrap();
        assert_eq!(&synth[..e.dont_use.len()], &e.dont_use[..]);
        // Then the cells the PDK owners leave out of logic synthesis only.
        let both = e.dont_use.len() + e.synth_only_dont_use.len();
        assert_eq!(&synth[e.dont_use.len()..both], &e.synth_only_dont_use[..]);
        assert!(e.synth_only_dont_use.iter().any(|p| p == "SDFF*"));
        assert!(!e.dont_use.iter().any(|p| p == "SDFF*" || p == "DEL2X*"));
        assert_eq!(&synth[both..], ["*_9THVT", "*_9TLVT"]);
        // The buffers are the BUFX cells of the three classes.
        assert_eq!(e.buffers.len(), 36);
        assert!(e.buffers.iter().all(|b| b.starts_with("BUFX")));
        // The published driving cell and load, and the tie cells the Liberty file flags dont_use.
        let r = e.reference.as_ref().unwrap();
        assert_eq!(
            (r.driving_cell.as_str(), r.driving_pin.as_str()),
            ("INVX8_9TSVT", "Y")
        );
        assert!((r.load_ff - 33.5).abs() < 1e-12);
        assert_eq!(e.tie_cells["TIEHIX1_9TSVT"], "high");
        assert_eq!(e.tie_cells["TIELOX1_9TSVT"], "low");
        // No wire rows: the timer takes the mean over the routing layers of the library.
        assert!(
            crate::pulp::kit_wire::flow_wire_or_layers(&text, k)
                .unwrap()
                .is_none()
        );
        let d = data(&text, k).unwrap();
        assert_eq!(d.tap_master.as_deref(), Some("TAPX1_9TSVT"));
        assert_eq!(d.io_layers_horizontal, ["MET3"]);
        assert_eq!(d.io_layers_vertical, ["MET4"]);
    }

    /// The facts that were `match` arms of the closed enum: the table gives the same values.
    #[test]
    fn the_table_gives_the_facts_the_match_arms_gave() {
        use crate::pulp::pnr::{Flow, FrontMode, target, target_for};
        // (kit, technology, entry, synth target, equiv target, platform, platform LEFs)
        let rows = [
            (
                Kit::SKY130,
                "sky130",
                "sky130",
                "sc-synth-sky130",
                "sc-synth-equiv-sky130",
                "sky130hd",
                ["lef/sky130_fd_sc_hd.tlef", "lef/sky130_fd_sc_hd_merged.lef"],
            ),
            (
                Kit::ASAP7,
                "asap7",
                "asap7",
                "sc-synth-asap7",
                "sc-synth-equiv-asap7",
                "asap7",
                [
                    "lef/asap7_tech_1x_201209.lef",
                    "lef/asap7sc7p5t_28_R_1x_220121a.lef",
                ],
            ),
            (
                Kit::ASAP7_MVT,
                "asap7",
                "asap7_mvt",
                "sc-synth-asap7-mvt",
                "sc-synth-equiv-asap7-mvt",
                "asap7",
                [
                    "lef/asap7_tech_1x_201209.lef",
                    "lef/asap7sc7p5t_28_R_1x_220121a.lef",
                ],
            ),
        ];
        for (k, tech, entry, t, eq, platform, lefs) in rows {
            assert_eq!(k.technology(), tech);
            assert_eq!(k.entry_name(), entry);
            assert_eq!((k.target(), k.equiv_target()), (t, eq));
            assert_eq!(k.platform_files().unwrap(), (platform, lefs), "{}", k.id());
            assert_eq!(target(k), format!("sc-pnr-{}", k.id()));
        }
        // `target_for` for every flow and mode, as the match of `pnr.rs` named them.
        let name = |f, k, m| target_for(f, k, m);
        for (k, id) in [
            (Kit::SKY130, "sky130"),
            (Kit::ASAP7, "asap7"),
            (Kit::ASAP7_MVT, "asap7-mvt"),
        ] {
            assert_eq!(name(Flow::Ours, k, FrontMode::Off), format!("sc-pnr-{id}"));
            assert_eq!(
                name(Flow::Ours, k, FrontMode::Front),
                format!("sc-front-{id}")
            );
            assert_eq!(
                name(Flow::Ours, k, FrontMode::FrontAt),
                format!("sc-frontat-{id}")
            );
            if k == Kit::ASAP7_MVT {
                // No flow of ORFS: every mode has the name of the whole flow.
                for m in [FrontMode::Off, FrontMode::Front, FrontMode::FrontAt] {
                    assert_eq!(name(Flow::Orfs, k, m), "orfs-pnr-asap7-mvt");
                }
            } else {
                assert_eq!(
                    name(Flow::Orfs, k, FrontMode::Off),
                    format!("orfs-pnr-{id}")
                );
                assert_eq!(
                    name(Flow::Orfs, k, FrontMode::Front),
                    format!("orfs-front-{id}")
                );
                assert_eq!(
                    name(Flow::Orfs, k, FrontMode::FrontAt),
                    format!("orfs-frontat-{id}")
                );
            }
        }
    }

    /// The platform corner, the extraction rules, the clock tree reference and the track source
    /// of the kits.
    #[test]
    fn the_table_gives_the_corner_the_rules_and_the_clock_and_track_facts() {
        assert_eq!(Kit::SKY130.facts().platform_corner, None);
        assert_eq!(Kit::ASAP7.facts().platform_corner.as_deref(), Some("TC"));
        assert!(Kit::SKY130.facts().rcx_rules.is_some() && Kit::ASAP7.facts().rcx_rules.is_none());
        // ASAP7 takes the file of the platform of the reference flow scripts, which is not ours
        // to copy; ics55 has none.
        assert_eq!(
            Kit::ASAP7.facts().platform_rcx_rules.as_deref(),
            Some("asap7/rcx_patterns.rules")
        );
        assert_eq!(
            Kit::ASAP7_MVT.facts().platform_rcx_rules,
            Kit::ASAP7.facts().platform_rcx_rules
        );
        assert!(
            Kit::named("ics55")
                .unwrap()
                .facts()
                .platform_rcx_rules
                .is_none()
        );
        assert_eq!(
            Kit::SKY130.facts().cts_reference,
            Some(CtsReference::SameCells)
        );
        assert_eq!(
            Kit::ASAP7_MVT.facts().cts_reference,
            Some(CtsReference::Inferred)
        );
        assert_eq!(Kit::SKY130.facts().track_source, TrackSource::Lef);
        assert_eq!(Kit::ASAP7_MVT.facts().track_source, TrackSource::Table);
        assert!(Kit::SKY130.facts().io_package_env.is_some());
        assert!(Kit::ASAP7.facts().io_package_env.is_none());
    }

    #[test]
    fn an_unknown_kit_name_is_an_error_that_lists_the_known_kits() {
        let e = Kit::named("gt2n").unwrap_err().to_string();
        assert!(e.contains("unknown kit `gt2n`"), "{e}");
        assert!(e.contains("asap7, asap7-mvt, ics55, sky130"), "{e}");
        let e = "SKY130".parse::<Kit>().unwrap_err();
        assert!(e.contains("unknown kit `SKY130`"), "{e}");
    }

    #[test]
    fn the_command_line_takes_a_kit_name_from_the_table() {
        #[derive(Debug, clap::Parser)]
        struct Cli {
            #[arg(long, default_value = "sky130")]
            kit: Kit,
        }
        use clap::Parser;
        assert_eq!(Cli::parse_from(["x"]).kit, Kit::SKY130);
        assert_eq!(
            Cli::parse_from(["x", "--kit", "asap7-mvt"]).kit,
            Kit::ASAP7_MVT
        );
        assert_eq!(Cli::parse_from(["x", "--kit", "ics55"]).kit.id(), "ics55");
        let e = Cli::try_parse_from(["x", "--kit", "gt2n"])
            .unwrap_err()
            .to_string();
        assert!(e.contains("gt2n") && e.contains("asap7-mvt"), "{e}");
    }

    #[test]
    fn a_kit_table_with_a_missing_fact_or_a_repeated_id_is_refused() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let no_lef = text.replacen("lef_env = \"SC_ORFS\"\n", "", 1);
        let e = format!("{:#}", Registry::parse(&no_lef).unwrap_err());
        assert!(e.contains("kit `sky130`") && e.contains("lef_env"), "{e}");
        let twice = text.replacen("id = \"asap7\"", "id = \"sky130\"", 1);
        let e = Registry::parse(&twice).unwrap_err().to_string();
        assert!(e.contains("have one id"), "{e}");
    }

    /// The field names `T` asks its deserializer for (what `deny_unknown_fields` checks).
    fn fields_of<'de, T: serde::Deserialize<'de>>() -> Vec<&'static str> {
        struct Capture(std::cell::RefCell<Vec<&'static str>>);
        impl<'de> serde::Deserializer<'de> for &Capture {
            type Error = serde::de::value::Error;
            fn deserialize_struct<V: serde::de::Visitor<'de>>(
                self,
                _name: &'static str,
                fields: &'static [&'static str],
                _v: V,
            ) -> std::result::Result<V::Value, Self::Error> {
                *self.0.borrow_mut() = fields.to_vec();
                Err(serde::de::Error::custom("captured"))
            }
            fn deserialize_any<V: serde::de::Visitor<'de>>(
                self,
                _v: V,
            ) -> std::result::Result<V::Value, Self::Error> {
                Err(serde::de::Error::custom("not a struct"))
            }
            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
                byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
                identifier ignored_any
            }
        }
        let c = Capture(std::cell::RefCell::new(Vec::new()));
        let _ = T::deserialize(&c);
        c.0.into_inner()
    }

    fn table_text() -> String {
        std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap()
    }

    /// The `orfs` table of a library kit and of an entry kit: a known variable with a value and
    /// a source is read; an unknown variable, a missing source and a value of another type are
    /// errors that name the table and the variable.
    #[test]
    fn the_orfs_table_takes_known_variables_with_a_source_and_refuses_the_rest() {
        let text = table_text();
        // The real table: the tuned entry of each kit (benchmarks/orfs-method).
        for kit in [Kit::SKY130, Kit::ASAP7] {
            let names: Vec<_> = data(&text, kit)
                .unwrap()
                .orfs
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert_eq!(names, ["PLACE_DENSITY_LB_ADDON"], "{kit:?}");
        }
        for (table, kit, label) in [
            ("library.sky130_hd", Kit::SKY130, "library `sky130_hd`"),
            ("kit.asap7", Kit::ASAP7, "kit `asap7`"),
        ] {
            let ok = format!(
                "{text}\n[{table}.orfs.PLACE_DENSITY]\nvalue = 0.55\nsource = \"sweep, design page\"\n\
                 [{table}.orfs.ABC_AREA]\nvalue = 1\nsource = \"ORFS default\"\n"
            );
            // The tuned entry of the real table is read too; the two added ones are checked.
            let got: Vec<_> = data(&ok, kit)
                .unwrap()
                .orfs
                .into_iter()
                .filter(|s| s.name != "PLACE_DENSITY_LB_ADDON")
                .collect();
            assert_eq!(
                got,
                [
                    OrfsSetting {
                        name: "ABC_AREA",
                        value: "1".to_owned(),
                        source: "ORFS default"
                    },
                    OrfsSetting {
                        name: "PLACE_DENSITY",
                        value: "0.55".to_owned(),
                        source: "sweep, design page"
                    },
                ]
            );
            let unknown =
                format!("{text}\n[{table}.orfs.CORE_UTILIZATION]\nvalue = 30\nsource = \"x\"\n");
            let e = format!("{:#}", data(&unknown, kit).unwrap_err());
            assert!(
                e.contains(label) && e.contains("unknown ORFS variable `CORE_UTILIZATION`"),
                "{e}"
            );
            let nosource = format!("{text}\n[{table}.orfs.ABC_AREA]\nvalue = 1\n");
            let e = format!("{:#}", data(&nosource, kit).unwrap_err());
            assert!(e.contains("source"), "{e}");
            let blank = format!("{text}\n[{table}.orfs.ABC_AREA]\nvalue = 1\nsource = \" \"\n");
            let e = format!("{:#}", data(&blank, kit).unwrap_err());
            assert!(
                e.contains("`orfs.ABC_AREA`") && e.contains("non-empty"),
                "{e}"
            );
            let flag = format!("{text}\n[{table}.orfs.ABC_AREA]\nvalue = true\nsource = \"x\"\n");
            let e = format!("{:#}", data(&flag, kit).unwrap_err());
            assert!(e.contains("boolean"), "{e}");
        }
    }

    /// The text of `source` and `value` goes into `config.mk`: each class that could break the
    /// line or the comment is refused.
    #[test]
    fn an_orfs_text_that_could_break_config_mk_is_refused() {
        let text = table_text();
        for (value, source, what) in [
            ("1", "\"a\\nexport X = 1\"", "source"),
            ("1", "\"a\\tb\"", "source"),
            ("1", "\"a\\\\\"", "source"),
            ("\"a#b\"", "\"x\"", "value"),
            ("\"$(X)\"", "\"x\"", "value"),
            ("\"a\\\\b\"", "\"x\"", "value"),
            ("\"a\\nb\"", "\"x\"", "value"),
            ("nan", "\"x\"", "finite"),
            ("inf", "\"x\"", "finite"),
        ] {
            let bad =
                format!("{text}\n[kit.asap7.orfs.ABC_AREA]\nvalue = {value}\nsource = {source}\n");
            let e = format!("{:#}", data(&bad, Kit::ASAP7).unwrap_err());
            assert!(
                e.contains("`orfs.ABC_AREA") && e.contains(what),
                "{value} {source}: {e}"
            );
        }
    }

    /// A misspelt variable of a library table is refused when the table is parsed.
    #[test]
    fn an_unknown_orfs_variable_of_a_library_is_an_error_at_parse_time() {
        let bad = format!(
            "{}\n[library.sky130_hd.orfs.PLACE_DENSTY]\nvalue = 1\nsource = \"x\"\n",
            table_text()
        );
        let e = format!("{:#}", Registry::parse(&bad).unwrap_err());
        assert!(
            e.contains("PLACE_DENSTY") && e.contains("library `sky130_hd`"),
            "{e}"
        );
    }

    /// The table of an entry kit is refused at parse time, with the rest of the entry.
    #[test]
    fn an_unknown_orfs_variable_of_an_entry_kit_is_an_error_at_parse_time() {
        let bad = format!(
            "{}\n[kit.asap7.orfs.NOT_A_SETTING]\nvalue = 1\nsource = \"x\"\n",
            table_text()
        );
        let e = format!("{:#}", Registry::parse(&bad).unwrap_err());
        assert!(
            e.contains("NOT_A_SETTING") && e.contains("kit `asap7`"),
            "{e}"
        );
    }

    #[test]
    fn the_reference_flow_refuses_a_kit_with_a_reason() {
        assert!(Kit::SKY130.require_orfs_flow().is_ok());
        assert!(Kit::ASAP7.require_orfs_flow().is_ok());
        let e = Kit::ASAP7_MVT.require_orfs_flow().unwrap_err().to_string();
        assert!(
            e.contains("asap7-mvt") && e.contains("the reference flow reads one Vt class"),
            "{e}"
        );
    }

    #[test]
    fn the_fact_keys_are_the_fields_of_the_facts() {
        let mut fields = fields_of::<KitFacts>();
        fields.sort_unstable();
        let mut keys = FACT_KEYS.to_vec();
        keys.sort_unstable();
        assert_eq!(keys, fields);
    }

    #[test]
    fn a_misspelt_key_of_a_library_kit_is_an_error_naming_it() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let bad = text.replacen("rcx_rules = ", "rcx_rule = ", 1);
        let e = format!("{:#}", Registry::parse(&bad).unwrap_err());
        assert!(
            e.contains("kit `sky130`") && e.contains("`rcx_rule`") && e.contains("unknown key"),
            "{e}"
        );
    }

    #[test]
    fn an_unknown_key_of_an_entry_kit_is_an_error_at_parse_time() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let bad = text.replacen("place_density = 0.7\n", "place_densty = 0.7\n", 1);
        let e = format!("{:#}", Registry::parse(&bad).unwrap_err());
        assert!(
            e.contains("kit `asap7`") && e.contains("place_densty"),
            "{e}"
        );
    }

    #[test]
    fn two_kits_that_build_one_library_are_refused() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let bad = text.replacen(
            "sclib = \"asap7sc7p5t_mvt_tt\"",
            "sclib = \"asap7sc7p5t_rvt_tt\"",
            1,
        );
        let e = format!("{:#}", Registry::parse(&bad).unwrap_err());
        assert!(
            e.contains("asap7sc7p5t_rvt_tt") && e.contains("build one library"),
            "{e}"
        );
        // An `extends` kit without its own `sclib` takes the one of its parent.
        let inherit = text.replacen("sclib = \"asap7sc7p5t_mvt_tt\"\n", "", 1);
        let e = format!("{:#}", Registry::parse(&inherit).unwrap_err());
        assert!(e.contains("build one library"), "{e}");
    }

    #[test]
    fn a_library_kit_of_another_library_is_not_built() {
        assert!(check_buildable_library("sky130", "sky130_hd").is_ok());
        let e = check_buildable_library("other", "other_lib")
            .unwrap_err()
            .to_string();
        assert!(e.contains("kit `other`") && e.contains("other_lib"), "{e}");
    }

    #[test]
    fn the_units_of_a_liberty_file_are_converted() {
        assert_eq!(time_unit_ns("1ns").unwrap(), 1.0);
        assert_eq!(time_unit_ns("1ps").unwrap(), 0.001);
        assert_eq!(time_unit_ns("10 ps").unwrap(), 10.0 * 0.001);
        assert!(time_unit_ns("1 parsec").is_err());
        assert!(time_unit_ns("ns").is_err());
    }

    #[test]
    fn the_targets_and_units_follow_the_kit() {
        assert_eq!(Kit::SKY130.target(), "sc-synth-sky130");
        assert_eq!(Kit::ASAP7.target(), "sc-synth-asap7");
        assert_eq!(Kit::ASAP7.equiv_target(), "sc-synth-equiv-asap7");
        assert!((Kit::ASAP7.time_unit_ns().unwrap() - 0.001).abs() < 1e-15);
        assert!((Kit::ASAP7.cap_unit_pf().unwrap() - 0.001).abs() < 1e-15);
        assert!((Kit::SKY130.cap_unit_pf().unwrap() - 1.0).abs() < 1e-15);
        assert!((Kit::SKY130.time_unit_ns().unwrap() - 1.0).abs() < 1e-15);
        assert!((Kit::ASAP7_MVT.time_unit_ns().unwrap() - 0.001).abs() < 1e-15);
    }

    #[test]
    fn the_sky130_reference_load_is_four_input_capacitances_of_the_inverter() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        let file = craft_testdata::sky130_hd().join(&lib.liberty);
        let bytes = std::fs::read(&file).unwrap();
        let (parsed, _) = craft_liberty::read(&bytes, "sky130").unwrap();
        let r = reference(&file, &parsed, lib, Kit::SKY130.cap_unit_pf().unwrap()).unwrap();
        assert_eq!(r.driving_cell, "sky130_fd_sc_hd__inv_1");
        assert_eq!(r.driving_pin, "Y");
        assert_eq!(
            r.load_rule,
            LoadRule::FanoutOf {
                input_pin: "A".into(),
                fanout: 4
            }
        );
        // inv_1 pin A is 0.002302 pF in the Liberty file.
        assert!((r.load - 4.0 * 0.002_302).abs() < 1e-12, "{}", r.load);
        // The same load in fF is 1000 times the number.
        let ff = reference(&file, &parsed, lib, 0.001).unwrap();
        assert!((ff.load / r.load - 1000.0).abs() < 1e-6);
    }

    #[test]
    fn the_sky130_library_has_its_buffering_knobs() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        let c = BufferingKit::new(
            "sky130_hd",
            &lib.buffers,
            lib.site.as_deref(),
            IoLayers::of(
                "sky130_hd",
                &lib.io_layers_horizontal,
                &lib.io_layers_vertical,
            )
            .unwrap(),
            Some(crate::pulp::kit_wire::flow_wire(&text, Kit::SKY130).unwrap()),
            lib.place_density,
        )
        .unwrap();
        // The reference layers (`IO_PLACER_H = met3`, `IO_PLACER_V = met2`) and met4, free of the
        // power grid at the die edge.
        assert_eq!(c.site.as_str(), "unithd");
        assert_eq!(
            (
                c.io_layers.horizontal.as_slice(),
                c.io_layers.vertical.as_slice()
            ),
            (
                &["met3".to_owned()][..],
                &["met2".to_owned(), "met4".to_owned()][..]
            )
        );
        assert_eq!(c.buffers.len(), 7);
        let sets = c.sets().unwrap();
        assert_eq!(
            sets[1],
            r#"opt.buffers=["sky130_fd_sc_hd__buf_1","sky130_fd_sc_hd__buf_2","sky130_fd_sc_hd__buf_4","sky130_fd_sc_hd__buf_6","sky130_fd_sc_hd__buf_8","sky130_fd_sc_hd__buf_12","sky130_fd_sc_hd__buf_16"]"#
        );
        assert_eq!(sets[3], r#"synth.wire.site=["unithd"]"#);
        assert_eq!(c.place_density, 0.6);
        // The density is a step knob of the synthesis, never a `--set`.
        assert!(
            sets.iter().all(|a| !a.contains("target_density")),
            "{sets:?}"
        );
        assert_eq!(sets[5], r#"synth.wire.io_layers_horizontal=["met3"]"#);
        assert_eq!(sets[7], r#"synth.wire.io_layers_vertical=["met2","met4"]"#);
        // The wire RC of the flow: the setRC of the reference platform (met1 for signal nets,
        // met3 for the clock), never the mean of the tech LEF; the signal capacitance is the
        // table of the kit by net length (`flow_wire_signal` has none).
        assert_eq!(
            &sets[8..14],
            [
                "--set",
                "wire.signal_r_kohm_per_um=0.00120565",
                "--set",
                "wire.clock_r_kohm_per_um=0.000166281",
                "--set",
                "wire.clock_c_ff_per_um=0.214962",
            ]
        );
        assert!(
            sets.iter()
                .all(|s| !s.starts_with("wire.signal_layer_range"))
        );
        assert_eq!(sets.len(), 14, "{sets:?}");
        // With the tap cells of the kit the trial floorplan has them too, as in the corpus
        // placement flow; sky130 has no end cap.
        let c = BufferingKit {
            tap: Some(tap_kit(&text, Kit::SKY130).unwrap()),
            ..c
        };
        let sets = c.sets().unwrap();
        assert_eq!(
            &sets[14..18],
            [
                "--set",
                r#"synth.wire.tap_master=["sky130_fd_sc_hd__tapvpwrvgnd_1"]"#,
                "--set",
                "synth.wire.tap_distance_um=14.0",
            ]
        );
        let text_a = text.clone();
        let a = BufferingKit {
            tap: Some(tap_kit(&text_a, Kit::ASAP7).unwrap()),
            ..c
        };
        let sets = a.sets().unwrap();
        assert_eq!(
            &sets[16..20],
            [
                "--set",
                "synth.wire.tap_distance_um=25.0",
                "--set",
                r#"synth.wire.tap_endcap_master=["TAPCELL_ASAP7_75t_R"]"#,
            ]
        );
    }

    #[test]
    fn a_kit_without_buffering_data_is_refused() {
        let l = || IoLayers::of("k", &["h".into()], &["v".into()]).unwrap();
        let row = WireRcRow {
            resistance_kohm_per_um: 0.001,
            capacitance_ff_per_um: 0.2,
        };
        let w = || crate::pulp::kit_wire::WireRc::of("kit `k`", Some(row), Some(row)).unwrap();
        let err = BufferingKit::new("k", &[], Some("s"), l(), Some(w()), Some(0.5)).unwrap_err();
        assert!(format!("{err}").contains("no `buffers`"), "{err}");
        let err =
            BufferingKit::new("k", &["b".into()], None, l(), Some(w()), Some(0.5)).unwrap_err();
        assert!(format!("{err}").contains("no `site`"), "{err}");
        let err =
            BufferingKit::new("k", &["b".into()], Some("s"), l(), Some(w()), None).unwrap_err();
        assert!(format!("{err}").contains("no `place_density`"), "{err}");
        let err = BufferingKit::new("k", &["b".into()], Some("s"), l(), Some(w()), Some(1.5))
            .unwrap_err();
        assert!(
            format!("{err}").contains("`place_density` outside (0, 1]"),
            "{err}"
        );
        let err = crate::pulp::kit_wire::WireRc::of("kit `k`", None, Some(row)).unwrap_err();
        assert!(
            format!("{err}").contains("kit `k` has no `wire_signal`"),
            "{err}"
        );
        let err = crate::pulp::kit_wire::WireRc::of("kit `k`", Some(row), None).unwrap_err();
        assert!(
            format!("{err}").contains("kit `k` has no `wire_clock`"),
            "{err}"
        );
        let err = IoLayers::of("k", &[], &["v".into()]).unwrap_err();
        assert!(
            format!("{err}").contains("no `io_layers_horizontal`"),
            "{err}"
        );
        let err = IoLayers::of("k", &["h".into()], &[]).unwrap_err();
        assert!(
            format!("{err}").contains("no `io_layers_vertical`"),
            "{err}"
        );
    }

    #[test]
    fn the_track_rules_are_those_of_the_platform_scripts() {
        let root = crate::xtask_dir().join("..");
        assert_eq!(track_rules(&root, Kit::SKY130).unwrap().len(), 0);
        let t = track_rules(&root, Kit::ASAP7).unwrap();
        // make_tracks.tcl of the asap7 platform: 16 lines, seven of them for `M2`.
        assert_eq!(t.len(), 16);
        assert_eq!(t.iter().filter(|r| r.layer == "M2").count(), 7);
        let m4 = t.iter().find(|r| r.layer == "M4").unwrap();
        assert_eq!(
            (m4.x_offset_um, m4.x_pitch_um, m4.y_offset_um, m4.y_pitch_um),
            (0.009, 0.036, 0.012, 0.048)
        );
        assert_eq!(t[0].layer, "Pad");
        assert_eq!(t[15].layer, "M1");
    }

    #[test]
    fn the_asap7_entry_of_the_configuration_is_read() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let e = entry(&text, "asap7").unwrap();
        assert_eq!(e.liberty.len(), 5);
        assert!(e.liberty.iter().any(|l| l.contains("_SEQ_")));
        // The integrated clock gates stay usable: no pattern names them.
        assert!(e.dont_use.iter().all(|p| !p.starts_with("ICG")));
        assert!(entry(&text, "gt2n").is_err());
        let c = BufferingKit::new(
            "asap7",
            &e.buffers,
            e.site.as_deref(),
            IoLayers::of("asap7", &e.io_layers_horizontal, &e.io_layers_vertical).unwrap(),
            Some(crate::pulp::kit_wire::flow_wire(&text, Kit::ASAP7).unwrap()),
            e.place_density,
        )
        .unwrap();
        // The reference layers (`IO_PLACER_H = M4`, `IO_PLACER_V = M5`) and M7, free of the
        // power grid at the die edge.
        assert_eq!(c.site.as_str(), "asap7sc7p5t");
        assert_eq!(
            (
                c.io_layers.horizontal.as_slice(),
                c.io_layers.vertical.as_slice()
            ),
            (
                &["M4".to_owned()][..],
                &["M5".to_owned(), "M7".to_owned()][..]
            )
        );
        assert!(
            c.buffers
                .iter()
                .all(|b| b.starts_with("BUFx") && b.ends_with("_ASAP7_75t_R"))
        );
        // The dont_use patterns keep none of the buffers out.
        assert!(
            c.buffers
                .iter()
                .all(|b| !b.contains("x1p") && !b.contains("xp"))
        );
        // The wire RC is that of setRC.tcl at 64939f3: nine metal layers, nine via layers.
        assert_eq!(e.layer_rc.len(), 9);
        assert_eq!(e.layer_rc[1].layer, "M2");
        assert_eq!(e.layer_rc[1].resistance_kohm_per_um, 2.97127E-02);
        assert_eq!(e.layer_rc[8].capacitance_ff_per_um, 9.28446E-02);
        assert_eq!(e.via_rc.len(), 9);
        assert_eq!(e.via_rc[8].resistance_kohm, 6.30E-03);
        assert_eq!(c.place_density, 0.7);
        assert!(
            c.sets()
                .unwrap()
                .iter()
                .all(|a| !a.contains("target_density"))
        );
        // The stage `buffer` takes the resistance and the clock row of the `set_wire_rc`
        // estimate of the same file; the capacitance of signal wires is the table of the kit by
        // net length (`flow_wire_signal` has none).
        let sets = c.sets().unwrap();
        assert_eq!(
            &sets[8..14],
            [
                "--set",
                "wire.signal_r_kohm_per_um=0.0265684",
                "--set",
                "wire.clock_r_kohm_per_um=0.0214161",
                "--set",
                "wire.clock_c_ff_per_um=0.145426",
            ]
        );
        // The estimate is the `set_wire_rc` lines of the same file.
        let (signal, clock) = (e.wire_signal.unwrap(), e.wire_clock.unwrap());
        assert_eq!(signal.resistance_kohm_per_um, 2.65684E-02);
        assert_eq!(signal.capacitance_ff_per_um, 1.65790E-01);
        assert_eq!(clock.resistance_kohm_per_um, 2.14161E-02);
        assert_eq!(clock.capacitance_ff_per_um, 1.45426E-01);
    }

    #[test]
    fn the_kit_taps_are_those_of_the_reference_platform() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let s = tap_kit(&text, Kit::SKY130).unwrap();
        assert_eq!(s.master, "sky130_fd_sc_hd__tapvpwrvgnd_1");
        assert_eq!(s.distance_um, 14.0);
        assert_eq!(s.endcap_master, None);
        let a = tap_kit(&text, Kit::ASAP7).unwrap();
        assert_eq!(a.master, "TAPCELL_ASAP7_75t_R");
        assert_eq!(a.distance_um, 25.0);
        assert_eq!(a.endcap_master.as_deref(), Some("TAPCELL_ASAP7_75t_R"));
        let p = a.params();
        assert_eq!(p["endcap_master"], "TAPCELL_ASAP7_75t_R");
        assert_eq!(s.params().get("endcap_master"), None);
    }

    #[test]
    fn the_macro_grid_of_asap7_is_the_strategy_for_blocks() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let k = pdn_kit(&text, Kit::ASAP7).unwrap().unwrap();
        let strap = |p: &serde_json::Value, name: &str| {
            let s = p["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["name"] == name)
                .unwrap()
                .clone();
            (
                s["pitch_um"].as_f64(),
                s["offset_um"].as_f64(),
                s["width_um"].as_f64(),
            )
        };
        // BLOCKS_grid_strategy.tcl for a design with macros, the plain strategy without.
        let m = k.for_macros();
        assert_eq!(
            strap(&m.plan, "straps_m5"),
            (Some(2.16), Some(1.5), Some(0.12))
        );
        assert_eq!(
            strap(&m.plan, "straps_m6"),
            (Some(4.32), Some(1.504), Some(0.288))
        );
        assert_eq!(
            strap(&k.plan, "straps_m5"),
            (Some(5.4), Some(0.3), Some(0.12))
        );
        assert_eq!(
            strap(&k.plan, "straps_m6"),
            (Some(5.4), Some(0.513), Some(0.288))
        );
        // sky130 has no such table: its plan stays.
        let s = pdn_kit(&text, Kit::SKY130).unwrap().unwrap();
        assert_eq!(s.for_macros().plan, s.plan);
    }

    #[test]
    fn the_multi_vt_kit_is_the_rvt_kit_with_three_classes_of_files() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let rvt = entry(&text, "asap7").unwrap();
        let mvt = entry(&text, Kit::ASAP7_MVT.entry_name()).unwrap();
        // One declared class for each Liberty file, in file order; the RVT kit declares none.
        assert_eq!(rvt.vt_classes, Vec::<String>::new());
        assert_eq!(mvt.vt_classes.len(), mvt.liberty.len());
        for (class, file) in mvt.vt_classes.iter().zip(&mvt.liberty) {
            let tag = match class.as_str() {
                "R" => "_RVT_",
                "L" => "_LVT_",
                "SL" => "_SLVT_",
                other => panic!("{other}"),
            };
            assert!(file.contains(tag), "{class} {file}");
        }
        assert_eq!(mvt.liberty.len(), 15);
        for class in ["RVT", "LVT", "SLVT"] {
            assert_eq!(
                mvt.liberty
                    .iter()
                    .filter(|l| l.contains(&format!("_{class}_")))
                    .count(),
                5,
                "{class}"
            );
        }
        assert_eq!(mvt.cell_lefs.len(), 3);
        // Everything else is the RVT kit's, so its numbers move only by the library.
        assert_eq!(mvt.dont_use, rvt.dont_use);
        // The buffers are those of the RVT kit in each of the three classes, so that a Vt move
        // finds two classes among them.
        for class in ["R", "L", "SL"] {
            let of_class: Vec<String> = mvt
                .buffers
                .iter()
                .filter(|b| b.ends_with(&format!("_75t_{class}")))
                .map(|b| b.replace(&format!("_75t_{class}"), "_75t_R"))
                .collect();
            assert_eq!(of_class, rvt.buffers, "{class}");
        }
        assert_eq!(mvt.buffers.len(), 3 * rvt.buffers.len());
        // Synthesis maps to R only; the repair steps keep the base list.
        assert_eq!(mvt.synth_vt_classes, ["R"]);
        let list = synth_dont_use(&mvt).unwrap();
        assert_eq!(list[..mvt.dont_use.len()], mvt.dont_use[..]);
        assert_eq!(list[mvt.dont_use.len()..], ["*_75t_L", "*_75t_SL"]);
        assert_eq!(synth_dont_use(&rvt).unwrap(), rvt.dont_use);
        assert_eq!(mvt.tracks, rvt.tracks);
        assert_eq!(mvt.layer_rc.len(), rvt.layer_rc.len());
        assert_eq!(mvt.cts_cells, rvt.cts_cells);
        assert_eq!(mvt.place_density, rvt.place_density);
        assert_eq!(Kit::ASAP7_MVT.technology(), "asap7");
        // A kit that extends a kit that extends another is refused.
        let bad = format!("{text}\n[kit.asap7_two]\nextends = \"asap7_mvt\"\n");
        let e = entry(&bad, "asap7_two").unwrap_err().to_string();
        assert!(e.contains("extends another kit"), "{e}");
    }

    #[test]
    fn synth_vt_classes_are_checked_against_the_declared_classes() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let mut e = entry(&text, Kit::ASAP7_MVT.entry_name()).unwrap();
        e.synth_vt_classes = vec!["XL".into()];
        let m = synth_dont_use(&e).unwrap_err().to_string();
        assert!(
            m.contains("names `XL`, which `vt_classes` does not declare"),
            "{m}"
        );
        e.synth_vt_classes = vec!["R".into(), "L".into()];
        let list = synth_dont_use(&e).unwrap();
        assert_eq!(list.last().map(String::as_str), Some("*_75t_SL"));
        assert!(!list.iter().any(|p| p == "*_75t_L"), "{list:?}");
        e.vt_cell_pattern = None;
        let m = synth_dont_use(&e).unwrap_err().to_string();
        assert!(m.contains("needs a `vt_cell_pattern`"), "{m}");
    }

    #[test]
    fn a_kit_without_tap_data_is_refused() {
        let e = TapKit::of("k", None, Some(1.0), None).unwrap_err();
        assert!(format!("{e}").contains("no `tap_master`"), "{e}");
        let e = TapKit::of("k", Some("t"), None, None).unwrap_err();
        assert!(format!("{e}").contains("no `tap_distance_um`"), "{e}");
        let e = TapKit::of("k", Some("t"), Some(0.0), None).unwrap_err();
        assert!(format!("{e}").contains("not above 0"), "{e}");
    }
}
