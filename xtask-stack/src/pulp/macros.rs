//! The memory macros of the corpus: the black boxes of a variant and the views that stand for
//! them.
//!
//! `bench/corpus/pulp-macros.toml` is corpus data, written by us as users of the tools: per
//! kit the profile of the SRAM view generator, the technology LEF it reads and the halo of a
//! macro; per variant one entry per parameter set of a black-box module, with the parameter
//! values that select it and the view spec of `cargo xtask sram gen` that stands for it. The
//! tools hold no rule that maps a parameter set to a view. A variant with an entry has views,
//! so the manifest gives it the `pnr` target (`manifest::applicable`), and `bench corpus pnr`
//! generates its views (`views`), builds one library per view and passes the entries to
//! `synth.elaborate` as `black_boxes`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::kit::Kit;
use crate::sram::{MacroSpec, first_repeat};
use crate::sram::{Profile, Tech, generate};

/// The file of the macro data, relative to the repository root.
pub(crate) const MACROS: &str = "bench/corpus/pulp-macros.toml";

/// The macro data, read at build time so that the manifest is a function of the package and of
/// this file only.
const MACROS_TOML: &str = include_str!("../../../bench/corpus/pulp-macros.toml");

/// The macro data file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MacroData {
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
    /// The profile of the view generator; the generator has one built-in profile.
    pub profile: String,
    /// The technology LEF the generator reads its site and pin tracks from, relative to the
    /// directory of the kit (`SC_SKY130_HD`).
    pub tech_lef: String,
    /// The halo around each macro, in microns.
    pub halo_um: f64,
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
}

/// One parameter set of a black-box module and its view.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlackBoxEntry {
    /// The module definition.
    pub module: String,
    /// The parameter values that select this entry, `NAME=VALUE` as slang prints the value.
    pub parameters: Vec<String>,
    /// The view spec (a `[[macro]]` of `cargo xtask sram gen`).
    pub view: MacroSpec,
    /// Generate the view when it is more than a factor of two outside the envelope of the
    /// profile (`sram gen --force`); the entry says why.
    #[serde(default)]
    pub force: bool,
}

/// The views of a variant on a kit, ready for the flow.
#[derive(Debug)]
pub(crate) struct VariantViews {
    /// One compiled library per view, for `lib.load`.
    pub sclibs: Vec<PathBuf>,
    /// The LEF and Liberty file of each view, by cell name.
    pub files: BTreeMap<String, (PathBuf, PathBuf)>,
    /// The `black_boxes` param of `synth.elaborate`.
    pub black_boxes: serde_json::Value,
    /// The halo of the kit, in microns.
    pub halo_um: f64,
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
        let kits: Vec<&str> = d.kit.iter().map(|k| k.name.as_str()).collect();
        if let Some(k) = first_repeat(&kits) {
            bail!("{MACROS}: kit `{k}` is given twice");
        }
        for k in &d.kit {
            if !(k.halo_um.is_finite() && k.halo_um >= 0.0) {
                bail!("{MACROS}: kit `{}` has a halo that is not a length", k.name);
            }
        }
        let ids: Vec<&str> = d.variant.iter().map(|v| v.id.as_str()).collect();
        if let Some(id) = first_repeat(&ids) {
            bail!("{MACROS}: variant `{id}` is given twice");
        }
        let mut views: BTreeMap<&str, &MacroSpec> = BTreeMap::new();
        for v in &d.variant {
            if v.black_box.is_empty() {
                bail!("{MACROS}: variant `{}` has no black_box", v.id);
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

    /// Whether the variant has views.
    pub(crate) fn has_views(&self, id: &str) -> bool {
        self.variant.iter().any(|v| v.id == id)
    }

    /// Generates the views of the variant `id` on `kit` into `dir`, builds one library per
    /// view with `sc` and gives the param and files the flow needs.
    pub(crate) fn views(&self, id: &str, kit: Kit, sc: &Path, dir: &Path) -> Result<VariantViews> {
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
        let profile = Profile::builtin();
        if k.profile != profile.profile.name {
            bail!(
                "{MACROS}: kit `{name}` names the profile `{}`; the built-in profile is `{}`",
                k.profile,
                profile.profile.name
            );
        }
        let kit_dir = match kit {
            Kit::Sky130 => {
                PathBuf::from(std::env::var_os("SC_SKY130_HD").context("SC_SKY130_HD is not set")?)
            }
            Kit::Asap7 => {
                PathBuf::from(std::env::var_os("SC_ASAP7").context("SC_ASAP7 is not set")?)
            }
        };
        let tlef = kit_dir.join(&k.tech_lef);
        let tech = Tech::from_lef(&tlef, &profile)?;
        std::fs::create_dir_all(dir)?;
        let mut files = BTreeMap::new();
        let mut sclibs = Vec::new();
        let mut summaries = Vec::new();
        for b in &v.black_box {
            let spec = &b.view;
            if files.contains_key(&spec.name) {
                continue;
            }
            let views = generate(spec, &profile, &tech, b.force)
                .with_context(|| format!("{id}: view `{}`", spec.name))?;
            let lef = dir.join(format!("{}.lef", spec.name));
            let lib = dir.join(format!("{}.lib", spec.name));
            std::fs::write(&lef, &views.lef)?;
            std::fs::write(&lib, &views.lib)?;
            let sclib = dir.join(format!("{}.sclib", spec.name));
            if sclib.exists() {
                std::fs::remove_file(&sclib)?;
            }
            crate::ref_designs::sc(
                sc,
                &[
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
                ],
            )?;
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
            summaries,
        })
    }
}

/// The `black_boxes` param of `synth.elaborate` for the entries of a variant.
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

/// The name of a kit in the data, as `--kit` names it.
fn kit_name(kit: Kit) -> &'static str {
    match kit {
        Kit::Sky130 => "sky130",
        Kit::Asap7 => "asap7",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = r#"
[[kit]]
name = "sky130"
profile = "sky130-openram-v1"
tech_lef = "t.tlef"
halo_um = 10.0

[[variant]]
id = "a.b"
ignore_parameters = ["Sim"]
[[variant.black_box]]
module = "m"
parameters = ["N=4"]
view = { name = "v4", words = 4, bits = 8, ports = "1rw", write_mask = 0 }
"#;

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
