//! The memory macros of the corpus: the black boxes of a variant and the views that stand for
//! them.
//!
//! `bench/corpus/macros.toml` is corpus data, written by us as users of the tools: per
//! kit the profile of the SRAM view generator, the technology LEF it reads, the supply pins and
//! the halo of a macro; per variant one entry per parameter set of a black-box module, with the
//! parameter values that select it and the view spec of `cargo xtask sram gen` that stands for
//! it. The tools hold no rule that maps a parameter set to a view. A variant with an entry has views,
//! so its row of the periods file may say `pnr`, and `bench corpus pnr`
//! generates its views (`views`), builds one library per view and passes the entries to
//! `elaborate` as `black_boxes`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::kit::Kit;
use crate::sram::{MacroSpec, Profile, Tech, first_repeat, generate};

/// The steps that a hand floorplan gives knobs: the two global placements.
const KNOB_STEPS: [&str; 2] = ["global_first", "global"];

/// The file of the macro data, relative to the repository root.
pub(crate) const MACROS: &str = "bench/corpus/macros.toml";

/// The macro data, read at build time so that the manifest is a function of the package and of
/// this file only.
const MACROS_TOML: &str = include_str!("../../../bench/corpus/macros.toml");

/// The macro data file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MacroData {
    /// The macro placer of the corpus flow (`floorplan.place_macros` `placer`), unless
    /// `--macro-placer` or `--macro-def` says otherwise.
    pub placer: String,
    /// The kits that have views.
    pub kit: Vec<KitMacros>,
    /// The variants with black boxes that have views.
    pub variant: Vec<VariantMacros>,
}

/// The views of one kit.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitMacros {
    /// The kit, as `--kit` names it.
    pub name: String,
    /// The profile of the view generator, a built-in profile.
    pub profile: String,
    /// The technology LEF the generator reads its site and pin tracks from, relative to the
    /// directory of the kit (`SC_ORFS` for sky130, `SC_ASAP7` for ASAP7).
    pub tech_lef: String,
    /// The halo around each macro, in microns.
    pub halo_um: f64,
    /// The minimum channel between macros along x and y, in microns: the platform value of
    /// the reference macro placer, for `floorplan.place_macros`.
    pub channel_um: [f64; 2],
    /// The power pin of the views.
    pub power: String,
    /// The ground pin of the views.
    pub ground: String,
}

/// The black boxes of one variant.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VariantMacros {
    /// `design.variant`.
    pub id: String,
    /// The parameters of the black-box modules that do not change what a memory is
    /// (simulation settings), left out of the match; every other parameter is listed by each
    /// entry.
    #[serde(default)]
    pub ignore_parameters: Vec<String>,
    /// One entry per parameter set.
    pub black_box: Vec<BlackBoxEntry>,
    /// The hand floorplans of the variant, one per kit at most.
    #[serde(default)]
    pub floorplan: Vec<HandFloorplanData>,
}

/// The hand floorplan of a variant on one kit: a fixed die and core, the positions of the
/// macros in a placed DEF and the placement blockages next to them. A variant and kit without
/// one take the utilisation die and the macro placer.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandFloorplanData {
    /// The kit, as `--kit` names it.
    pub kit: String,
    /// The placed DEF with the macro positions, relative to the repository root.
    pub def: PathBuf,
    /// The die width and height in microns (`floorplan.init` `die_um`).
    pub die_um: [f64; 2],
    /// The core `[xlo, ylo, xhi, yhi]` in microns (`floorplan.init` `core_um`).
    pub core_um: [f64; 4],
    /// The hard placement blockages (step `corner_gaps`, `floorplan.blockage`); none: no such
    /// step.
    #[serde(default)]
    pub blockage: Vec<BlockageData>,
    /// The pin rule file of `floorplan.pin_rules` (step `pin_rules`), relative to the repository
    /// root.
    pub pin_rules: PathBuf,
    /// The `method` of `floorplan.place_pins` (both pin steps); none: the harness method.
    #[serde(default)]
    pub pin_method: Option<String>,
    /// Step knobs of the global placement steps, by step path (`global_first`, `global`), on top
    /// of the ones of the harness.
    #[serde(default)]
    pub step_knobs: BTreeMap<String, BTreeMap<String, toml::Value>>,
}

/// One hard placement blockage of a hand floorplan.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlockageData {
    /// The rectangle `[xlo, ylo, xhi, yhi]` in microns.
    pub rect_um: [f64; 4],
}

/// A hand floorplan of the data, with its DEF resolved against the repository root.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HandFloorplan {
    /// The absolute path of the placed DEF.
    pub def: PathBuf,
    /// The die width and height in microns.
    pub die_um: [f64; 2],
    /// The core `[xlo, ylo, xhi, yhi]` in microns.
    pub core_um: [f64; 4],
    /// The hard placement blockages in microns.
    pub blockage_rects_um: Vec<[f64; 4]>,
    /// The absolute path of the pin rule file.
    pub pin_rules: PathBuf,
    /// The method of `floorplan.place_pins`; none: the harness method.
    pub pin_method: Option<String>,
    /// The step knobs of the global placement steps, by step path.
    pub step_knobs: BTreeMap<String, BTreeMap<String, toml::Value>>,
}

impl HandFloorplan {
    /// `DIE_AREA` of ORFS: the die in microns, `0 0 W H`.
    pub(crate) fn orfs_die_area(&self) -> String {
        format!("0 0 {} {}", self.die_um[0], self.die_um[1])
    }

    /// `CORE_AREA` of ORFS: the core `xlo ylo xhi yhi` in microns.
    pub(crate) fn orfs_core_area(&self) -> String {
        self.core_um
            .iter()
            .map(f64::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The Tcl of `MACRO_PLACEMENT_TCL`: one `place_macro` for each component of the DEF, at
    /// the position and orientation of the DEF (`-exact`: no snap), under the name that the
    /// flat netlist of ORFS gives it: the view cell below the instance of the DEF (the DEF
    /// hierarchy divider is the `.` of the netlist; the escapes of the bus bit characters stay,
    /// as the database keeps them).
    ///
    /// # Errors
    /// The DEF does not read, has no units or no component, a component is not placed, or an
    /// orientation has no ORFS name here.
    pub(crate) fn orfs_macro_placement(&self) -> Result<String> {
        let text = std::fs::read_to_string(&self.def)
            .with_context(|| format!("cannot read {}", self.def.display()))?;
        orfs_place_macros(&text, &self.def.display().to_string())
    }

    /// `PLACE_PINS_ARGS` of ORFS: one `-exclude <edge>:<from>-<to>` for each `[[exclude]]` row of
    /// the pin rule file. The other rows of the file are checked, not translated: on each edge
    /// the `region` rows are what the exclusions leave, and the `layer` rows of an edge with pins
    /// are the pin layers `layers` (horizontal, vertical) of the kit, which ORFS places on. Any
    /// other table is refused, because ORFS has no equivalent.
    ///
    /// # Errors
    /// The file does not read, has a table or a port list that ORFS cannot take, or a row that
    /// ORFS would not follow.
    pub(crate) fn orfs_pin_args(&self, layers: (&[String], &[String])) -> Result<String> {
        let text = std::fs::read_to_string(&self.pin_rules)
            .with_context(|| format!("cannot read {}", self.pin_rules.display()))?;
        orfs_pin_args(
            &text,
            &self.pin_rules.display().to_string(),
            self.die_um,
            layers,
        )
    }
}

/// The macros of the hand floorplan that `placed` (the DEF text of a result of ORFS) does not
/// have at the position and orientation of the hand DEF `hand`, each named with the two places;
/// empty when they are all where the floorplan puts them. The names are compared as the job
/// gives them to ORFS (`/` of the DEF is `.`).
///
/// # Errors
/// A DEF does not read or has no units.
pub(crate) fn macros_moved(hand: &str, placed: &str) -> Result<Vec<String>> {
    let read = |text: &str, what: &str| -> Result<(sc_def::Def, f64)> {
        let (def, _) = sc_def::read(text.as_bytes(), what)
            .map_err(|d| anyhow::anyhow!("{what}: the DEF does not read: {d:?}"))?;
        let dbu = f64::from(
            def.dbu
                .as_ref()
                .with_context(|| format!("{what}: the DEF has no UNITS"))?
                .value,
        );
        Ok((def, dbu))
    };
    let (want, wd) = read(hand, "the hand DEF")?;
    let (got, gd) = read(placed, "the placed DEF")?;
    let at = |c: &sc_def::Component<'_>, dbu: f64| match c.place {
        sc_def::Placement::Placed(p, o)
        | sc_def::Placement::Fixed(p, o)
        | sc_def::Placement::Cover(p, o) => Some((f64::from(p.x) / dbu, f64::from(p.y) / dbu, o)),
        sc_def::Placement::Unplaced => None,
    };
    let mut found: BTreeMap<String, Option<(f64, f64, sc_def::DefOrient)>> = BTreeMap::new();
    let wanted: std::collections::BTreeSet<String> = want
        .components
        .iter()
        .map(|c| view_cell_name(&c.name.value.replace('/', ".")))
        .collect();
    for c in got.components.iter() {
        let n = c.name.value.replace('/', ".");
        if wanted.contains(&n) {
            found.insert(n, at(&c, gd));
        }
    }
    let mut moved = Vec::new();
    for c in want.components.iter() {
        let n = view_cell_name(&c.name.value.replace('/', "."));
        let w = at(&c, wd);
        match (found.get(&n), w) {
            (Some(Some(g)), Some(w))
                if (g.0 - w.0).abs() < 1e-6 && (g.1 - w.1).abs() < 1e-6 && g.2 == w.2 => {}
            (Some(g), w) => moved.push(format!("{n}: hand {w:?}, placed {g:?}")),
            (None, _) => moved.push(format!("{n}: not in the placed DEF")),
        }
    }
    Ok(moved)
}

/// [`HandFloorplan::orfs_macro_placement`] on the text of a DEF named `file`.
fn orfs_place_macros(text: &str, file: &str) -> Result<String> {
    let (def, _) = sc_def::read(text.as_bytes(), file)
        .map_err(|d| anyhow::anyhow!("{file}: the DEF does not read: {d:?}"))?;
    let dbu = f64::from(
        def.dbu
            .as_ref()
            .with_context(|| format!("{file}: the DEF has no UNITS"))?
            .value,
    );
    let mut t = String::from(
        "# The macros at the positions of the hand floorplan (the components of its DEF).\n",
    );
    let mut n = 0;
    for c in def.components.iter() {
        let (sc_def::Placement::Placed(at, orient) | sc_def::Placement::Fixed(at, orient)) =
            c.place
        else {
            bail!("{file}: component `{}` is not placed", c.name.value)
        };
        let orient = match orient {
            sc_def::DefOrient::N => "R0",
            sc_def::DefOrient::S => "R180",
            sc_def::DefOrient::Fn => "MY",
            sc_def::DefOrient::Fs => "MX",
            o => bail!(
                "{file}: component `{}` has the orientation {o:?}, which the ORFS binding does not map (N, S, FN and FS only)",
                c.name.value
            ),
        };
        // The reader of the DEF gives the name without the escapes; the database of ORFS keeps
        // them on the bus bit characters, as a DEF does.
        let name = c
            .name
            .value
            .replace('/', ".")
            .replace('[', "\\[")
            .replace(']', "\\]");
        // The component is the instance of the memory module; the macro is the view below it.
        let name = view_cell_name(&name);
        let _ = writeln!(
            t,
            "place_macro -macro_name {{{name}}} -location {{{} {}}} -orientation {orient} -exact",
            f64::from(at.x) / dbu,
            f64::from(at.y) / dbu
        );
        n += 1;
    }
    if n == 0 {
        bail!("{file}: the DEF has no component");
    }
    Ok(t)
}

/// [`HandFloorplan::orfs_pin_args`] on the text of a pin rule file named `file`, for a die of
/// `die_um` and the pin layers `(horizontal, vertical)` of the kit (`IO_PLACER_H`, `IO_PLACER_V`).
fn orfs_pin_args(
    text: &str,
    file: &str,
    die_um: [f64; 2],
    layers: (&[String], &[String]),
) -> Result<String> {
    const EDGES: [&str; 4] = ["top", "bottom", "left", "right"];
    let v: toml::Table = text
        .parse()
        .map_err(|e| anyhow::anyhow!("{file}: not TOML: {e}"))?;
    let mut args = Vec::new();
    // The exclusions and the regions of each edge, and the layers of the rows for every port.
    let mut excluded = EdgeRanges::new();
    let mut regions = EdgeRanges::new();
    let mut pin_layers: Vec<Vec<String>> = Vec::new();
    for (kind, rows) in &v {
        let rows = rows
            .as_array()
            .with_context(|| format!("{file}: `{kind}` is not a list of tables"))?;
        match kind.as_str() {
            "exclude" | "region" => {
                for r in rows {
                    let edge = r.get("edge").and_then(toml::Value::as_str);
                    let from = r.get("from_um").and_then(toml::Value::as_float);
                    let to = r.get("to_um").and_then(toml::Value::as_float);
                    let (Some(edge), Some(from), Some(to)) = (edge, from, to) else {
                        bail!("{file}: an `{kind}` row needs `edge`, `from_um` and `to_um`");
                    };
                    let Some(edge) = EDGES.iter().find(|e| **e == edge) else {
                        bail!("{file}: an `{kind}` row has the edge `{edge}`");
                    };
                    if kind == "exclude" {
                        args.push(format!("-exclude {edge}:{from}-{to}"));
                        excluded.entry(edge).or_default().push((from, to));
                    } else {
                        regions.entry(edge).or_default().push((from, to));
                    }
                    if kind == "region" && !all_ports(r) {
                        bail!(
                            "{file}: a `region` row for named ports has no equivalent in ORFS (only the rows for every port, `ports = [\"*\"]`, are the exclusions and pin layers it takes)"
                        );
                    }
                }
            }
            "layer" => {
                for r in rows {
                    if !all_ports(r) {
                        bail!(
                            "{file}: a `layer` row for named ports has no equivalent in ORFS (only the rows for every port, `ports = [\"*\"]`, are the exclusions and pin layers it takes)"
                        );
                    }
                    let l = r
                        .get("layers")
                        .and_then(toml::Value::as_array)
                        .with_context(|| format!("{file}: a `layer` row needs `layers`"))?;
                    pin_layers.push(
                        l.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect(),
                    );
                }
            }
            other => bail!("{file}: the table `{other}` has no equivalent in ORFS"),
        }
    }
    check_pin_edges(file, die_um, layers, excluded, regions, &pin_layers)?;
    Ok(args.join(" "))
}

/// The exclusions and regions of the edges of a pin rule file, in microns along the edge.
type EdgeRanges<'a> = BTreeMap<&'a str, Vec<(f64, f64)>>;

/// Checks the rows of a pin rule file that [`orfs_pin_args`] does not translate against what
/// ORFS does with its exclusions and the pin layers of the kit.
fn check_pin_edges(
    file: &str,
    die_um: [f64; 2],
    layers: (&[String], &[String]),
    mut excluded: EdgeRanges<'_>,
    mut regions: EdgeRanges<'_>,
    pin_layers: &[Vec<String>],
) -> Result<()> {
    const EDGES: [&str; 4] = ["top", "bottom", "left", "right"];
    // ORFS places a pin wherever no exclusion forbids it: the part of an edge that the exclusions
    // leave must be the regions of the rule file, or the run would place
    // pins where our rule does not.
    for edge in EDGES {
        let len = if matches!(edge, "top" | "bottom") {
            die_um[0]
        } else {
            die_um[1]
        };
        let mut ex = excluded.remove(edge).unwrap_or_default();
        ex.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut gaps: Vec<(f64, f64)> = Vec::new();
        let mut at = 0.0_f64;
        for (lo, hi) in ex {
            if lo > at {
                gaps.push((at, lo));
            }
            at = at.max(hi);
        }
        if at < len {
            gaps.push((at, len));
        }
        let mut reg = regions.remove(edge).unwrap_or_default();
        reg.sort_by(|a, b| a.0.total_cmp(&b.0));
        let fits = gaps.len() == reg.len()
            // The bounds are values of the file, not computed: equal as written.
            && gaps
                .iter()
                .zip(&reg)
                .all(|(g, r)| r.0.to_bits() == g.0.to_bits() && r.1.to_bits() == g.1.to_bits());
        if !fits {
            bail!(
                "{file}: on the {edge} edge ORFS may place pins in {gaps:?} (what the exclusions leave), the regions of the file are {reg:?}; they must be equal"
            );
        }
        // The pin layers of the kit are the ones of an edge with pins.
        if !reg.is_empty() {
            let kit = if matches!(edge, "top" | "bottom") {
                layers.1
            } else {
                layers.0
            };
            for l in pin_layers {
                let mut a: Vec<&str> = l.iter().map(String::as_str).collect();
                let mut b: Vec<&str> = kit.iter().map(String::as_str).collect();
                a.sort_unstable();
                b.sort_unstable();
                if a != b {
                    bail!(
                        "{file}: the pin layers {l:?} of the {edge} edge are not those of the kit (`IO_PLACER_H`/`IO_PLACER_V`: {kit:?}), which ORFS places on"
                    );
                }
            }
        }
    }
    Ok(())
}

/// Whether a row of a pin rule file is for every port (`ports = ["*"]`, no `groups`).
fn all_ports(r: &toml::Value) -> bool {
    let ports = r.get("ports").and_then(toml::Value::as_array);
    ports.is_some_and(|p| p.len() == 1 && p[0].as_str() == Some("*")) && r.get("groups").is_none()
}

/// One parameter set of a black-box module and its view.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlackBoxEntry {
    /// The module definition.
    pub module: String,
    /// The parameter values that select this entry, `NAME=VALUE` as slang prints the value.
    pub parameters: Vec<String>,
    /// The view spec (a `[[macro]]` of `cargo xtask sram gen`). The supply pins come from the
    /// kit.
    pub view: MacroSpec,
    /// The words per array row on a kit where it differs from `view.mux`, by kit name.
    #[serde(default)]
    pub kit_mux: BTreeMap<String, u32>,
}

/// The views of a variant on a kit, ready for the flow.
#[derive(Debug)]
pub(crate) struct VariantViews {
    /// One compiled library per view, for `lib.load`.
    pub sclibs: Vec<PathBuf>,
    /// The LEF and Liberty file of each view, by cell name.
    pub files: BTreeMap<String, (PathBuf, PathBuf)>,
    /// The `black_boxes` param of `elaborate`.
    pub black_boxes: serde_json::Value,
    /// The halo of the kit, in microns.
    pub halo_um: f64,
    /// The channel of the kit, in microns.
    pub channel_um: [f64; 2],
    /// The summary line of the generator for each view.
    pub summaries: Vec<String>,
}

/// The view files of a variant on a kit, as `write_views` leaves them.
#[derive(Debug)]
pub(crate) struct WrittenViews {
    /// The LEF and Liberty file of each view, by cell name.
    pub files: BTreeMap<String, (PathBuf, PathBuf)>,
    /// The cell names in the order of the entries.
    pub order: Vec<String>,
    /// The technology LEF the views were generated against.
    pub tech_lef: PathBuf,
    /// The `black_boxes` param of `elaborate`.
    pub black_boxes: serde_json::Value,
    pub halo_um: f64,
    pub channel_um: [f64; 2],
    pub summaries: Vec<String>,
}

impl MacroData {
    /// The data of the repository.
    pub(crate) fn builtin() -> Result<MacroData> {
        MacroData::parse(MACROS_TOML)
    }

    /// Parses and checks the data: unique kits, variants and view names, the same spec under
    /// the same view name, at least one entry per variant.
    pub(crate) fn parse(text: &str) -> Result<MacroData> {
        let d: MacroData = toml::from_str(text).with_context(|| format!("bad {MACROS}"))?;
        check_kits(&d.kit, MACROS)?;
        let ids: Vec<&str> = d.variant.iter().map(|v| v.id.as_str()).collect();
        if let Some(id) = first_repeat(&ids) {
            bail!("{MACROS}: variant `{id}` is given twice");
        }
        let mut views: BTreeMap<&str, &MacroSpec> = BTreeMap::new();
        for v in &d.variant {
            if v.black_box.is_empty() {
                bail!("{MACROS}: variant `{}` has no black_box", v.id);
            }
            let kits: Vec<&str> = v.floorplan.iter().map(|f| f.kit.as_str()).collect();
            if let Some(k) = first_repeat(&kits) {
                bail!(
                    "{MACROS}: variant `{}` has two floorplans for kit `{k}`",
                    v.id
                );
            }
            for f in &v.floorplan {
                if f.blockage.is_empty() {
                    bail!(
                        "{MACROS}: floorplan of `{}` on {} has no blockage",
                        v.id,
                        f.kit
                    );
                }
                if let Some(k) = f
                    .step_knobs
                    .keys()
                    .find(|k| !KNOB_STEPS.contains(&k.as_str()))
                {
                    bail!(
                        "{MACROS}: floorplan of `{}` has knobs for unknown step `{k}`",
                        v.id
                    );
                }
                if !d.kit.iter().any(|k| k.name == f.kit) {
                    bail!(
                        "{MACROS}: floorplan of `{}` names unknown kit `{}`",
                        v.id,
                        f.kit
                    );
                }
            }
            for b in &v.black_box {
                if let Some(old) = views.insert(&b.view.name, &b.view)
                    && *old != b.view
                {
                    bail!("{MACROS}: view `{}` has two different specs", b.view.name);
                }
            }
        }
        Ok(d)
    }

    /// The hand floorplan of the variant on `kit`, with its DEF under `root`; none when the
    /// data has none.
    ///
    /// # Errors
    /// The DEF is not a file.
    pub(crate) fn hand_floorplan(
        &self,
        id: &str,
        kit: Kit,
        root: &Path,
    ) -> Result<Option<HandFloorplan>> {
        let name = kit.technology();
        let Some(f) = self
            .variant
            .iter()
            .filter(|v| v.id == id)
            .flat_map(|v| &v.floorplan)
            .find(|f| f.kit == name)
        else {
            return Ok(None);
        };
        let def = root.join(&f.def);
        if !def.is_file() {
            bail!(
                "{MACROS}: the hand floorplan of `{id}` on {name} names {}, which is not a file",
                def.display()
            );
        }
        let pin_rules = root.join(&f.pin_rules);
        if !pin_rules.is_file() {
            bail!(
                "{MACROS}: the hand floorplan of `{id}` on {name} names {}, which is not a file",
                pin_rules.display()
            );
        }
        Ok(Some(HandFloorplan {
            pin_rules,
            pin_method: f.pin_method.clone(),
            step_knobs: f.step_knobs.clone(),
            def,
            die_um: f.die_um,
            core_um: f.core_um,
            blockage_rects_um: f.blockage.iter().map(|b| b.rect_um).collect(),
        }))
    }

    /// The LEF and Liberty file of each view of the variant `id` in `dir`, as `write_views`
    /// leaves them, in the order of the entries; none for a variant without views.
    pub(crate) fn view_files(&self, id: &str, dir: &Path) -> Vec<(PathBuf, PathBuf)> {
        let mut names: Vec<&str> = Vec::new();
        for b in self
            .variant
            .iter()
            .filter(|v| v.id == id)
            .flat_map(|v| &v.black_box)
        {
            if !names.contains(&b.view.name.as_str()) {
                names.push(&b.view.name);
            }
        }
        names.into_iter().map(|n| view_paths(dir, n)).collect()
    }

    /// Whether the variant has views.
    pub(crate) fn has_views(&self, id: &str) -> bool {
        self.variant.iter().any(|v| v.id == id)
    }

    /// Generates the LEF and Liberty files of the views of the variant `id` on `kit` into `dir`
    /// (`<cell>.lef`, `<cell>.lib`), one pair per distinct view, in the order of the entries.
    /// The one definition of the view texts: `views` and the ORFS job both read it.
    pub(crate) fn write_views(&self, id: &str, kit: Kit, dir: &Path) -> Result<WrittenViews> {
        let name = kit.technology();
        let v = self
            .variant
            .iter()
            .find(|v| v.id == id)
            .with_context(|| format!("{MACROS}: variant `{id}` has no black_box"))?;
        let k = self
            .kit
            .iter()
            .find(|k| k.name == name)
            .with_context(|| format!("{MACROS}: kit `{name}` has no view generator profile"))?;
        let profile = Profile::named(&k.profile)?;
        let lef_env = &kit.facts().lef_env;
        // The technology LEF is read by the profiles that take their rules from it; the rules of
        // a profile of its own (FakeRAM) need no kit directory.
        let kit_dir = std::env::var_os(lef_env).map(PathBuf::from);
        let tech_lef = kit_dir.clone().unwrap_or_default().join(&k.tech_lef);
        let tech = Tech::from_lef(&tech_lef, &profile).with_context(|| {
            if kit_dir.is_none() {
                format!("{lef_env} is not set")
            } else {
                format!("the technology LEF of {name}")
            }
        })?;
        std::fs::create_dir_all(dir)?;
        let mut files = BTreeMap::new();
        let mut order = Vec::new();
        let mut summaries = Vec::new();
        for b in &v.black_box {
            let spec = kit_spec(b, k);
            let spec = &spec;
            if files.contains_key(&spec.name) {
                continue;
            }
            let (lef, lib) = view_paths(dir, &spec.name);
            let views = generate(spec, &profile, &tech, false)
                .with_context(|| format!("{id}: view `{}`", spec.name))?;
            std::fs::write(&lef, &views.lef)?;
            std::fs::write(&lib, &views.lib)?;
            summaries.push(views.summary);
            summaries.extend(views.warnings);
            order.push(spec.name.clone());
            files.insert(spec.name.clone(), (lef, lib));
        }
        Ok(WrittenViews {
            files,
            order,
            tech_lef,
            black_boxes: black_boxes_param(v),
            halo_um: k.halo_um,
            channel_um: k.channel_um,
            summaries,
        })
    }

    /// Generates the views of the variant `id` on `kit` into `dir`, builds one library per
    /// view with `siliconcraft` and gives the param and files the flow needs.
    pub(crate) fn views(&self, id: &str, kit: Kit, sc: &Path, dir: &Path) -> Result<VariantViews> {
        let w = self.write_views(id, kit, dir)?;
        let config =
            std::fs::read_to_string(crate::workspace_root().join(crate::pulp::kit_table::CONFIG))?;
        let rc = super::kit::rc_args(&config, kit)?;
        let mut sclibs = Vec::new();
        for name in &w.order {
            let (lef, lib) = &w.files[name];
            let sclib = dir.join(format!("{name}.sclib"));
            if sclib.exists() {
                std::fs::remove_file(&sclib)?;
            }
            let mut args = vec![
                "lib".into(),
                "build".into(),
                "--liberty".into(),
                lib.display().to_string(),
                "--tech-lef".into(),
                w.tech_lef.display().to_string(),
                "--cell-lefs".into(),
                lef.display().to_string(),
                "--out".into(),
                sclib.display().to_string(),
            ];
            args.extend(rc.iter().cloned());
            crate::sc_tools::sc(sc, &args)?;
            sclibs.push(sclib);
        }
        Ok(VariantViews {
            sclibs,
            files: w.files,
            black_boxes: w.black_boxes,
            halo_um: w.halo_um,
            channel_um: w.channel_um,
            summaries: w.summaries,
        })
    }
}

/// The LEF and Liberty file of the view `name` in `dir`.
fn view_paths(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
    (
        dir.join(format!("{name}.lef")),
        dir.join(format!("{name}.lib")),
    )
}

/// The generate block and the instance of a view inside a memory module of the ORFS job
/// ([`MacroData::wrapper_bodies`]): the instance of the memory module is the macro of the hand
/// floorplan, and the view is this cell below it (`<module instance>.gen_view.i_view` once
/// flattened).
const VIEW_BLOCK: &str = "gen_view";
const VIEW_INSTANCE: &str = "i_view";

/// The name of the view cell below a memory module instance `name`, as the flat netlist of ORFS
/// has it.
fn view_cell_name(name: &str) -> String {
    format!("{name}.{VIEW_BLOCK}.{VIEW_INSTANCE}")
}

impl MacroData {
    /// The memory modules of the variant `id` with the generate chain that stands in their body
    /// in the ORFS job: a branch for each entry that instantiates the cell of its view when every
    /// parameter has the value of the entry (the compare of the entry, as `SystemVerilog` does it,
    /// with the value as slang prints it), and an elaboration error for a parameter set that has
    /// no entry. The view cell is a black box of `ADDITIONAL_LIBS`; it takes the ports of the
    /// module by name. Every parameter set gets the ports of its own view this way, which one
    /// black-box module cannot have.
    ///
    /// # Errors
    /// The variant has no entry, or a parameter is not `NAME=<literal>`.
    pub(crate) fn wrapper_bodies(&self, id: &str) -> Result<Vec<(String, String)>> {
        let v = self
            .variant
            .iter()
            .find(|v| v.id == id)
            .with_context(|| format!("{MACROS}: variant `{id}` has no black_box"))?;
        let mut out: Vec<(String, String)> = Vec::new();
        for b in &v.black_box {
            let mut conds = Vec::new();
            for p in &b.parameters {
                let (name, value) = p
                    .split_once('=')
                    .with_context(|| format!("{MACROS}: parameter `{p}` is not NAME=VALUE"))?;
                let word = |s: &str| {
                    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                };
                let literal = |c: u8| c.is_ascii_alphanumeric() || c == b'\'' || c == b'_';
                if !word(name) || value.is_empty() || !value.bytes().all(literal) {
                    bail!("{MACROS}: parameter `{p}` is not a name and a literal");
                }
                conds.push(format!("{name} == {value}"));
            }
            let branch = format!(
                "begin : {VIEW_BLOCK}\n    {} {VIEW_INSTANCE} (.*);\n  end",
                b.view.name
            );
            let i = if let Some(i) = out.iter().position(|(m, _)| *m == b.module) {
                i
            } else {
                out.push((b.module.clone(), String::new()));
                out.len() - 1
            };
            let body = &mut out[i].1;
            body.push_str(if body.is_empty() { "  " } else { " else " });
            let _ = write!(body, "if ({}) {branch}", conds.join(" && "));
        }
        for (m, body) in &mut out {
            let _ = write!(
                body,
                " else begin : gen_none\n    $fatal(1, \"{m}: no memory view for this parameter set\");\n  end\n"
            );
        }
        Ok(out)
    }
}

/// The text `source` of a file with the black-box module `module` replaced by a module of the
/// same name, parameters and ports whose body is `body`: the attribute that makes it a black box
/// goes and `body` comes before its `endmodule`.
///
/// # Errors
/// The file has not exactly one definition of the module, or the module is not a black box.
pub(crate) fn replace_black_box(source: &str, module: &str, body: &str) -> Result<String> {
    let mut at = None;
    for (i, _) in source.match_indices("module ") {
        let line_start = source[..i].rfind('\n').map_or(0, |n| n + 1);
        let rest = &source[i + "module ".len()..];
        let ident: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if source[line_start..i].trim().is_empty() && ident == module {
            if at.is_some() {
                bail!("module `{module}` is defined twice");
            }
            at = Some((line_start, i));
        }
    }
    let (line_start, i) = at.with_context(|| format!("no definition of module `{module}`"))?;
    let before = source[..line_start].trim_end();
    let attr = before
        .strip_suffix("*)")
        .and_then(|b| b.rfind("(*").map(|s| (s, &b[s..])))
        .filter(|(_, a)| a.contains("black_box"))
        .with_context(|| format!("module `{module}` is not a black box"))?;
    let end = source[i..]
        .find("endmodule")
        .with_context(|| format!("module `{module}` has no endmodule"))?
        + i;
    let mut out = String::new();
    out.push_str(&before[..attr.0]);
    out.push_str(source[before.len()..i].trim_start_matches([' ', '\t', '\n']));
    out.push_str(&source[i..end]);
    out.push_str(body);
    out.push_str(&source[end..]);
    Ok(out)
}

/// The spec of an entry on a kit: the supply pins of the kit, and its words per row if it has its
/// own.
fn kit_spec(b: &BlackBoxEntry, k: &KitMacros) -> MacroSpec {
    let mut spec = b.view.clone();
    if let Some(p) = &mut spec.pin_names {
        p.power = Some(k.power.clone());
        p.ground = Some(k.ground.clone());
    }
    if let Some(m) = b.kit_mux.get(&k.name) {
        spec.mux = Some(*m);
    }
    spec
}

/// The `black_boxes` param of `elaborate` and `equiv.netlist` for the entries of a variant.
fn black_boxes_param(v: &VariantMacros) -> serde_json::Value {
    serde_json::Value::Array(
        v.black_box
            .iter()
            .map(|b| {
                serde_json::json!({
                    "module": b.module,
                    "parameters": b.parameters,
                    "ignore": v.ignore_parameters,
                    "cell": b.view.name,
                })
            })
            .collect(),
    )
}

/// Checks the kit tables of a macro data file `file`: unique names, lengths that are lengths,
/// a profile that is built in. Shared by the data of the corpora.
pub(crate) fn check_kits(kits: &[KitMacros], file: &str) -> Result<()> {
    let names: Vec<&str> = kits.iter().map(|k| k.name.as_str()).collect();
    if let Some(k) = first_repeat(&names) {
        bail!("{file}: kit `{k}` is given twice");
    }
    for k in kits {
        if !(k.halo_um.is_finite() && k.halo_um >= 0.0) {
            bail!("{file}: kit `{}` has a halo that is not a length", k.name);
        }
        if !k.channel_um.iter().all(|c| c.is_finite() && *c >= 0.0) {
            bail!(
                "{file}: kit `{}` has a channel that is not a length",
                k.name
            );
        }
        Profile::named(&k.profile).with_context(|| format!("{file}: kit `{}`", k.name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = r#"
placer = "hier"

[[kit]]
name = "sky130"
profile = "sky130-openram-v1"
tech_lef = "t.tlef"
halo_um = 10.0
channel_um = [20.0, 30.0]
power = "VPWR"
ground = "VGND"

[[variant]]
id = "a.b"
ignore_parameters = ["Sim"]
[[variant.black_box]]
module = "m"
parameters = ["N=4"]
view = { name = "v4", words = 4, bits = 8, ports = "1rw", write_mask = 0 }
"#;

    fn repo_root() -> PathBuf {
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..")
    }

    /// Only `cva6.default` on sky130 has a hand floorplan; its DEF is a file of the repository
    /// and the corner blockages are the eight rectangles of the data.
    #[test]
    fn cva6_default_on_sky130_has_a_hand_floorplan() {
        let d = MacroData::builtin().unwrap();
        let h = d
            .hand_floorplan("cva6.default", Kit::SKY130, &repo_root())
            .unwrap()
            .expect("cva6.default sky130");
        assert_eq!(h.die_um, [4553.54, 5203.36]);
        assert_eq!(h.core_um, [5.06, 5.44, 4548.48, 5197.92]);
        assert_eq!(h.blockage_rects_um.len(), 8);
        assert_eq!(h.blockage_rects_um[0], [1041.02, 2258.4, 1161.02, 2298.4]);
        assert!(
            h.def.ends_with("floorplans/cva6.default-sky130.def"),
            "{h:?}"
        );
        assert!(
            h.pin_rules
                .ends_with("floorplans/cva6.default-sky130-pins.toml"),
            "{h:?}"
        );
        assert_eq!(h.pin_method.as_deref(), Some("nearest"));
        assert_eq!(
            h.step_knobs.keys().map(String::as_str).collect::<Vec<_>>(),
            ["global", "global_first"]
        );
        for k in h.step_knobs.values() {
            assert_eq!(k["place.global.target_density"].as_float(), Some(0.35));
        }
        for (id, kit) in [
            ("cva6.default", Kit::ASAP7),
            ("cva6.narrow", Kit::SKY130),
            ("no.such", Kit::SKY130),
        ] {
            assert_eq!(
                d.hand_floorplan(id, kit, &repo_root()).unwrap(),
                None,
                "{id}"
            );
        }
    }

    /// A DEF that is not there is an error that names the variant, the kit and the path.
    #[test]
    fn a_missing_floorplan_def_is_an_error() {
        let d = MacroData::builtin().unwrap();
        let err = d
            .hand_floorplan("cva6.default", Kit::SKY130, Path::new("/no/such/root"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("cva6.default"), "{err}");
        assert!(err.contains("sky130"), "{err}");
        assert!(
            err.contains("/no/such/root/bench/corpus/floorplans/"),
            "{err}"
        );
    }

    /// Two floorplans for one kit, or one for a kit the data lacks, stop the parse.
    #[test]
    fn floorplan_data_is_checked() {
        let fp = "[[variant.floorplan]]\nkit = \"sky130\"\ndef = \"a.def\"\npin_rules = \"p.toml\"\ndie_um = [1.0, 2.0]\ncore_um = [0.0, 0.0, 1.0, 2.0]\n[[variant.floorplan.blockage]]\nrect_um = [0.0, 0.0, 1.0, 1.0]\n";
        let ok = MacroData::parse(&format!("{ONE}{fp}")).unwrap();
        assert_eq!(ok.variant[0].floorplan.len(), 1);
        let err = MacroData::parse(&format!("{ONE}{fp}{fp}"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("two floorplans for kit `sky130`"), "{err}");
        let bad = fp.replace("sky130", "asap7");
        let err = MacroData::parse(&format!("{ONE}{bad}"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown kit `asap7`"), "{err}");
        let no_blockage = fp.split("[[variant.floorplan.blockage]]").next().unwrap();
        let err = MacroData::parse(&format!("{ONE}{no_blockage}"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("has no blockage"), "{err}");
        let knobs = "[variant.floorplan.step_knobs.taps]\nx = 1\n";
        let err = MacroData::parse(&format!("{ONE}{fp}{knobs}"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown step `taps`"), "{err}");
    }

    #[test]
    fn the_repository_data_parses() {
        let d = MacroData::builtin().unwrap();
        assert!(d.kit.iter().any(|k| k.name == "sky130"));
    }

    /// The body of a memory module is one branch for each entry, comparing every parameter of
    /// the entry as written in the data, and an elaboration error after the last one.
    #[test]
    fn the_wrapper_body_chooses_the_view_by_parameter_set() {
        let d = MacroData::parse(ONE).unwrap();
        assert_eq!(
            d.wrapper_bodies("a.b").unwrap(),
            [(
                "m".to_owned(),
                "  if (N == 4) begin : gen_view\n    v4 i_view (.*);\n  end else begin : gen_none\n    $fatal(1, \"m: no memory view for this parameter set\");\n  end\n"
                    .to_owned()
            )]
        );
        let e = d.wrapper_bodies("no.such").unwrap_err().to_string();
        assert!(e.contains("no.such"), "{e}");
        for bad in ["W", "W=", "W=a+b", "W=\"none\"", "=4"] {
            let text = ONE.replace("N=4", &bad.replace('"', "\\\""));
            let e = MacroData::parse(&text)
                .unwrap()
                .wrapper_bodies("a.b")
                .unwrap_err()
                .to_string();
            assert!(e.contains(bad), "{bad}: {e}");
        }
    }

    /// The real data of `cva6.default`: a branch for each of the two views, and in each of them
    /// all eight parameters, `ImplKey` as the number slang prints for its string; the module
    /// that takes the body has the same definition as in the stub of the corpus.
    #[test]
    fn the_wrapper_of_cva6_has_a_branch_per_view_on_all_its_parameters() {
        let d = MacroData::builtin().unwrap();
        let bodies = d.wrapper_bodies("cva6.default").unwrap();
        assert_eq!(bodies.len(), 1);
        let (m, body) = &bodies[0];
        assert_eq!(m, "tc_sram_blackbox");
        let conds: Vec<&str> = body.lines().filter(|l| l.contains("if (")).collect();
        assert_eq!(conds.len(), 2, "{body}");
        for c in &conds {
            assert_eq!(c.matches(" == ").count(), 8, "{c}");
            assert!(c.contains("ImplKey == 32'd1852796517"), "{c}");
        }
        assert!(conds[0].contains("DataWidth == 32'd128"), "{body}");
        assert!(body.contains("cva6_sram_256x45 i_view (.*);"), "{body}");
        let stub = std::fs::read_to_string(repo_root().join("bench/corpus/cva6-tc_sram_stubs.sv"))
            .unwrap();
        let out = replace_black_box(&stub, m, body).unwrap();
        assert!(!out.contains("black_box,"), "attribute stays");
        let at = out.find("module tc_sram_blackbox").unwrap();
        assert!(out[at..].contains("cva6_sram_256x128 i_view"), "{out}");
        // The other modules and the rest of the file are as they were.
        assert!(out.contains("module tc_sram_impl"), "{out}");
        assert_eq!(
            out.matches("endmodule").count(),
            stub.matches("endmodule").count()
        );
    }

    /// A module that is not a black box, one that is missing and one that is defined twice are
    /// refused, with the module named.
    #[test]
    fn a_source_that_has_no_black_box_to_replace_is_refused() {
        let e = replace_black_box("module m(); endmodule\n", "m", "x")
            .unwrap_err()
            .to_string();
        assert!(e.contains("`m` is not a black box"), "{e}");
        let e = replace_black_box("module n(); endmodule\n", "m", "x")
            .unwrap_err()
            .to_string();
        assert!(e.contains("no definition of module `m`"), "{e}");
        let twice =
            "(* black_box *)\nmodule m(); endmodule\n(* black_box *)\nmodule m(); endmodule\n";
        let e = replace_black_box(twice, "m", "x").unwrap_err().to_string();
        assert!(e.contains("defined twice"), "{e}");
        let ok = replace_black_box(
            "a\n(* black_box *)\nmodule m #(P=1)();\nendmodule\n",
            "m",
            "  body\n",
        )
        .unwrap();
        assert_eq!(ok, "a\nmodule m #(P=1)();\n  body\nendmodule\n");
    }

    /// Two views of different widths come from two branches, each with its own cell: the cell
    /// of a parameter set has the ports of its own view.
    #[test]
    fn two_parameter_sets_give_two_cells() {
        let two = format!(
            "{ONE}\n[[variant.black_box]]\nmodule = \"m\"\nparameters = [\"N=8\"]\nview = {{ name = \"v8\", words = 8, bits = 16, ports = \"1rw\", write_mask = 0 }}\n"
        );
        let d = MacroData::parse(&two).unwrap();
        let b = &d.wrapper_bodies("a.b").unwrap()[0].1;
        assert!(
            b.contains("if (N == 4) begin : gen_view\n    v4 i_view (.*);\n  end else if (N == 8) begin : gen_view\n    v8 i_view (.*);"),
            "{b}"
        );
    }

    /// The DEF of the hand floorplan of cva6 gives one `place_macro` for each of its 24
    /// components: positions in microns (the DEF has 1000 units per micron), the four
    /// orientations of the file in the names of ORFS, the DEF dividers as the dots of the flat
    /// netlist and the escapes of a bus bit kept.
    #[test]
    fn the_cva6_def_becomes_24_place_macro_lines() {
        let h = MacroData::builtin()
            .unwrap()
            .hand_floorplan("cva6.default", Kit::SKY130, &repo_root())
            .unwrap()
            .unwrap();
        let t = h.orfs_macro_placement().unwrap();
        let lines: Vec<&str> = t.lines().filter(|l| l.starts_with("place_macro")).collect();
        assert_eq!(lines.len(), 24, "{t}");
        assert!(
            lines.contains(&"place_macro -macro_name {i_cva6.gen_cache_wt.i_cache_subsystem.i_cva6_icache.gen_sram\\[2\\].data_sram.genblk1.data_sram.i_tc_sram.gen_blackbox.i_tc_sram_blackbox.gen_view.i_view} -location {5.06 748} -orientation MY -exact"),
            "{t}"
        );
        let count = |o: &str| {
            lines
                .iter()
                .filter(|l| l.contains(&format!("-orientation {o} ")))
                .count()
        };
        // 7 FN, 5 FS, 7 N and 5 S in the file.
        assert_eq!(
            (count("MY"), count("MX"), count("R0"), count("R180")),
            (7, 5, 7, 5)
        );
        assert!(!t.contains('/'), "{t}");
        assert_eq!(h.orfs_die_area(), "0 0 4553.54 5203.36");
        assert_eq!(h.orfs_core_area(), "5.06 5.44 4548.48 5197.92");
    }

    /// A DEF orientation without a name here, a component that is not placed, a file without
    /// components or units are refused with the file and the component.
    #[test]
    fn a_def_that_the_binding_cannot_take_is_refused() {
        let def = |comp: &str| {
            format!(
                "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN d ;\nUNITS DISTANCE MICRONS 2000 ;\nCOMPONENTS 1 ;\n - {comp} ;\nEND COMPONENTS\nEND DESIGN\n"
            )
        };
        let ok = orfs_place_macros(&def("a/b\\[1\\] m + FIXED ( 3000 5000 ) N"), "x.def").unwrap();
        assert!(
            ok.contains(
                "place_macro -macro_name {a.b\\[1\\].gen_view.i_view} -location {1.5 2.5} -orientation R0 -exact"
            ),
            "{ok}"
        );
        let e = orfs_place_macros(&def("a m + FIXED ( 0 0 ) E"), "x.def")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("x.def") && e.contains("`a`") && e.contains("N, S, FN and FS only"),
            "{e}"
        );
        let e = orfs_place_macros(&def("a m + UNPLACED"), "x.def")
            .unwrap_err()
            .to_string();
        assert!(e.contains("`a` is not placed"), "{e}");
        let none = "VERSION 5.8 ;\nDESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\n";
        let e = orfs_place_macros(none, "x.def").unwrap_err().to_string();
        assert!(e.contains("no component"), "{e}");
    }

    /// The exclusions of the pin rules are the arguments of `place_pins`; the rows for every port
    /// are what they and the kit's pin layers say, any other row or table is refused.
    #[test]
    fn the_pin_rules_become_exclusions_and_the_rest_is_refused() {
        let h = MacroData::builtin()
            .unwrap()
            .hand_floorplan("cva6.default", Kit::SKY130, &repo_root())
            .unwrap()
            .unwrap();
        let layers = (
            &["met3".to_owned()][..],
            &["met2".to_owned(), "met4".to_owned()][..],
        );
        assert_eq!(
            h.orfs_pin_args(layers).unwrap(),
            "-exclude top:0-1877 -exclude top:2677-4553.54 -exclude bottom:0-4553.54 -exclude left:0-5203.36 -exclude right:0-5203.36"
        );
        let die = [10.0, 20.0];
        let lay = (&["h".to_owned()][..], &["v".to_owned()][..]);
        let ex = |edge: &str, a: f64, b: f64| {
            format!("[[exclude]]\nedge = \"{edge}\"\nfrom_um = {a:?}\nto_um = {b:?}\n")
        };
        let rest = format!(
            "{}{}{}",
            ex("bottom", 0.0, 10.0),
            ex("left", 0.0, 20.0),
            ex("right", 0.0, 20.0)
        );
        let region = "[[region]]\nports = [\"*\"]\nedge = \"top\"\nfrom_um = 3.0\nto_um = 6.0\n[[layer]]\nports = [\"*\"]\nlayers = [\"v\"]\n";
        let top = format!("{}{}", ex("top", 0.0, 3.0), ex("top", 6.0, 10.0));
        assert_eq!(
            orfs_pin_args(&format!("{region}{top}{rest}"), "p.toml", die, lay).unwrap(),
            "-exclude top:0-3 -exclude top:6-10 -exclude bottom:0-10 -exclude left:0-20 -exclude right:0-20"
        );
        // The exclusions leave more of the top edge than the region: ORFS would place pins there.
        let wide = format!(
            "{region}{}{}{rest}",
            ex("top", 0.0, 2.5),
            ex("top", 6.0, 10.0)
        );
        let e = orfs_pin_args(&wide, "p.toml", die, lay)
            .unwrap_err()
            .to_string();
        assert!(e.contains("p.toml") && e.contains("top edge"), "{e}");
        // An edge without a region that the exclusions do not close.
        let open = format!(
            "{region}{top}{}{}",
            ex("bottom", 0.0, 10.0),
            ex("left", 0.0, 20.0)
        );
        let e = orfs_pin_args(&open, "p.toml", die, lay)
            .unwrap_err()
            .to_string();
        assert!(e.contains("right edge"), "{e}");
        // The layers of the file are not those of the kit for the edge.
        let e = orfs_pin_args(
            &format!("{region}{top}{rest}"),
            "p.toml",
            die,
            (&["h".to_owned()], &["w".to_owned()]),
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("not those of the kit") && e.contains("top edge"),
            "{e}"
        );
        let named = region.replace("\"*\"", "\"a\", \"b\"");
        let e = orfs_pin_args(&format!("{named}{top}{rest}"), "p.toml", die, lay)
            .unwrap_err()
            .to_string();
        assert!(e.contains("p.toml") && e.contains("named ports"), "{e}");
        let e = orfs_pin_args("[[mirror]]\nports = [\"a\", \"b\"]\n", "p.toml", die, lay)
            .unwrap_err()
            .to_string();
        assert!(e.contains("`mirror`") && e.contains("no equivalent"), "{e}");
        let e = orfs_pin_args(&ex("middle", 1.0, 2.0), "p.toml", die, lay)
            .unwrap_err()
            .to_string();
        assert!(e.contains("edge `middle`"), "{e}");
    }

    /// The macros that ORFS leaves where the DEF puts them pass; a moved, turned or missing one
    /// is named with both places. A mutation that drops the orientation or the position from the
    /// comparison fails the second assert.
    #[test]
    fn a_moved_macro_is_named() {
        let def = |at: &str, orient: &str| {
            format!(
                "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 2 ;\n - a/m\\[0\\] ram + FIXED ( {at} ) {orient} ;\n - b ram + FIXED ( 7000 8000 ) N ;\nEND COMPONENTS\nEND DESIGN\n"
            )
        };
        let hand = def("1000 2000", "FN");
        let placed = |at: &str, orient: &str| {
            def(at, orient)
                .replace("a/m\\[0\\] ram", "a/m\\[0\\].gen_view.i_view ram")
                .replace(" - b ram", " - b.gen_view.i_view ram")
        };
        let same = macros_moved(&hand, &placed("1000 2000", "FN")).unwrap();
        assert_eq!(same, Vec::<String>::new());
        let m = macros_moved(&hand, &placed("1000 2001", "FN")).unwrap();
        assert_eq!(m.len(), 1, "{m:?}");
        assert!(
            m[0].starts_with(
                "a.m[0].gen_view.i_view: hand Some((1.0, 2.0, Fn)), placed Some((1.0, 2.001, Fn))"
            ),
            "{m:?}"
        );
        let m = macros_moved(&hand, &placed("1000 2000", "N")).unwrap();
        assert_eq!(m.len(), 1, "{m:?}");
        let gone = placed("1000 2000", "FN").replace(" - b.gen_view.i_view ram", " - c ram");
        let m = macros_moved(&hand, &gone).unwrap();
        assert!(
            m.iter()
                .any(|x| x.starts_with("b.gen_view.i_view: not in the placed DEF")),
            "{m:?}"
        );
    }

    /// The view files that the judge of a run reads are those that `write_views` wrote, in the
    /// order of its entries (the one naming of the files), for a variant with views only.
    #[test]
    fn the_view_files_are_those_that_write_views_writes() {
        let d = MacroData::builtin().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let w = d
            .write_views("cva6.default", Kit::ASAP7, dir.path())
            .unwrap();
        let want: Vec<(PathBuf, PathBuf)> = w.order.iter().map(|n| w.files[n].clone()).collect();
        let got = d.view_files("cva6.default", dir.path());
        assert_eq!(got, want);
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|(a, b)| a.is_file() && b.is_file()));
        assert_eq!(d.view_files("ibex.minimal", dir.path()).len(), 0);
    }

    #[test]
    fn entries_give_the_black_boxes_param() {
        let d = MacroData::parse(ONE).unwrap();
        assert!(d.has_views("a.b"));
        assert!(!d.has_views("a.c"));
        assert_eq!(
            black_boxes_param(&d.variant[0]),
            serde_json::json!([
                {"module": "m", "parameters": ["N=4"], "ignore": ["Sim"], "cell": "v4"}
            ])
        );
    }

    #[test]
    fn the_kit_gives_the_supply_pins_and_the_words_per_row() {
        let d = MacroData::builtin().unwrap();
        let asap7 = d.kit.iter().find(|k| k.name == "asap7").expect("asap7");
        assert_eq!(
            (asap7.power.as_str(), asap7.ground.as_str()),
            ("VDD", "VSS")
        );
        assert_eq!(asap7.profile, "asap7-fakeram2-v1");
        let sky = d.kit.iter().find(|k| k.name == "sky130").unwrap();
        let v = d.variant.iter().find(|v| v.id == "cva6.default").unwrap();
        let tag = v
            .black_box
            .iter()
            .find(|b| b.view.name == "cva6_sram_256x45")
            .unwrap();
        let pins = |s: MacroSpec| s.pin_names.unwrap();
        assert_eq!(pins(kit_spec(tag, asap7)).power.as_deref(), Some("VDD"));
        assert_eq!(pins(kit_spec(tag, sky)).ground.as_deref(), Some("VGND"));
        assert_eq!(kit_spec(tag, asap7).mux, Some(2));
        assert_eq!(kit_spec(tag, sky).mux, Some(1));
    }

    /// Every view of the corpus generates on every kit: the pins fit and it is in the envelope.
    #[test]
    fn the_views_of_the_corpus_generate_on_each_kit() {
        let d = MacroData::builtin().unwrap();
        let tech = Tech {
            site_w: 460,
            row_h: 2720,
            vertical: (460, 230),
            horizontal: (680, 340),
        };
        let mut sizes = BTreeMap::new();
        for k in &d.kit {
            let p = Profile::named(&k.profile).unwrap();
            for v in &d.variant {
                for b in &v.black_box {
                    let g = generate(&kit_spec(b, k), &p, &tech, false)
                        .unwrap_or_else(|e| panic!("{} {}: {e:#}", k.name, b.view.name));
                    if v.id == "pulp_c910.default" {
                        // The memories of C910 are small and have a bit write mask: some are
                        // outside the envelope of a profile (a model extrapolation, a warning).
                        assert!(
                            g.warnings.iter().all(|w| w.contains("extrapolated")),
                            "{} {}: {:?}",
                            k.name,
                            b.view.name,
                            g.warnings
                        );
                    } else {
                        assert_eq!(g.warnings, Vec::<String>::new(), "{}", b.view.name);
                    }
                    sizes.insert((k.name.clone(), b.view.name.clone()), g.summary);
                }
            }
        }
        let size = |k: &str, v: &str| sizes[&(k.to_owned(), v.to_owned())].clone();
        // The sizes of the rules of FakeRAM2.0: 256x128 as published, 256x45 and 512x64 by them.
        assert!(size("asap7", "cva6_sram_256x128").contains("16.72 x 84 um"));
        assert!(size("asap7", "cva6_sram_256x45").contains("11.78 x 42 um"));
        assert!(size("asap7", "snitch_sram_512x64").contains("16.72 x 84 um"));
    }

    #[test]
    fn bad_data_is_refused() {
        let twice = format!("{ONE}\n[[variant]]\nid = \"a.b\"\nblack_box = []\n");
        let e = MacroData::parse(&twice).unwrap_err().to_string();
        assert!(e.contains("variant `a.b` is given twice"), "{e}");
        let empty = ONE.replace(
            "id = \"a.b\"",
            "id = \"a.b\"\nblack_box = []\n[[variant]]\nid = \"a.c\"",
        );
        let e = MacroData::parse(&empty).unwrap_err().to_string();
        assert!(e.contains("variant `a.b` has no black_box"), "{e}");
        let clash = format!(
            "{ONE}\n[[variant]]\nid = \"a.c\"\n[[variant.black_box]]\nmodule = \"m\"\nparameters = []\nview = {{ name = \"v4\", words = 8, bits = 8, ports = \"1rw\", write_mask = 0 }}\n"
        );
        let e = MacroData::parse(&clash).unwrap_err().to_string();
        assert!(e.contains("view `v4` has two different specs"), "{e}");
        let halo = ONE.replace("halo_um = 10.0", "halo_um = -1.0");
        let e = MacroData::parse(&halo).unwrap_err().to_string();
        assert!(e.contains("halo that is not a length"), "{e}");
    }
}
