//! The variants of the nightly flow and the last stage each one runs (`bench/corpus/nightly.toml`).
//!
//! The file has one list of variants for each stage of `bench/corpus/pnr-budgets.toml`: a
//! variant in the list of `synth` runs to the end of synthesis and no further. A variant is in
//! one list. Every stage reads the constraint file, so a variant needs its sky130 period.
//!
//! The tables `[orfs.<kit>]` of the same file list the variants of the recorded runs of the
//! reference flow (`bench corpus orfs-nightly`): `pnr` for the whole flow (target
//! `orfs-pnr-<kit>`) and `front` for the placed front (`orfs-front-<kit>`).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::budget::{Budgets, PLACEMENT};
use super::host::read;
use super::kit::Kit;
use super::pnr::Flow;
use super::rtl_bench::{self, Manifest};
use super::set::MANIFEST;

/// The list file.
pub(crate) const NIGHTLY: &str = "bench/corpus/nightly.toml";

/// The text of the list: the targets of ORFS are read from the commit that is built.
const NIGHTLY_TOML: &str = include_str!("../../../bench/corpus/nightly.toml");

/// The variants of the recorded runs of the reference flow on one kit.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct OrfsLists {
    /// The whole flow to the end of the clock tree, one row for each variant.
    pub pnr: Vec<String>,
    /// The placed front: one run for each front target of each variant (sky130 only).
    pub front: Vec<String>,
}

/// The `[orfs.<kit>]` tables of the list text, by kit id.
fn orfs_tables(list: &str) -> Result<BTreeMap<String, OrfsLists>> {
    let mut t: toml::Table = toml::from_str(list).with_context(|| format!("parsing {NIGHTLY}"))?;
    let Some(orfs) = t.remove("orfs") else {
        return Ok(BTreeMap::new());
    };
    orfs.try_into()
        .with_context(|| format!("{NIGHTLY}: the tables `[orfs.<kit>]`"))
}

/// The lists of the stages of the list text (the `[orfs.<kit>]` tables left out).
fn stage_lists(list: &str) -> Result<BTreeMap<String, Vec<String>>> {
    let mut t: toml::Table = toml::from_str(list).with_context(|| format!("parsing {NIGHTLY}"))?;
    t.remove("orfs");
    toml::Value::Table(t)
        .try_into()
        .with_context(|| format!("parsing {NIGHTLY}"))
}

/// The lists of the recorded runs of ORFS by kit, checked against the manifest: every kit has a
/// reference flow, every variant is in the manifest, runs place and route and has the period of
/// its kit, and a `front` list is sky130 only and has the front targets of ORFS complete.
fn checked_orfs(list: &str, manifest: &Manifest) -> Result<BTreeMap<String, OrfsLists>> {
    let tables = orfs_tables(list)?;
    for (name, lists) in &tables {
        let kit = Kit::named(name).with_context(|| format!("{NIGHTLY}: [orfs.{name}]"))?;
        if let Some(why) = &kit.facts().no_orfs_flow {
            bail!("{NIGHTLY}: [orfs.{name}]: the kit has no reference flow: {why}");
        }
        for (what, ids) in [("pnr", &lists.pnr), ("front", &lists.front)] {
            for (i, id) in ids.iter().enumerate() {
                if ids[..i].contains(id) {
                    bail!("{NIGHTLY}: [orfs.{name}] {what}: {id} is listed twice");
                }
                let Some(v) = manifest.variant.iter().find(|v| &v.id == id) else {
                    bail!("{NIGHTLY}: [orfs.{name}] {what}: {id} is not a variant of {MANIFEST}");
                };
                if !v.pnr {
                    bail!(
                        "{NIGHTLY}: [orfs.{name}] {what}: {id} does not run place and route in {MANIFEST}"
                    );
                }
                if v.period_of(kit).is_none() {
                    bail!(
                        "{NIGHTLY}: [orfs.{name}] {what}: {id} has no {name} period in {MANIFEST}"
                    );
                }
                if what == "front" {
                    rtl_bench::front_targets_complete(v, kit, Flow::Orfs)
                        .with_context(|| format!("{NIGHTLY}: [orfs.{name}] front"))?;
                }
            }
        }
    }
    Ok(tables)
}

/// The lists of the recorded runs of ORFS of the committed list, by kit id, without the manifest
/// (the targets that `bench corpus stale` plans); `orfs_lists` checks them against the manifest.
pub(crate) fn orfs_tables_built_in() -> Result<BTreeMap<String, OrfsLists>> {
    orfs_tables(NIGHTLY_TOML)
}

/// The lists of the recorded runs of ORFS in the list of the repository at `root`, checked
/// against its manifest, by kit id.
pub(crate) fn orfs_lists(root: &Path) -> Result<BTreeMap<String, OrfsLists>> {
    let manifest = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    checked_orfs(&read(&root.join(NIGHTLY))?, &manifest)
}

/// The variants of the nightly and the stage each one runs to.
pub(crate) type Stages = BTreeMap<String, String>;

/// The variants of `list` with their last stage, checked against the manifest and the stages of
/// the budget file: every key is a stage, every id a variant of `manifest` once, a variant that
/// runs past synthesis one that runs place and route, a variant that runs synthesis or more one
/// with a sky130 period. The ids are in the order of the file, stage by stage.
fn checked(list: &str, manifest: &Manifest, budgets: &Budgets) -> Result<Vec<(String, String)>> {
    let lists = stage_lists(list)?;
    for stage in lists.keys() {
        if budgets.rank(stage).is_err() {
            let names: Vec<&str> = budgets.stage.iter().map(|s| s.name.as_str()).collect();
            bail!(
                "{NIGHTLY}: `{stage}` is no stage of {}; the stages are {}",
                super::budget::BUDGETS,
                names.join(", ")
            );
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for st in budgets.stage.iter().rev() {
        for id in lists.get(&st.name).into_iter().flatten() {
            if let Some((_, other)) = out.iter().find(|(i, _)| i == id) {
                bail!(
                    "{NIGHTLY}: {id} is in the lists of `{other}` and `{}`",
                    st.name
                );
            }
            let Some(v) = manifest.variant.iter().find(|v| &v.id == id) else {
                bail!("{NIGHTLY}: {id} is not a variant of {MANIFEST}");
            };
            if !budgets.before(&st.name, PLACEMENT)? && !v.pnr {
                bail!("{NIGHTLY}: {id} does not run place and route in {MANIFEST}");
            }
            if v.period_of(Kit::SKY130).is_none() {
                bail!(
                    "{NIGHTLY}: {id} has no sky130 period in {MANIFEST}, so it cannot run to `{}`",
                    st.name
                );
            }
            out.push((id.clone(), st.name.clone()));
        }
    }
    Ok(out)
}

/// The variants of the nightly flow with their last stage.
pub(crate) fn nightly_stages(root: &Path) -> Result<Vec<(String, String)>> {
    let manifest = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    checked(&read(&root.join(NIGHTLY))?, &manifest, &Budgets::load()?)
}

/// The variants `pnr` runs and the last stage of each: `ids` (all of the manifest when empty)
/// to the stage `to` or the end of the flow, or with `--nightly` the variants of the list to
/// their stages (all to `to` when it is given), which does not combine with `--variant`.
pub(crate) fn pnr_variants(
    root: &Path,
    ids: &[String],
    nightly: bool,
    to: Option<&str>,
) -> Result<(Vec<String>, Stages)> {
    let budgets = Budgets::load()?;
    if let Some(t) = to {
        budgets.rank(t)?;
    }
    if !nightly {
        // No `--variant` is every variant of the manifest.
        let all: Vec<String>;
        let named: &[String] = if ids.is_empty() && to.is_some() {
            let manifest = Manifest::parse(&read(&root.join(MANIFEST))?)?;
            all = manifest.variant.iter().map(|v| v.id.clone()).collect();
            &all
        } else {
            ids
        };
        let stages = to
            .map(|t| named.iter().map(|i| (i.clone(), t.to_owned())).collect())
            .unwrap_or_default();
        return Ok((ids.to_vec(), stages));
    }
    if !ids.is_empty() {
        bail!("--nightly does not take --variant");
    }
    let plan = nightly_stages(root)?;
    let ids = plan.iter().map(|(i, _)| i.clone()).collect();
    let stages = plan
        .into_iter()
        .map(|(i, s)| (i, to.map_or(s, str::to_owned)))
        .collect();
    Ok((ids, stages))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> std::path::PathBuf {
        crate::xtask_dir().join("..")
    }

    fn manifest() -> Manifest {
        Manifest::parse(&read(&repo().join(MANIFEST)).unwrap()).unwrap()
    }

    fn budgets() -> Budgets {
        Budgets::load().unwrap()
    }

    #[test]
    fn the_committed_list_is_valid_and_runs_the_first_six_designs_to_the_routing() {
        let plan = nightly_stages(&repo()).unwrap();
        let route: Vec<&str> = plan
            .iter()
            .filter(|(_, s)| s == "routing")
            .map(|(i, _)| i.as_str())
            .collect();
        assert_eq!(
            route,
            [
                "ibex.minimal",
                "cv32e40p.default",
                "cvfpu.full",
                "cvfpu.fp32_fma",
                "serial_link.default",
                "spi_host.default"
            ]
        );
        // Every variant with a sky130 period is in the list, the variants of blocks and
        // `cva6.narrow` (which repeat their base) excepted.
        let m = manifest();
        for v in &m.variant {
            let listed = plan.iter().any(|(i, _)| *i == v.id);
            let repeats = !v.blocks.is_empty() || v.id == "cva6.narrow";
            assert_eq!(
                listed, !repeats,
                "{}: a variant is in the list unless it repeats its base",
                v.id
            );
        }
    }

    #[test]
    fn an_unknown_variant_in_the_list_is_an_error() {
        let e = checked("synth = [\"no.such\"]", &manifest(), &budgets()).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("{NIGHTLY}: no.such is not a variant of {MANIFEST}")
        );
    }

    #[test]
    fn a_variant_without_pnr_cannot_run_past_synthesis() {
        let mut m = manifest();
        let v = m
            .variant
            .iter_mut()
            .find(|v| v.id == "ibex.minimal")
            .unwrap();
        v.pnr = false;
        let e = checked("placement = [\"ibex.minimal\"]", &m, &budgets()).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("{NIGHTLY}: ibex.minimal does not run place and route in {MANIFEST}")
        );
        // Synthesis does not need the flag.
        checked("synth = [\"ibex.minimal\"]", &m, &budgets()).unwrap();
    }

    #[test]
    fn every_stage_needs_the_sky130_period() {
        let mut m = manifest();
        m.variant
            .iter_mut()
            .find(|v| v.id == "ibex.full")
            .unwrap()
            .period_ps
            .clear();
        for stage in ["elaborate", "synth"] {
            let e = checked(&format!("{stage} = [\"ibex.full\"]"), &m, &budgets()).unwrap_err();
            assert_eq!(
                e.to_string(),
                format!(
                    "{NIGHTLY}: ibex.full has no sky130 period in {MANIFEST}, so it cannot run to `{stage}`"
                )
            );
        }
    }

    #[test]
    fn a_stage_that_does_not_exist_and_a_variant_in_two_lists_are_errors() {
        let e = checked("half = []", &manifest(), &budgets()).unwrap_err();
        assert!(
            e.to_string().contains("`half` is no stage") && e.to_string().contains("routing"),
            "{e}"
        );
        let e = checked(
            "synth = [\"ibex.full\"]\nelaborate = [\"ibex.full\"]",
            &manifest(),
            &budgets(),
        )
        .unwrap_err();
        assert!(
            e.to_string().contains("ibex.full is in the lists of"),
            "{e}"
        );
    }

    #[test]
    fn the_committed_orfs_tables_are_valid_and_the_stage_lists_are_the_same_without_them() {
        let lists = orfs_lists(&repo()).unwrap();
        let sky = &lists["sky130"];
        assert_eq!(
            sky.front,
            ["ibex.minimal", "cvfpu.fp32_fma", "serial_link.default"]
        );
        assert!(
            sky.pnr
                .iter()
                .all(|v| manifest().variant.iter().any(|m| &m.id == v))
        );
        // The tables do not enter the stages: the list of the stages is the same without them.
        let text = std::fs::read_to_string(repo().join(NIGHTLY)).unwrap();
        let without: String = text
            .parse::<toml::Table>()
            .map(|mut t| {
                t.remove("orfs");
                t.to_string()
            })
            .unwrap();
        let m = manifest();
        let budgets = Budgets::load().unwrap();
        let stages = nightly_stages(&repo()).unwrap();
        assert_ne!(stages.len(), 0);
        assert_eq!(checked(&without, &m, &budgets).unwrap(), stages);
        assert_eq!(orfs_tables_built_in().unwrap(), lists);
    }

    #[test]
    fn an_orfs_table_with_a_bad_list_is_an_error() {
        let m = manifest();
        let err = |text: &str| checked_orfs(text, &m).unwrap_err().to_string();
        assert_eq!(
            err("[orfs.sky130]\npnr = [\"no.such\"]"),
            format!("{NIGHTLY}: [orfs.sky130] pnr: no.such is not a variant of {MANIFEST}")
        );
        assert_eq!(
            err("[orfs.sky130]\npnr = [\"ibex.minimal\", \"ibex.minimal\"]"),
            format!("{NIGHTLY}: [orfs.sky130] pnr: ibex.minimal is listed twice")
        );
        // A variant of no front: cv32e40p has no minimum period of ORFS.
        let e = err("[orfs.sky130]\nfront = [\"cv32e40p.default\"]");
        assert!(e.contains("[orfs.sky130] front"), "{e}");
        // The kit without a reference flow, an unknown key and an unknown kit.
        assert!(err("[orfs.asap7-mvt]\npnr = []").contains("has no reference flow"));
        assert!(err("[orfs.sky130]\nfrontat = []").contains("the tables `[orfs.<kit>]`"));
        assert!(err("[orfs.nokit]\npnr = []").contains("[orfs.nokit]"));
    }

    #[test]
    fn nightly_and_variant_are_refused_together_and_to_replaces_the_stages() {
        let e = pnr_variants(&repo(), &["ibex.full".to_owned()], true, None).unwrap_err();
        assert_eq!(e.to_string(), "--nightly does not take --variant");
        let (ids, stages) = pnr_variants(&repo(), &[], true, None).unwrap();
        assert_eq!(stages["ibex.minimal"], "routing");
        assert_eq!(stages["ibex.full"], "synth");
        assert_eq!(ids.len(), stages.len());
        let (_, stages) = pnr_variants(&repo(), &[], true, Some("elaborate")).unwrap();
        assert!(stages.values().all(|s| s == "elaborate"));
        let (ids, stages) =
            pnr_variants(&repo(), &["ibex.full".to_owned()], false, Some("synth")).unwrap();
        assert_eq!(
            (ids, stages["ibex.full"].as_str()),
            (vec!["ibex.full".to_owned()], "synth")
        );
        let (_, stages) = pnr_variants(&repo(), &["ibex.full".to_owned()], false, None).unwrap();
        assert!(stages.is_empty());
        // No `--variant` with `--to` gives every variant of the manifest the stage, and the
        // variants stay empty (all of them).
        let (ids, stages) = pnr_variants(&repo(), &[], false, Some("synth")).unwrap();
        assert!(ids.is_empty() && stages.len() == manifest().variant.len());
        let e = pnr_variants(&repo(), &[], false, Some("tape_out")).unwrap_err();
        assert!(e.to_string().contains("`tape_out` is no stage"), "{e}");
    }
}
