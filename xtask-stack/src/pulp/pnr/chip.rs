//! The chip floorplan of `bench corpus pnr --corpus rtl-bench`.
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
use sc_api::knob::{KnobValues, Knobs as _};
use sc_app::PdnKnobs;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::host::read;
use super::super::kit::{Kit, TapKit};
use super::super::results::Skipped;
use super::super::rtl_bench;
use super::super::rtl_job::rtl_bench_job;
use super::super::rtl_macros::RtlMacroData;
use super::super::select::select_in;
use super::super::set::Corpus;
use super::super::synth::{Constraints, pulp_shaped};
use super::{Env, FloorplanRecord, MacroRecord, Prepared, Variant};
use crate::synth_area::flow_text_with;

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
            sc_cmd_base::parse_set(arg).map_err(|d| anyhow::anyhow!("{}", d.message))?;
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

/// The variants of the rtl-bench manifest to run, in the shape of the sweep, and the ones skipped
/// with the reason: a variant without a row of the floorplan data for the kit does not run.
pub(super) fn select(
    root: &Path,
    pkg: &Path,
    o: &super::Options,
) -> Result<(Vec<Variant>, Vec<Skipped>)> {
    let manifest = Corpus::RtlBench.manifest();
    let rtl = rtl_bench::Manifest::parse(&read(&root.join(&manifest))?)?;
    if rtl_bench::generate(pkg)? != rtl {
        bail!(
            "{manifest} differs from the package; run `cargo xtask bench corpus manifest --corpus rtl-bench`"
        );
    }
    let (run, mut skipped) = select_in(
        &rtl.variant,
        Corpus::RtlBench,
        &o.variants,
        o.max_cells,
        &o.max_size,
    )?;
    let data = ChipData::builtin()?;
    let (variants, more) = with_rows(run, &data, o.kit);
    skipped.extend(more);
    Ok((variants, skipped))
}

/// The variants of `run` that the place-and-route flow takes: those with a row of `kit` in the
/// floorplan data and no blocks. The others are skipped with their reason.
fn with_rows(
    run: Vec<&rtl_bench::Variant>,
    data: &ChipData,
    kit: Kit,
) -> (Vec<Variant>, Vec<Skipped>) {
    let mut variants = Vec::new();
    let mut skipped = Vec::new();
    for v in run {
        let reason = if !v.blocks.is_empty() {
            "blocks: synthesis only".to_owned()
        } else if data.row(&v.id, kit).is_none() {
            format!("no row for {} in {FLOORPLAN}", kit.id())
        } else {
            variants.push(pulp_shaped(v));
            continue;
        };
        skipped.push(Skipped {
            design_id: Corpus::RtlBench.design_id(&v.id),
            reason,
        });
    }
    (variants, skipped)
}

/// The constraint files of the variant as the synthesis flow reads them, or an empty file.
fn constraints(env: &Env, id: &str, work: &Path) -> Result<Constraints> {
    let mv = rtl_bench::variant_of(env.root, id)?;
    if mv.sdc.is_empty() {
        let sdc = work.join("buffering.sdc");
        std::fs::write(
            &sdc,
            "# no constraints: the corpus has no clock period for this variant yet\n",
        )?;
        return Ok(Constraints::one(&sdc));
    }
    let pkg = Corpus::RtlBench.package()?;
    Ok(Constraints {
        files: mv.sdc_files(&pkg),
        variables: mv.sdc_variables_for(env.o.kit.technology()),
        skips: mv
            .sdc_skips
            .iter()
            .map(|s| (s.file.clone(), s.line, s.reason.clone()))
            .collect(),
        unresolved: mv.sdc_unresolved_for(env.o.kit.technology()),
        timed: true,
    })
}

/// Builds the flow file and the knobs of a variant of the rtl-bench corpus.
pub(super) fn prepare(env: &Env, v: &Variant) -> Result<Prepared> {
    let row = ChipData::builtin()?
        .row(&v.id, env.o.kit)
        .cloned()
        .with_context(|| format!("no row for {} in {FLOORPLAN}", env.o.kit.id()))?;
    let runner = crate::corpus::Runner::new()?;
    let (job, macros) = rtl_bench_job(env.root, &v.id, true, &runner, env.o.kit)?;
    let work = env.logs.join(&v.id);
    std::fs::create_dir_all(&work)?;
    let cons = constraints(env, &v.id, &work)?;
    let mut fp = FloorplanRecord::new(
        &env.buffering_kit.site,
        env.place_density,
        &env.buffering_kit.io_layers,
        &env.o.extra_sets,
        env.tracks,
    );
    fp.pdn = env.pdn.cloned();
    fp.buffer_order = env.o.buffer_order;
    let rules = env.root.join(&row.pin_rules);
    if !rules.is_file() {
        bail!(
            "{FLOORPLAN}: the pad rule file {} does not exist",
            rules.display()
        );
    }
    fp.chip = Some(ChipRecord {
        die_um: row.die_um,
        core_um: row.core_um,
        pin_rules: rules,
        ring_width_um: row.ring_width_um,
        ring_spacing_um: row.ring_spacing_um,
        ring_offset_um: row.ring_offset_um,
        pad_strap_layer: row.pad_strap_layer.clone(),
        pad_strap_width_um: row.pad_strap_width_um,
    });
    // The macros are the modules of the macro data of the variant; the pad cells of the adapter
    // are black boxes too, and are no macro.
    let data = RtlMacroData::builtin()?;
    let kit = data
        .kit
        .iter()
        .find(|k| k.name == env.o.kit.technology())
        .with_context(|| format!("no kit {} in the macro data", env.o.kit.id()))?;
    let macro_modules: Vec<&str> = data
        .variant
        .iter()
        .filter(|r| r.id == v.id)
        .flat_map(|r| r.module.iter().map(|m| m.module.as_str()))
        .collect();
    let has_macros = macros.black_boxes.iter().any(|b| {
        b.get("module")
            .and_then(Value::as_str)
            .is_some_and(|m| macro_modules.contains(&m))
    });
    if has_macros {
        let with = |ext: &str| -> Vec<PathBuf> {
            macros
                .sclibs
                .iter()
                .map(|p| p.with_extension(ext))
                .filter(|p| p.is_file())
                .collect()
        };
        fp.macros = Some(MacroRecord {
            halo_um: kit.halo_um,
            lefs: with("lef"),
            libertys: with("lib"),
            placement: None,
            placer: Some(row.placer.clone()),
            channel_um: Some(kit.channel_um),
        });
    }
    std::fs::write(
        work.join(super::KEPT_FLOORPLAN),
        serde_json::to_string_pretty(&fp)? + "\n",
    )?;
    let mut sclibs = env.sclibs.to_vec();
    sclibs.extend(macros.sclibs.iter().cloned());
    let black_boxes = (!macros.black_boxes.is_empty()).then(|| Value::Array(macros.black_boxes));
    let timer = super::TimerSteps::new(env.timer_knobs, &[]);
    let back = super::back_steps_with(&cons, &fp, env.tap, None, None, timer, None)?;
    let flow_text = flow_text_with(&job, &sclibs, &back, black_boxes.as_ref())?;
    let flow = work.join("flow.toml");
    std::fs::write(&flow, flow_text)?;
    let sets = super::set_args_with(
        &v.id,
        &job.knobs,
        env.dont_use,
        env.buffering_kit,
        env.equiv,
    )?;
    std::fs::write(work.join("sets.txt"), crate::pulp::synth::sets_text(&sets))?;
    let macro_flow = fp.macro_flow();
    Ok(Prepared {
        work,
        flow,
        sets,
        macros: macro_flow,
        macro_record: None,
        utilisation: fp.utilisation,
        arm: crate::pulp::arm_sets::ArmSets::default(),
    })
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
    fn a_variant_with_blocks_is_skipped_even_with_a_row() {
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = rtl_bench::Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let blk = m
            .variant
            .iter()
            .find(|v| v.id == "occamy.q2c2_blocks")
            .unwrap();
        let mut plain = blk.clone();
        plain.id = "occamy.q2c2".into();
        plain.blocks.clear();
        let row = |id: &str| {
            format!(
                "[[variant]]\nid = \"{id}\"\nkit = \"sky130\"\npin_rules = \"x\"\ndie_um = [1.0, 1.0]\ncore_um = [0.0, 0.0, 1.0, 1.0]\nplacer = \"hier\"\nring_width_um = 2.0\nring_spacing_um = 1.0\nring_offset_um = 3.0\npad_strap_layer = \"met3\"\npad_strap_width_um = 2.0\nreason = \"r\"\n"
            )
        };
        let data = ChipData::parse(&format!(
            "{}\n{}",
            row("occamy.q2c2_blocks"),
            row("occamy.q2c2")
        ))
        .unwrap();
        let (taken, skipped) = with_rows(vec![blk, &plain], &data, Kit::Sky130);
        assert_eq!(
            taken.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            ["occamy.q2c2"]
        );
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].reason, "blocks: synthesis only");
        let (none, skipped) = with_rows(
            vec![&plain],
            &ChipData::parse(&row("other.v")).unwrap(),
            Kit::Sky130,
        );
        assert_eq!(none.len(), 0);
        assert_eq!(
            skipped[0].reason,
            format!("no row for sky130 in {FLOORPLAN}")
        );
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
