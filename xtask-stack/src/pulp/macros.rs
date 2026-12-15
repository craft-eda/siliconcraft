//! The memory macros of the corpus: the black boxes of a variant and the views that stand for
//! them.
//!
//! `bench/corpus/pulp-macros.toml` is corpus data, written by us as users of the tools: per
//! kit the profile of the SRAM view generator, the technology LEF it reads, the supply pins and
//! the halo of a macro; per variant one entry per parameter set of a black-box module, with the
//! parameter values that select it and the view spec of `cargo xtask sram gen` that stands for
//! it. The tools hold no rule that maps a parameter set to a view. A variant with an entry has views,
//! so the manifest gives it the `pnr` target (`manifest::applicable`), and `bench corpus pnr`
//! generates its views (`views`), builds one library per view and passes the entries to
//! `elaborate` as `black_boxes`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::kit::Kit;
use crate::sram::{MacroSpec, Profile, Tech, first_repeat, generate};

/// The steps that a hand floorplan gives knobs: the two global placements.
const KNOB_STEPS: [&str; 2] = ["global_first", "global"];

/// The file of the macro data, relative to the repository root.
pub(crate) const MACROS: &str = "bench/corpus/pulp-macros.toml";

/// The macro data, read at build time so that the manifest is a function of the package and of
/// this file only.
const MACROS_TOML: &str = include_str!("../../../bench/corpus/pulp-macros.toml");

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
        let name = kit_name(kit);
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

    /// Whether the variant has views.
    pub(crate) fn has_views(&self, id: &str) -> bool {
        self.variant.iter().any(|v| v.id == id)
    }

    /// Generates the views of the variant `id` on `kit` into `dir`, builds one library per
    /// view with `siliconcraft` and gives the param and files the flow needs.
    pub(crate) fn views(&self, id: &str, kit: Kit, sc: &Path, dir: &Path) -> Result<VariantViews> {
        self.views_in(id, kit, Some(sc), dir)
    }

    /// The views of the variant `id` that an earlier [`MacroData::views`] wrote to `dir` (the
    /// folder of a frozen checkpoint): nothing is written or built, so arms that read one
    /// folder at the same time never meet in a file.
    ///
    /// # Errors
    /// A view file of the variant is not in `dir`.
    pub(crate) fn frozen_views(&self, id: &str, kit: Kit, dir: &Path) -> Result<VariantViews> {
        self.views_in(id, kit, None, dir)
    }

    fn views_in(&self, id: &str, kit: Kit, sc: Option<&Path>, dir: &Path) -> Result<VariantViews> {
        let name = kit_name(kit);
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
        let kit_dir = match kit {
            Kit::Sky130 => {
                PathBuf::from(std::env::var_os("SC_ORFS").context("SC_ORFS is not set")?)
            }
            Kit::Asap7 | Kit::Asap7Mvt => {
                PathBuf::from(std::env::var_os("SC_ASAP7").context("SC_ASAP7 is not set")?)
            }
        };
        let tlef = kit_dir.join(&k.tech_lef);
        let config =
            std::fs::read_to_string(crate::workspace_root().join(crate::ref_synth::CONFIG))?;
        let rc = super::kit::rc_args(&config, kit)?;
        let tech = Tech::from_lef(&tlef, &profile)?;
        if sc.is_some() {
            std::fs::create_dir_all(dir)?;
        }
        let mut files = BTreeMap::new();
        let mut sclibs = Vec::new();
        let mut summaries = Vec::new();
        for b in &v.black_box {
            let spec = kit_spec(b, k);
            let spec = &spec;
            if files.contains_key(&spec.name) {
                continue;
            }
            let lef = dir.join(format!("{}.lef", spec.name));
            let lib = dir.join(format!("{}.lib", spec.name));
            let sclib = dir.join(format!("{}.sclib", spec.name));
            let Some(sc) = sc else {
                for f in [&lef, &lib, &sclib] {
                    if !f.is_file() {
                        bail!(
                            "{} is not in the freeze folder: freeze the variant again with --freeze-search",
                            f.display()
                        );
                    }
                }
                sclibs.push(sclib);
                files.insert(spec.name.clone(), (lef, lib));
                continue;
            };
            let views = generate(spec, &profile, &tech, false)
                .with_context(|| format!("{id}: view `{}`", spec.name))?;
            std::fs::write(&lef, &views.lef)?;
            std::fs::write(&lib, &views.lib)?;
            if sclib.exists() {
                std::fs::remove_file(&sclib)?;
            }
            let mut args = vec![
                "lib".into(),
                "build".into(),
                "--liberty".into(),
                lib.display().to_string(),
                "--tech-lef".into(),
                tlef.display().to_string(),
                "--cell-lefs".into(),
                lef.display().to_string(),
                "--out".into(),
                sclib.display().to_string(),
            ];
            args.extend(rc.iter().cloned());
            crate::ref_designs::sc(sc, &args)?;
            summaries.push(views.summary);
            summaries.extend(views.warnings);
            sclibs.push(sclib);
            files.insert(spec.name.clone(), (lef, lib));
        }
        Ok(VariantViews {
            sclibs,
            files,
            black_boxes: black_boxes_param(v),
            halo_um: k.halo_um,
            channel_um: k.channel_um,
            summaries,
        })
    }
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

/// The name of a kit in the data, as `--kit` names it.
pub(crate) fn kit_name(kit: Kit) -> &'static str {
    match kit {
        Kit::Sky130 => "sky130",
        Kit::Asap7 | Kit::Asap7Mvt => "asap7",
    }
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
            .hand_floorplan("cva6.default", Kit::Sky130, &repo_root())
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
            ("cva6.default", Kit::Asap7),
            ("cva6.narrow", Kit::Sky130),
            ("no.such", Kit::Sky130),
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
            .hand_floorplan("cva6.default", Kit::Sky130, Path::new("/no/such/root"))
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
