//! The floorplan utilisation of a variant of `bench corpus pnr`
//! (`bench/corpus/pnr-utilisation.toml`).
//!
//! The harness value is [`super::pnr::FLOORPLAN_UTILISATION`]. A row of the file replaces it for
//! one variant, with its source, its evidence and the condition to remove it. A variant without a
//! row keeps the harness value exactly. A row for a name that is no variant is an error.

use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The data file, relative to the workspace root.
pub(crate) const UTILISATIONS: &str = "bench/corpus/pnr-utilisation.toml";

const UTILISATIONS_TOML: &str = include_str!("../../../bench/corpus/pnr-utilisation.toml");
const PULP_TOML: &str = include_str!("../../../bench/corpus/pulp.toml");
const RTL_BENCH_TOML: &str = include_str!("../../../bench/corpus/rtl-bench.toml");

/// One row.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    pub id: String,
    pub utilisation: f64,
    pub source: String,
    pub evidence: String,
    pub remove_when: String,
}

/// The file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Utilisations {
    #[serde(default)]
    pub variant: Vec<Row>,
}

#[derive(Deserialize)]
struct Ids {
    #[serde(default)]
    variant: Vec<Id>,
}

#[derive(Deserialize)]
struct Id {
    id: String,
}

fn ids_of(text: &str, what: &str) -> Result<Vec<String>> {
    let i: Ids = toml::from_str(text).with_context(|| format!("reading the variants of {what}"))?;
    Ok(i.variant.into_iter().map(|v| v.id).collect())
}

impl Utilisations {
    /// The data of the repository, checked against the variants of the corpus.
    pub(crate) fn builtin() -> Result<Utilisations> {
        let mut known = ids_of(PULP_TOML, "pulp.toml")?;
        known.extend(ids_of(RTL_BENCH_TOML, "rtl-bench.toml")?);
        Utilisations::parse(UTILISATIONS_TOML, &known)
    }

    /// Parses the file: a value in (0, 1), no empty text field, a variant once, and every
    /// variant one of `known`.
    pub(crate) fn parse(text: &str, known: &[String]) -> Result<Utilisations> {
        let u: Utilisations =
            toml::from_str(text).with_context(|| format!("bad {UTILISATIONS}"))?;
        let known: BTreeSet<&str> = known.iter().map(String::as_str).collect();
        let mut seen = BTreeSet::new();
        for r in &u.variant {
            if !known.contains(r.id.as_str()) {
                bail!("{UTILISATIONS}: `{}` is not a variant of the corpus", r.id);
            }
            if !seen.insert(r.id.as_str()) {
                bail!("{UTILISATIONS}: variant `{}` is given twice", r.id);
            }
            if !(r.utilisation.is_finite() && r.utilisation > 0.0 && r.utilisation < 1.0) {
                bail!(
                    "{UTILISATIONS}: variant `{}`: utilisation must be in (0, 1)",
                    r.id
                );
            }
            for (name, v) in [
                ("source", &r.source),
                ("evidence", &r.evidence),
                ("remove_when", &r.remove_when),
            ] {
                if v.trim().is_empty() {
                    bail!("{UTILISATIONS}: variant `{}` has an empty {name}", r.id);
                }
            }
        }
        Ok(u)
    }

    /// The utilisation of `id`: its row, else `default`.
    pub(crate) fn of(&self, id: &str, default: f64) -> f64 {
        self.variant
            .iter()
            .find(|r| r.id == id)
            .map_or(default, |r| r.utilisation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Vec<String> {
        vec!["a.x".into(), "b.y".into()]
    }

    const ROW: &str = "[[variant]]\nid = \"a.x\"\nutilisation = 0.35\nsource = \"s\"\nevidence = \"e\"\nremove_when = \"w\"\n";

    #[test]
    fn a_row_is_read_and_applied() {
        let u = Utilisations::parse(ROW, &known()).unwrap();
        assert_eq!(u.of("a.x", 0.5).to_bits(), 0.35f64.to_bits());
    }

    #[test]
    fn a_variant_without_a_row_keeps_the_default_exactly() {
        let u = Utilisations::parse(ROW, &known()).unwrap();
        assert_eq!(u.of("b.y", 0.5).to_bits(), 0.5f64.to_bits());
    }

    #[test]
    fn an_unknown_variant_is_an_error() {
        let e = Utilisations::parse(&ROW.replace("a.x", "nope.z"), &known()).unwrap_err();
        assert!(e.to_string().contains("`nope.z` is not a variant"), "{e:#}");
    }

    #[test]
    fn bad_rows_are_errors() {
        let dup = format!("{ROW}{ROW}");
        let e = Utilisations::parse(&dup, &known()).unwrap_err();
        assert!(e.to_string().contains("given twice"), "{e:#}");
        let e = Utilisations::parse(&ROW.replace("0.35", "1.0"), &known()).unwrap_err();
        assert!(e.to_string().contains("must be in (0, 1)"), "{e:#}");
        let e = Utilisations::parse(&ROW.replace("\"w\"", "\" \""), &known()).unwrap_err();
        assert!(e.to_string().contains("empty remove_when"), "{e:#}");
    }

    /// The file of the repository names variants of the corpus only; cvfpu.full has its row.
    #[test]
    fn the_builtin_file_is_valid() {
        let u = Utilisations::builtin().unwrap();
        assert_eq!(u.of("cvfpu.full", 0.5).to_bits(), 0.35f64.to_bits());
        assert_eq!(u.of("ibex.full", 0.5).to_bits(), 0.5f64.to_bits());
    }
}
