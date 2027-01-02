//! The chip floorplan of `bench corpus pnr`.
//!
//! A variant of the rtl-bench corpus that has a row in `bench/corpus/rtl-bench-floorplan.toml` is
//! taken through the synthesis steps of the corpus flow and then through the floorplan of a chip:
//! `design.flatten`, `floorplan.init` with the explicit die and core of the row, the pad rule
//! file of the row (`floorplan.pin_rules`, `floorplan.place_pads`, `floorplan.finish_io`), the
//! macros of the variant (`floorplan.place_macros` and the halos), the tap cells, the power grid
//! with the core ring and the pad straps, `floorplan.pdn_check`, `floorplan.pin_check` and the
//! DEF. The flow ends there: global placement and the steps after it are not part of it.
//!
//! The row is corpus data, written by hand, with the reason of each number in the file.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use craft_api::knob::{KnobValues, Knobs as _};
use sc_app::PdnKnobs;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::kit::{Kit, TapKit};
use super::super::rtl_macros::RtlMacroData;
use super::{FloorplanRecord, MacroRecord, Variant};

/// The file of the floorplan rows, relative to the repository root.
pub(crate) const FLOORPLAN: &str = "bench/corpus/rtl-bench-floorplan.toml";

/// The floorplan data, read at build time so that a test can check it.
const FLOORPLAN_TOML: &str = include_str!("../../../../bench/corpus/rtl-bench-floorplan.toml");

/// The floorplan data file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChipData {
    /// One row per variant and kit.
    pub variant: Vec<ChipRow>,
}

/// The floorplan of one variant on one kit.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChipRow {
    /// `design.variant`.
    pub id: String,
    /// The kit, as `--kit` names it.
    pub kit: String,
    /// The pad rule file (`floorplan.pin_rules`), relative to the repository root.
    pub pin_rules: String,
    /// The die, from the origin, in microns.
    pub die_um: [f64; 2],
    /// The core `[x0, y0, x1, y1]`, in microns.
    pub core_um: [f64; 4],
    /// The automatic macro placer.
    pub placer: String,
    /// The width of the bands of the core ring, in microns, on both directions.
    pub ring_width_um: f64,
    /// The gap between the bands of two nets of the core ring, in microns.
    pub ring_spacing_um: f64,
    /// From the core edge to the inner edge of the first band, in microns.
    pub ring_offset_um: f64,
    /// The layer and the width of the straps from the core supply pads to the ring.
    pub pad_strap_layer: String,
    /// The width of the pad straps in microns.
    pub pad_strap_width_um: f64,
    /// Why these numbers.
    pub reason: String,
}

impl ChipData {
    /// The data of the repository.
    pub(crate) fn builtin() -> Result<ChipData> {
        ChipData::parse(FLOORPLAN_TOML)
    }

    /// Parses and checks the data: one row per variant and kit, a reason on every row.
    pub(crate) fn parse(text: &str) -> Result<ChipData> {
        let d: ChipData = toml::from_str(text).with_context(|| format!("bad {FLOORPLAN}"))?;
        for (i, r) in d.variant.iter().enumerate() {
            if d.variant[..i]
                .iter()
                .any(|o| o.id == r.id && o.kit == r.kit)
            {
                bail!("{FLOORPLAN}: `{}` on {} is given twice", r.id, r.kit);
            }
            if r.reason.trim().is_empty() {
                bail!("{FLOORPLAN}: `{}` on {} has no reason", r.id, r.kit);
            }
        }
        Ok(d)
    }

    /// The row of `id` on `kit`, if there is one.
    pub(crate) fn row(&self, id: &str, kit: Kit) -> Option<&ChipRow> {
        let name = kit.id();
        self.variant.iter().find(|r| r.id == id && r.kit == name)
    }
}

/// The floorplan of a run, kept in the floorplan record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChipRecord {
    /// The die in microns.
    pub die_um: [f64; 2],
    /// The core in microns.
    pub core_um: [f64; 4],
    /// The pad rule file, absolute.
    pub pin_rules: PathBuf,
    /// The ring and the pad straps.
    pub ring_width_um: f64,
    /// The gap between the bands of two nets.
    pub ring_spacing_um: f64,
    /// From the core edge to the inner edge of the first band.
    pub ring_offset_um: f64,
    /// The layer of the pad straps.
    pub pad_strap_layer: String,
    /// The width of the pad straps.
    pub pad_strap_width_um: f64,
}

/// The floorplan steps after the synthesis steps. `place_macros` and `halos` are only in a flow
/// of a variant with macros ([`steps`]).
const CHIP_STEPS: [(&str, &str); 15] = [
    ("flatten", "design.flatten"),
    ("floorplan", "floorplan.init"),
    ("pin_rules", "floorplan.pin_rules"),
    ("place_pads", "floorplan.place_pads"),
    ("finish_io", "floorplan.finish_io"),
    ("place_macros", "floorplan.place_macros"),
    ("halos", "floorplan.macro_halos"),
    ("taps", "floorplan.tapcells"),
    ("supply", "floorplan.supply_nets"),
    ("pdn_plan", "floorplan.pdn_plan"),
    ("pdn", "floorplan.pdn"),
    ("pdn_check", "floorplan.pdn_check"),
    ("pin_check", "floorplan.pin_check"),
    ("timing_flat", "timing.drc"),
    ("def", "io.write_def"),
];

/// The floorplan steps of a flow, with the macro steps when the variant has macros.
pub(super) fn steps(macros: bool) -> Vec<(&'static str, &'static str)> {
    CHIP_STEPS
        .iter()
        .filter(|(p, _)| macros || !matches!(*p, "place_macros" | "halos"))
        .copied()
        .collect()
}

/// Every floorplan step with its command, for the checks over all steps.
#[cfg(test)]
pub(super) fn all_steps() -> Vec<(&'static str, &'static str)> {
    CHIP_STEPS.to_vec()
}

/// True when `step` is a step of the chip floorplan.
pub(super) fn is_step(step: &str) -> bool {
    CHIP_STEPS.iter().any(|(p, _)| *p == step)
}

/// The parameters of a floorplan step, or `None` for a step that takes the ones of the pulp flow.
pub(super) fn params(
    fp: &FloorplanRecord,
    tap: &TapKit,
    path: &str,
    command: &str,
) -> Result<Option<Value>> {
    let Some(c) = &fp.chip else {
        return Ok(None);
    };
    Ok(Some(match (path, command) {
        ("floorplan", "floorplan.init") => {
            let mut p = json!({
                "die_um": c.die_um,
                "core_um": c.core_um,
                "site": fp.site,
                "io_layers_horizontal": fp.io_layers_horizontal,
                "io_layers_vertical": fp.io_layers_vertical,
                "pins": "none",
            });
            if !fp.tracks.is_empty() {
                p["tracks"] = serde_json::to_value(&fp.tracks)?;
            }
            if fp.macros.is_some() {
                p["macros"] = json!("movable");
            }
            p
        }
        (_, "floorplan.pin_rules") => json!({"file": c.pin_rules}),
        (_, "floorplan.place_pads" | "floorplan.pdn_check" | "floorplan.pin_check") => {
            json!({"require": "clean"})
        }
        (_, "floorplan.pdn_plan") => {
            // The chip plan builds on the `pdn` knobs: a kit plan of its own is not read.
            if let Some(plan) = fp.pdn.as_ref().map(|k| &k.plan)
                && plan.as_object().is_none_or(|o| !o.is_empty())
            {
                bail!(
                    "the chip plan is built from the `pdn` knobs: the plan of the kit must be empty"
                );
            }
            grid_plan(c, fp.macros.is_some(), &fp.extra_sets)?
        }
        (_, "floorplan.tapcells") => tap.params(),
        (_, "floorplan.supply_nets") => json!({
            "nets": fp.pdn.as_ref().map(|k| k.supply_nets.clone())
        }),
        (_, "floorplan.place_macros") => json!({
            "placer": fp.macros.as_ref().and_then(|m| m.placer.clone()),
            "halo_um": fp.macros.as_ref().map(|m| m.halo_um),
            "channel_um": fp.macros.as_ref().and_then(|m| m.channel_um),
        }),
        (_, "floorplan.macro_halos") => json!({
            "halo_um": fp.macros.as_ref().map(|m| m.halo_um)
        }),
        // The constraints are read and resolved again on the flat design: the timer is built and
        // the design rules are counted without wires, as the synthesis steps do.
        (_, "timing.drc") => json!({"nets": "all"}),
        (_, "io.write_def") => {
            json!({"out": "out/placed.def", "def_version": "5.8", "special_via_form": "path"})
        }
        _ => return Ok(None),
    }))
}

/// The `pdn` knobs of the run: the defaults (the plan of the open sky130 reference flow) and the
/// `pdn.*` values among the `--set` arguments `sets`.
fn pdn_knobs(sets: &[String]) -> Result<PdnKnobs> {
    let mut kv = KnobValues::new();
    for d in PdnKnobs::defs() {
        kv.insert(d.name.clone(), d.default.clone());
    }
    for arg in sets.iter().filter(|a| a.trim_start().starts_with("pdn.")) {
        let (name, value) =
            craft_cmd_base::parse_set(arg).map_err(|d| anyhow::anyhow!("{}", d.message))?;
        if !PdnKnobs::defs().iter().any(|d| d.name == name) {
            bail!("`--set {arg}`: `{name}` is not a `pdn` knob");
        }
        kv.insert(name, value);
    }
    PdnKnobs::from_values(&kv).map_err(|d| anyhow::anyhow!("{}", d.message))
}

/// The plan of the grid of a chip: the plan of the `pdn` knobs of the run (follow pins, straps on
/// two layers; [`pdn_knobs`]), the core ring on the layers of the straps, the straps from the
/// core supply pads to the ring and, for a chip with macros, the pins of the macros. The
/// strategies come in the order that lets the straps of the grid run to the ring, the pad straps
/// land on it and the pins of the macros meet the straps.
fn grid_plan(c: &ChipRecord, macros: bool, sets: &[String]) -> Result<Value> {
    let k = pdn_knobs(sets)?;
    let layer = |i: usize| -> Result<&String> {
        k.layers
            .get(i)
            .with_context(|| format!("the knob pdn.layers has no layer {i}"))
    };
    let (rail, v_layer, h_layer) = (layer(0)?, layer(1)?, layer(2)?);
    let mut patterns = vec![
        json!({"name": "rails", "kind": "rails", "layer": rail}),
        json!({"name": "straps_v", "kind": "straps", "layer": v_layer, "direction": "vertical",
               "width_um": k.v_width_um, "spacing_um": k.v_spacing_um, "pitch_um": k.v_pitch_um,
               "offset_um": k.v_offset_um}),
        json!({"name": "straps_h", "kind": "straps", "layer": h_layer, "direction": "horizontal",
               "width_um": k.h_width_um, "spacing_um": k.h_spacing_um, "pitch_um": k.h_pitch_um,
               "offset_um": k.h_offset_um}),
        json!({"name": "core_ring", "kind": "ring",
               "layers": {"horizontal": h_layer, "vertical": v_layer},
               "widths_um": {"horizontal": c.ring_width_um, "vertical": c.ring_width_um},
               "spacing_um": c.ring_spacing_um, "offset_um": c.ring_offset_um}),
        json!({"name": "pad_straps", "kind": "pad_straps", "layer": c.pad_strap_layer,
               "width_um": c.pad_strap_width_um}),
    ];
    let mut order = vec!["rails", "core_ring", "straps_v", "straps_h", "pad_straps"];
    if macros {
        patterns.push(json!({"name": "macro_pins", "kind": "macro_pins"}));
        order.push("macro_pins");
    }
    let strategies: Vec<Value> = order
        .iter()
        .map(|n| json!({"name": n, "pattern": n}))
        .collect();
    Ok(json!({"patterns": patterns, "strategies": strategies}))
}

/// The chip floorplan of a row, with the absolute path of its pad rule file.
///
/// # Errors
/// The pad rule file does not exist.
pub(super) fn chip_record(root: &Path, row: &ChipRow) -> Result<ChipRecord> {
    let rules = root.join(&row.pin_rules);
    if !rules.is_file() {
        bail!(
            "{FLOORPLAN}: the pad rule file {} does not exist",
            rules.display()
        );
    }
    Ok(ChipRecord {
        die_um: row.die_um,
        core_um: row.core_um,
        pin_rules: rules,
        ring_width_um: row.ring_width_um,
        ring_spacing_um: row.ring_spacing_um,
        ring_offset_um: row.ring_offset_um,
        pad_strap_layer: row.pad_strap_layer.clone(),
        pad_strap_width_um: row.pad_strap_width_um,
    })
}

/// The macros of a chip: the modules of the stub rows of the variant. The pad cells of an adapter
/// are black boxes too, and are no macro. `kit_libs` is the number of libraries of the kit, which
/// the libraries of the macros follow.
///
/// # Errors
/// The kit has no macro data.
pub(super) fn macro_record(
    kit: Kit,
    row: &ChipRow,
    v: &Variant,
    libs: &super::super::synth::FlowLibs,
    kit_libs: usize,
) -> Result<Option<MacroRecord>> {
    let data = RtlMacroData::builtin()?;
    let k = data
        .kit
        .iter()
        .find(|k| k.name == kit.technology())
        .with_context(|| format!("no kit {} in the macro data", kit.id()))?;
    let macro_modules: Vec<&str> = data
        .variant
        .iter()
        .filter(|r| r.id == v.id)
        .flat_map(|r| r.module.iter().map(|m| m.module.as_str()))
        .collect();
    let has_macros = libs.black_boxes.as_ref().is_some_and(|b| {
        b.as_array().is_some_and(|l| {
            l.iter().any(|b| {
                b.get("module")
                    .and_then(Value::as_str)
                    .is_some_and(|m| macro_modules.contains(&m))
            })
        })
    });
    if !has_macros {
        return Ok(None);
    }
    let with = |ext: &str| -> Vec<PathBuf> {
        libs.sclibs[kit_libs.min(libs.sclibs.len())..]
            .iter()
            .map(|p| p.with_extension(ext))
            .filter(|p| p.is_file())
            .collect()
    };
    Ok(Some(MacroRecord {
        halo_um: k.halo_um,
        lefs: with("lef"),
        libertys: with("lib"),
        placement: None,
        placer: Some(row.placer.clone()),
        channel_um: Some(k.channel_um),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_parses_and_every_row_has_its_pad_rule_file() {
        let d = ChipData::builtin().unwrap();
        assert!(!d.variant.is_empty());
        for r in &d.variant {
            let path = crate::xtask_dir().join("..").join(&r.pin_rules);
            assert!(path.is_file(), "{}", path.display());
        }
    }

    #[test]
    fn a_row_given_twice_or_without_a_reason_is_refused() {
        let row = |reason: &str| {
            format!(
                "[[variant]]\nid = \"a.b\"\nkit = \"sky130\"\npin_rules = \"x\"\ndie_um = [1.0, 1.0]\ncore_um = [0.0, 0.0, 1.0, 1.0]\nplacer = \"hier\"\nring_width_um = 2.0\nring_spacing_um = 1.0\nring_offset_um = 3.0\npad_strap_layer = \"met3\"\npad_strap_width_um = 2.0\nreason = \"{reason}\"\n"
            )
        };
        let e = ChipData::parse(&row(" ")).unwrap_err();
        assert!(
            e.to_string().contains("`a.b` on sky130 has no reason"),
            "{e}"
        );
        let twice = format!("{}\n{}", row("r"), row("r"));
        let e = ChipData::parse(&twice).unwrap_err();
        assert!(
            e.to_string().contains("`a.b` on sky130 is given twice"),
            "{e}"
        );
    }

    #[test]
    fn the_steps_have_the_macro_steps_only_with_macros() {
        let with: Vec<&str> = steps(true).iter().map(|s| s.0).collect();
        let without: Vec<&str> = steps(false).iter().map(|s| s.0).collect();
        assert!(with.contains(&"place_macros") && with.contains(&"halos"));
        assert!(!without.contains(&"place_macros") && !without.contains(&"halos"));
        assert_eq!(with.first(), Some(&"flatten"));
        assert_eq!(with.last(), Some(&"def"));
        // The pad steps come before the grid, the checks after it.
        let at = |n: &str| with.iter().position(|s| *s == n).unwrap();
        assert!(at("finish_io") < at("pdn") && at("pdn") < at("pdn_check"));
        assert!(at("pdn_check") < at("pin_check") && at("pin_check") < at("def"));
    }

    #[test]
    fn the_grid_plan_has_one_ring_pattern_with_both_layers() {
        let c = ChipRecord {
            die_um: [1.0, 1.0],
            core_um: [0.0, 0.0, 1.0, 1.0],
            pin_rules: PathBuf::from("r.toml"),
            ring_width_um: 4.0,
            ring_spacing_um: 2.0,
            ring_offset_um: 6.0,
            pad_strap_layer: "met3".into(),
            pad_strap_width_um: 2.0,
        };
        let p = grid_plan(&c, true, &[]).unwrap();
        let ring = &p["patterns"][3];
        assert_eq!(ring["kind"], "ring");
        assert_eq!(
            ring["layers"],
            json!({"horizontal": "met5", "vertical": "met4"})
        );
        assert_eq!(
            ring["widths_um"],
            json!({"horizontal": 4.0, "vertical": 4.0})
        );
        let order: Vec<&str> = p["strategies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            order,
            [
                "rails",
                "core_ring",
                "straps_v",
                "straps_h",
                "pad_straps",
                "macro_pins"
            ]
        );
        // The pitches are the knob defaults, and a chip without macros has no macro pattern.
        let k = pdn_knobs(&[]).unwrap();
        assert_eq!(p["patterns"][1]["pitch_um"], json!(k.v_pitch_um));
        assert_eq!(p["patterns"][2]["offset_um"], json!(k.h_offset_um));
        let none = grid_plan(&c, false, &[]).unwrap();
        assert_eq!(none["strategies"].as_array().unwrap().len(), 5);
        // A value of the run reaches the plan.
        let set = ["pdn.v_pitch_um=123.5".to_owned(), "synth.x=1".to_owned()];
        let p = grid_plan(&c, false, &set).unwrap();
        assert_eq!(p["patterns"][1]["pitch_um"], json!(123.5));
        assert_eq!(p["patterns"][2]["pitch_um"], json!(k.h_pitch_um));
        let e = grid_plan(&c, false, &["pdn.nope=1".to_owned()]).unwrap_err();
        assert!(e.to_string().contains("nope"), "{e}");
    }
}
