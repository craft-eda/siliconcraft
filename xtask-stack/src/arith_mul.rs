//! The multiplier rows of `bench arith` and the published numbers its rows are set against
//! (`bench/reference/arith-published.toml`).
//!
//! A multiplier row is one form (`sc_synth::multipliers::MulForm`) at one width, signed or
//! unsigned, built, checked against the integer product and covered for delay
//! (`sc_synth::multipliers::multiplier_row`). The Dadda counts of the tree and the number of
//! Booth rows are set against their published values, and the final adder against the bounds of
//! Snir and the logarithmic depth.

use std::path::Path;

use anyhow::{Result, anyhow};
use sc_synth::multipliers::{MulForm, MulRow, multiplier_row};
use sc_synth::prefix::AdderArch;
use sc_synth::{MapOpts, MatchLib, RegionRun};
use serde::{Deserialize, Serialize};

/// One row of the table of prefix adder sizes of the published reference.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct PrefixRef {
    /// The key of `docs/references.toml`.
    pub source: String,
    /// The table of the source.
    pub table: String,
    /// The input bits of the adder.
    pub input_bits: usize,
    /// The levels (depth) of the graph.
    pub level: u32,
    /// The size bound of Snir at that level.
    pub snir_bound: usize,
    /// The Sklansky size, when the source gives it.
    pub sklansky: Option<usize>,
    /// The size of the area heuristic, when the source gives it.
    pub area_heuristic: Option<usize>,
    /// The best known size before the source.
    pub best_known: usize,
    /// The size of the method of the source.
    pub arithtreerl: usize,
}

#[derive(Deserialize)]
struct PublishedFile {
    prefix_size: Vec<PrefixRef>,
}

/// The rows of the table of prefix adder sizes, from `bench/reference/arith-published.toml`.
///
/// # Errors
/// When the file cannot be read or has another shape.
pub(crate) fn load_prefix_refs(root: &Path) -> Result<Vec<PrefixRef>> {
    let path = root.join("bench/reference/arith-published.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    let file: PublishedFile =
        toml::from_str(&text).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    Ok(file.prefix_size)
}

/// The published row for an adder of `width` bits at `depth` levels.
pub(crate) fn find_ref(refs: &[PrefixRef], width: usize, depth: u32) -> Option<&PrefixRef> {
    refs.iter()
        .find(|r| r.input_bits == width && r.level == depth)
}

/// The multiplier jobs in row order: by width as given, unsigned before signed, the forms in
/// the order of [`MulForm::ALL`].
pub(crate) fn mul_jobs(widths: &[usize]) -> Vec<(MulForm, usize, bool)> {
    let mut jobs = Vec::new();
    for &w in widths {
        for signed in [false, true] {
            for form in MulForm::ALL {
                jobs.push((form, w, signed));
            }
        }
    }
    jobs
}

/// The published values of a row: the rows of partial products (the multiplier bits for the AND
/// array, the digits for Booth: `ceil((n + 1) / r)` unsigned and `ceil(n / r)` signed, for the
/// radix `2^r`) and, for the unsigned AND array, the full and half adders of the Dadda tree
/// (`n^2 - 4n + 3` and `n - 1`).
pub(crate) fn expected(form: MulForm, n: usize, signed: bool) -> (usize, Option<(usize, usize)>) {
    let k = n + usize::from(!signed);
    match form {
        MulForm::AndDadda => (n, (!signed && n >= 2).then(|| (n * n - 4 * n + 3, n - 1))),
        MulForm::Booth4 => (k.div_ceil(2), None),
        MulForm::Booth8 => (k.div_ceil(3), None),
    }
}

/// One JSON row of a multiplier.
#[derive(Serialize)]
pub(crate) struct MulJson {
    form: &'static str,
    /// Only the bench builds this form.
    bench_only: bool,
    width: usize,
    signed: bool,
    rows: usize,
    rows_published: usize,
    full_adders: usize,
    half_adders: usize,
    /// Full adders with a constant 1 input, counted in `full_adders`.
    const_one_counters: usize,
    full_adders_published: Option<usize>,
    half_adders_published: Option<usize>,
    /// The counts and the rows equal their published values (where there is one).
    matches_published: bool,
    adder_positions: usize,
    adder_size: usize,
    adder_depth: u32,
    adder_snir_deficiency: i64,
    adder_log_depth_gap: i64,
    delay_ps: f64,
    area_um2: f64,
    cells: usize,
    aig_levels: u32,
    fanout_max: u32,
    patterns: u64,
}

fn json_row(r: &MulRow) -> MulJson {
    let (rows_pub, dadda) = expected(r.form, r.width, r.signed);
    let sn = super::arith_bench::snir(&AdderArch::CANONICAL.graph(r.positions));
    let counts_ok = dadda.is_none_or(|(f, h)| (f, h) == (r.full, r.half));
    MulJson {
        form: r.form.name(),
        bench_only: r.form.bench_only(),
        width: r.width,
        signed: r.signed,
        rows: r.rows,
        rows_published: rows_pub,
        full_adders: r.full,
        half_adders: r.half,
        const_one_counters: r.const_in,
        full_adders_published: dadda.map(|d| d.0),
        half_adders_published: dadda.map(|d| d.1),
        matches_published: counts_ok && r.rows == rows_pub,
        adder_positions: r.positions,
        adder_size: sn.size,
        adder_depth: sn.depth,
        adder_snir_deficiency: sn.deficiency,
        adder_log_depth_gap: sn.log_gap,
        delay_ps: super::arith_bench::ps(r.delay_fs),
        area_um2: r.area_um2,
        cells: r.cells,
        aig_levels: r.aig_levels,
        fanout_max: r.fanout_max,
        patterns: r.patterns,
    }
}

/// The multiplier rows for `widths`, in parallel on `threads`, in row order.
///
/// # Errors
/// A form that is not the product, or a failed cover.
pub(crate) fn rows(
    lib: &MatchLib,
    mopts: &MapOpts,
    run: &RegionRun<'_>,
    widths: &[usize],
    threads: usize,
) -> Result<Vec<MulJson>> {
    let jobs = mul_jobs(widths);
    let done: Vec<Result<MulRow, String>> = sc_kernel::run_at(threads, || {
        sc_kernel::try_map(&jobs, |k, &job| {
            Ok(multiplier_row(lib, mopts, run, job, k as u64)
                .map_err(|d| format!("{} {}", d.code().as_str(), d.message)))
        })
    })
    .map_err(|d| anyhow!("{}", d.message))?
    .map_err(|d| anyhow!("{}", d.message))?;
    let mut out = Vec::with_capacity(jobs.len());
    for (&(form, w, signed), r) in jobs.iter().zip(done) {
        let r = r.map_err(|e| anyhow!("{} {w} signed {signed}: {e}", form.name()))?;
        out.push(json_row(&r));
    }
    Ok(out)
}

/// Prints the multiplier table.
pub(crate) fn print(rows: &[MulJson]) {
    println!(
        "{:>5} {:>6} {:>13} {:>5} {:>6} {:>6} {:>6} {:>5} {:>4} {:>5} {:>5} {:>9} {:>10} {:>7} {:>5}  published",
        "width",
        "signed",
        "form",
        "rows",
        "fa",
        "ha",
        "constc",
        "add_s",
        "d",
        "snir",
        "dlog",
        "delay_ps",
        "area_um2",
        "cells",
        "aig"
    );
    for r in rows {
        println!(
            "{:>5} {:>6} {:>13} {:>5} {:>6} {:>6} {:>6} {:>5} {:>4} {:>5} {:>5} {:>9.1} {:>10.1} {:>7} {:>5}  {}",
            r.width,
            r.signed,
            r.form,
            r.rows,
            r.full_adders,
            r.half_adders,
            r.const_one_counters,
            r.adder_size,
            r.adder_depth,
            r.adder_snir_deficiency,
            r.adder_log_depth_gap,
            r.delay_ps,
            r.area_um2,
            r.cells,
            r.aig_levels,
            if r.matches_published {
                "match"
            } else {
                "differs"
            }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{expected, find_ref, load_prefix_refs, mul_jobs};
    use sc_synth::multipliers::MulForm;

    fn root() -> std::path::PathBuf {
        std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"))
            .join("..")
    }

    /// The job order is fixed: widths as given, unsigned before signed, forms in table order,
    /// the same on every call.
    #[test]
    fn the_row_order_is_deterministic() {
        let a = mul_jobs(&[8, 16]);
        assert_eq!(a, mul_jobs(&[8, 16]));
        assert_eq!(a.len(), 2 * 2 * MulForm::ALL.len());
        assert_eq!(a[0], (MulForm::AndDadda, 8, false));
        assert_eq!(a[1], (MulForm::Booth4, 8, false));
        assert_eq!(a[3], (MulForm::AndDadda, 8, true));
        assert_eq!(a[6], (MulForm::AndDadda, 16, false));
    }

    /// The published counts: Dadda (n = 8: 35 full, 7 half), Booth rows `ceil((n + 1) / 2)`.
    #[test]
    fn the_published_values_are_the_formulas() {
        assert_eq!(expected(MulForm::AndDadda, 8, false), (8, Some((35, 7))));
        assert_eq!(expected(MulForm::AndDadda, 8, true), (8, None));
        assert_eq!(expected(MulForm::Booth4, 8, false).0, 5);
        assert_eq!(expected(MulForm::Booth4, 8, true).0, 4);
        assert_eq!(expected(MulForm::Booth8, 53, false).0, 18);
    }

    /// The reference data holds the nine rows of the table and each satisfies its own identity:
    /// the size bound of Snir is `2n - 2 - level`, and no size is below the bound.
    #[test]
    fn the_published_prefix_rows_are_consistent() {
        let refs = load_prefix_refs(&root()).unwrap();
        assert_eq!(refs.len(), 9);
        for r in &refs {
            assert_eq!(
                r.snir_bound,
                2 * r.input_bits - 2 - r.level as usize,
                "{r:?}"
            );
            assert!(
                r.best_known >= r.snir_bound && r.arithtreerl >= r.snir_bound,
                "{r:?}"
            );
            assert!(r.arithtreerl <= r.best_known, "{r:?}");
            assert_eq!(r.source, "lai24");
        }
        assert_eq!(find_ref(&refs, 64, 6).map(|r| r.best_known), Some(167));
        assert_eq!(find_ref(&refs, 128, 10).map(|r| r.arithtreerl), Some(244));
        assert!(find_ref(&refs, 64, 5).is_none());
    }

    /// Our Sklansky graph has the size that the published table gives for it (192 operators at
    /// 64 bits and 448 at 128), and no catalogue graph at a published depth is below the best
    /// known size, which would be a miscounted graph. Mutation: a Sklansky builder that drops one
    /// operator fails the first assertion.
    #[test]
    fn our_graphs_are_consistent_with_the_published_sizes() {
        let refs = load_prefix_refs(&root()).unwrap();
        for r in refs.iter().filter(|r| r.sklansky.is_some()) {
            let g = sc_synth::prefix::PrefixGraph::sklansky(r.input_bits);
            let s = crate::arith_bench::snir(&g);
            assert_eq!(Some(s.size), r.sklansky, "{r:?}");
            assert_eq!(s.depth, r.level);
        }
        for n in [64usize, 128] {
            for a in sc_synth::prefix::AdderArch::catalogue(n) {
                let s = crate::arith_bench::snir(&a.graph(n));
                if let Some(p) = find_ref(&refs, n, s.depth) {
                    assert!(s.size >= p.snir_bound, "{} {n}: {s:?}", a.name());
                    assert!(s.size >= p.arithtreerl, "{} {n}: {s:?}", a.name());
                }
            }
        }
    }
}
