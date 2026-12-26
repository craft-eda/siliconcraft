//! The variants a sweep runs and the ones it skips, with the reason.

use std::collections::BTreeSet;

use anyhow::{Result, bail};

use super::results::Skipped;
use super::rtl_bench::Variant;

/// The variants to run and the ones skipped, with the reason printed. A variant above
/// `max_cells`, or of unknown size (no `cells` in `bench/corpus/rtl-bench-periods.toml`) when a
/// limit is set (`u64::MAX` is none), is skipped; a variant that `ids` names runs whatever its
/// size.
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
        let named = ids.contains(&v.id);
        if !ids.is_empty() && !named {
            continue;
        }
        let reason = if named {
            None
        } else if v.cells == 0 && max_cells != u64::MAX {
            Some(format!(
                "its size is unknown (no `cells` in bench/corpus/rtl-bench-periods.toml) and --max-size {max_size} is set"
            ))
        } else if v.cells > max_cells {
            Some(format!("{} cells is above --max-size {max_size}", v.cells))
        } else {
            None
        };
        match reason {
            Some(reason) => skipped.push(Skipped {
                design_id: super::set::design_id(&v.id),
                reason,
            }),
            None => run.push(v),
        }
    }
    Ok((run, skipped))
}

/// Fails when a variant of `names` is among the `skipped`: a variant that a command line or the
/// nightly list names is an explicit request, so what keeps it from running is an error before
/// any run, and only a sweep that names nothing skips it, with the reason.
///
/// # Errors
/// The first named variant that cannot run, with its reason.
pub(crate) fn refuse_named(names: &[String], skipped: &[Skipped]) -> Result<()> {
    for n in names {
        let id = super::set::design_id(n);
        if let Some(s) = skipped.iter().find(|s| s.design_id == id) {
            bail!("{n} cannot run: {}", s.reason);
        }
    }
    Ok(())
}

/// The options that a variant whose constraint files are read as they are cannot take: the files
/// have their own clocks, so a period of the run, a front point, the scan variant and the order
/// of the buffer trees that the chip steps do not have would be recorded for a run that did not
/// use them.
#[derive(Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per option of the command line"
)]
pub(crate) struct ListedFiles {
    pub period_ps: bool,
    pub front: bool,
    pub scan: bool,
    pub placed_order: bool,
}

/// The variants of `all` that take the options `o`, and the others skipped with the reason that
/// names the variant and the option.
pub(crate) fn without_listed_files_options(
    all: Vec<Variant>,
    pkg: &std::path::Path,
    o: &ListedFiles,
) -> (Vec<Variant>, Vec<Skipped>) {
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in all {
        let listed = !v.sdc.is_empty() && v.kit_sdc(pkg).is_none();
        let option = [
            (o.period_ps, "--period-ps"),
            (o.front, "--front, --front-at and --min-search"),
            (o.scan, "--set corpus.scan=true"),
            (o.placed_order, "--buffer-order placed"),
        ]
        .into_iter()
        .find_map(|(on, name)| (on && listed).then_some(name));
        match option {
            Some(name) => skipped.push(Skipped {
                design_id: super::set::design_id(&v.id),
                reason: format!(
                    "{} reads its constraint files as they are ({}), so {name} does not apply",
                    v.id,
                    v.sdc.join(", ")
                ),
            }),
            None => run.push(v),
        }
    }
    (run, skipped)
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
    fn only_a_named_variant_that_was_skipped_is_an_error() {
        let skipped = [Skipped {
            design_id: "pulp/a.x".into(),
            reason: "no model for its macros".into(),
        }];
        refuse_named(&[], &skipped).unwrap();
        refuse_named(&["b.y".into()], &skipped).unwrap();
        let e = refuse_named(&["b.y".into(), "a.x".into()], &skipped).unwrap_err();
        assert_eq!(e.to_string(), "a.x cannot run: no model for its macros");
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
            ["a.x"]
        );
        assert_eq!(
            skipped,
            [
                Skipped {
                    design_id: "pulp/b.y".into(),
                    reason: "10000000 cells is above --max-size 5M".into()
                },
                Skipped {
                    design_id: "pulp/c.z".into(),
                    reason: "its size is unknown (no `cells` in \
                        bench/corpus/rtl-bench-periods.toml) and --max-size 5M is set"
                        .into()
                }
            ]
        );
        // No limit: a variant of unknown size runs, and a named one runs whatever its size.
        let (run, skipped) = select_in(&all, &[], u64::MAX, "").unwrap();
        assert_eq!((run.len(), skipped.len()), (3, 0));
        let (run, _) = select_in(&all, &["c.z".into()], 5_000_000, "5M").unwrap();
        assert_eq!(run.len(), 1);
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
