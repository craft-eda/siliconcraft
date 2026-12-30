//! The variants of the nightly flow and the last stage each one runs (`bench/corpus/nightly.toml`).
//!
//! The file has one list of variants for each stage of `bench/corpus/pnr-budgets.toml`: a
//! variant in the list of `synth` runs to the end of synthesis and no further. A variant is in
//! one list. Every stage reads the constraint file, so a variant needs its sky130 period.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::budget::{Budgets, PLACEMENT};
use super::host::read;
use super::kit::Kit;
use super::rtl_bench::Manifest;
use super::set::MANIFEST;

/// The list file.
pub(crate) const NIGHTLY: &str = "bench/corpus/nightly.toml";

/// The variants of the nightly and the stage each one runs to.
pub(crate) type Stages = BTreeMap<String, String>;

/// The variants of `list` with their last stage, checked against the manifest and the stages of
/// the budget file: every key is a stage, every id a variant of `manifest` once, a variant that
/// runs past synthesis one that runs place and route, a variant that runs synthesis or more one
/// with a sky130 period. The ids are in the order of the file, stage by stage.
fn checked(list: &str, manifest: &Manifest, budgets: &Budgets) -> Result<Vec<(String, String)>> {
    let lists: BTreeMap<String, Vec<String>> =
        toml::from_str(list).with_context(|| format!("parsing {NIGHTLY}"))?;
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
