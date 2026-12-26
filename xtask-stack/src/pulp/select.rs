//! The variants a sweep runs and the ones it skips, with the reason.

use std::collections::BTreeSet;

use anyhow::{Result, bail};

use super::results::Skipped;
use super::rtl_bench::Variant;

/// The variants to run and the ones skipped, with the reason printed: a variant above `max_cells`
/// is skipped; a variant without a cell estimate is never above it.
///
/// # Errors
/// An id of `ids` is no variant of the manifest.
pub(crate) fn select_in<'a>(
    variants: &'a [Variant],
    ids: &[String],
    max_cells: u64,
    max_size: &str,
) -> Result<(Vec<&'a Variant>, Vec<Skipped>)> {
    let known: BTreeSet<&str> = variants.iter().map(|v| v.id.as_str()).collect();
    if let Some(bad) = ids.iter().find(|i| !known.contains(i.as_str())) {
        bail!("{bad} is not a variant of {}", super::set::MANIFEST);
    }
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in variants {
        if !ids.is_empty() && !ids.contains(&v.id) {
            continue;
        }
        if v.cells > max_cells {
            skipped.push(Skipped {
                design_id: super::set::design_id(&v.id),
                reason: format!("{} cells is above --max-size {max_size}", v.cells),
            });
        } else {
            run.push(v);
        }
    }
    Ok((run, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(id: &str, cells: u64) -> Variant {
        Variant {
            id: id.into(),
            cells,
            ..Variant::default()
        }
    }

    #[test]
    fn selection_skips_large_variants_with_a_reason() {
        let all = vec![
            variant("a.x", 20_000),
            variant("b.y", 10_000_000),
            variant("c.z", 0),
        ];
        let (run, skipped) = select_in(&all, &[], 5_000_000, "5M").unwrap();
        assert_eq!(
            run.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            ["a.x", "c.z"]
        );
        assert_eq!(
            skipped,
            [Skipped {
                design_id: "pulp/b.y".into(),
                reason: "10000000 cells is above --max-size 5M".into()
            }]
        );
        let (run, skipped) = select_in(&all, &["b.y".into()], 100_000_000, "100M").unwrap();
        assert_eq!(run.len(), 1);
        assert_eq!(skipped, []);
        let e = select_in(&all, &["q.q".into()], 1, "1").unwrap_err();
        assert_eq!(
            e.to_string(),
            "q.q is not a variant of bench/corpus/rtl-bench.toml"
        );
    }
}
