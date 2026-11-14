//! The variants of the nightly full flow (`bench/corpus/nightly.toml`).

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::elaborate::read;
use super::manifest::{MANIFEST, Manifest};

/// The list file.
pub(crate) const NIGHTLY: &str = "bench/corpus/nightly.toml";

/// The list file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Nightly {
    /// The variants that run the full flow, in run order.
    full: Vec<String>,
}

/// The ids of `list` that are variants of `manifest` with the `pnr` target.
fn checked(list: &str, manifest: &Manifest) -> Result<Vec<String>> {
    let n: Nightly = toml::from_str(list).with_context(|| format!("parsing {NIGHTLY}"))?;
    for id in &n.full {
        let Some(v) = manifest.variant.iter().find(|v| &v.id == id) else {
            bail!("{NIGHTLY}: {id} is not a variant of {MANIFEST}");
        };
        if !v.targets.iter().any(|t| t == "pnr") {
            bail!("{NIGHTLY}: {id} has no pnr target in {MANIFEST}");
        }
    }
    Ok(n.full)
}

/// The variants of the nightly full flow.
pub(crate) fn nightly_full(root: &Path) -> Result<Vec<String>> {
    let manifest = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    checked(&read(&root.join(NIGHTLY))?, &manifest)
}

/// The variants `pnr` runs: `ids` (all of the manifest when empty), or with `--nightly` the
/// variants of the list, which does not combine with `--variant`.
pub(crate) fn pnr_variants(root: &Path, ids: &[String], nightly: bool) -> Result<Vec<String>> {
    if !nightly {
        return Ok(ids.to_vec());
    }
    if !ids.is_empty() {
        bail!("--nightly does not take --variant");
    }
    nightly_full(root)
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

    #[test]
    fn nightly_full_reads_the_list() {
        assert_eq!(
            nightly_full(&repo()).unwrap(),
            [
                "ibex.minimal",
                "cv32e40p.default",
                "cvfpu.full",
                "cvfpu.fp32_fma",
                "serial_link.default",
                "spi_host.default"
            ]
        );
    }

    #[test]
    fn an_unknown_variant_in_the_list_is_an_error() {
        let e = checked("full = [\"no.such\"]", &manifest()).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("{NIGHTLY}: no.such is not a variant of {MANIFEST}")
        );
    }

    #[test]
    fn a_variant_without_pnr_is_an_error() {
        let mut m = manifest();
        let v = m
            .variant
            .iter_mut()
            .find(|v| v.id == "ibex.minimal")
            .unwrap();
        v.targets.retain(|t| t != "pnr");
        let e = checked("full = [\"ibex.minimal\"]", &m).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("{NIGHTLY}: ibex.minimal has no pnr target in {MANIFEST}")
        );
    }

    #[test]
    fn an_unknown_key_in_the_list_is_an_error() {
        let e = checked("full = []\nhalf = []", &manifest()).unwrap_err();
        assert!(format!("{e:#}").contains("unknown field"), "{e:#}");
    }

    #[test]
    fn nightly_and_variant_are_refused_together() {
        let e = pnr_variants(&repo(), &["ibex.full".to_owned()], true).unwrap_err();
        assert_eq!(e.to_string(), "--nightly does not take --variant");
        assert_eq!(
            pnr_variants(&repo(), &[], true).unwrap(),
            [
                "ibex.minimal",
                "cv32e40p.default",
                "cvfpu.full",
                "cvfpu.fp32_fma",
                "serial_link.default",
                "spi_host.default"
            ]
        );
        assert_eq!(
            pnr_variants(&repo(), &["ibex.full".to_owned()], false).unwrap(),
            ["ibex.full"]
        );
    }
}
