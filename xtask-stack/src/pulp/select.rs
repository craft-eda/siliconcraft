//! The variants a sweep runs and the ones it skips, with the reason.

use std::collections::BTreeSet;

use anyhow::{Result, bail};

use super::manifest::{Manifest, Variant};
use super::results::Skipped;
use super::rtl_bench;
use super::set::Corpus;

/// A variant of a corpus as the sweep sees it.
pub(crate) trait Entry {
    fn id(&self) -> &str;
    /// The cell count estimate as written, for the log and the skip reason.
    fn size(&self) -> String;
    /// The cell count estimate as a number; 0 when the package has none.
    fn cells(&self) -> u64;
    /// Whether the elaborate target applies.
    fn elaborates(&self) -> bool;
}

impl Entry for Variant {
    fn id(&self) -> &str {
        &self.id
    }
    fn size(&self) -> String {
        self.size.clone()
    }
    fn cells(&self) -> u64 {
        self.cells
    }
    fn elaborates(&self) -> bool {
        self.targets.iter().any(|t| t == "elaborate")
    }
}

impl Entry for rtl_bench::Variant {
    fn id(&self) -> &str {
        &self.id
    }
    fn size(&self) -> String {
        if self.cells == 0 {
            "none".to_owned()
        } else {
            self.cells.to_string()
        }
    }
    fn cells(&self) -> u64 {
        self.cells
    }
    fn elaborates(&self) -> bool {
        true
    }
}

/// The variants to run and the ones skipped, with the reason printed. `manifest` and `corpus`
/// name the corpus in messages and ids.
pub(crate) fn select_in<'a, V: Entry>(
    variants: &'a [V],
    corpus: Corpus,
    ids: &[String],
    max_cells: u64,
    max_size: &str,
) -> Result<(Vec<&'a V>, Vec<Skipped>)> {
    let known: BTreeSet<&str> = variants.iter().map(Entry::id).collect();
    if let Some(bad) = ids.iter().find(|i| !known.contains(i.as_str())) {
        bail!("{bad} is not a variant of {}", corpus.manifest());
    }
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in variants {
        if !ids.is_empty() && !ids.iter().any(|i| i == v.id()) {
            continue;
        }
        let reason = if !v.elaborates() {
            Some("the elaborate target does not apply".to_owned())
        } else if v.cells() > max_cells {
            Some(format!("{} cells is above --max-size {max_size}", v.size()))
        } else {
            None
        };
        match reason {
            Some(reason) => skipped.push(Skipped {
                design_id: corpus.design_id(v.id()),
                reason,
            }),
            None => run.push(v),
        }
    }
    Ok((run, skipped))
}

/// [`select_in`] over the variants of the PULP manifest.
pub(crate) fn select<'a>(
    m: &'a Manifest,
    ids: &[String],
    max_cells: u64,
    max_size: &str,
) -> Result<(Vec<&'a Variant>, Vec<Skipped>)> {
    select_in(&m.variant, Corpus::Pulp, ids, max_cells, max_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(id: &str, size: &str, cells: u64, targets: &[&str]) -> Variant {
        Variant {
            id: id.into(),
            base: None,
            design: "D".into(),
            description: "d".into(),
            top: "t".into(),
            size: size.into(),
            cells,
            period: "1.0 ns".into(),
            asap7_period_ps: None,
            sky130_period_ps: None,
            sky130_period_source: None,
            sky130_min_ps: None,
            sky130_min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            technologies: vec![],
            slang_args: vec![],
            macros: vec![],
            targets: targets.iter().map(|t| (*t).to_owned()).collect(),
            blocks: vec![],
        }
    }

    #[test]
    fn selection_skips_large_variants_with_a_reason() {
        let m = Manifest {
            variant: vec![
                variant("a.x", "20k", 20_000, &["elaborate"]),
                variant("b.y", "10M", 10_000_000, &["elaborate"]),
                variant("c.z", "1M", 1_000_000, &[]),
            ],
        };
        let (run, skipped) = select(&m, &[], 5_000_000, "5M").unwrap();
        assert_eq!(
            run.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            ["a.x"]
        );
        assert_eq!(
            skipped,
            [
                Skipped {
                    design_id: "pulp/b.y".into(),
                    reason: "10M cells is above --max-size 5M".into()
                },
                Skipped {
                    design_id: "pulp/c.z".into(),
                    reason: "the elaborate target does not apply".into()
                },
            ]
        );
        let (run, skipped) = select(&m, &["b.y".into()], 100_000_000, "100M").unwrap();
        assert_eq!(run.len(), 1);
        assert_eq!(skipped, []);
        let e = select(&m, &["q.q".into()], 1, "1").unwrap_err();
        assert_eq!(
            e.to_string(),
            "q.q is not a variant of bench/corpus/pulp.toml"
        );
    }
}
