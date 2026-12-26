//! The corpus manifest `bench/corpus/pulp.toml`, generated from the PULP package.
//!
//! Every field comes from a file of the package: the variants and their tops from `targets.mk`,
//! the name, the cell count estimate and the clock period from the table "Included designs"
//! of `README.md`, the technologies from `<variant>/<technology>/default.sdc`, the Slang
//! options from `yosys-slang.args`, the black-box cells (memory macros) from the `yosys
//! blackbox` lines of `<technology>/yosys.tcl`, and the ASAP7 period from `set clk_period` in
//! the SDC. The sky130 period is the one field that is not from the package: the package has no
//! sky130 constraint file, so `sky130_period_ps` and its source per value come from the table
//! `bench/corpus/pulp-periods.toml`, read at build time (a variant without an entry has none).
//! The manifest holds no file list, version or hash: the file lists stay in the
//! package and the nix file pins it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::kit::Kit;
use super::pnr::Flow;

/// The manifest, relative to the workspace root.
pub(crate) const MANIFEST: &str = "bench/corpus/pulp.toml";

/// A benchmark target of the corpus.
pub(crate) const TARGETS: [&str; 4] = ["elaborate", "synth", "full-flow", "pnr"];

/// The periods file, read at build time so that the manifest is a function of the package and of
/// this file only.
const PERIODS_TOML: &str = include_str!("../../../bench/corpus/pulp-periods.toml");

/// The periods file: one entry per variant that has a sky130 period.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Periods {
    #[serde(default)]
    pub period: Vec<PeriodEntry>,
}

/// The sky130 clock period of one variant and where the value comes from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PeriodEntry {
    pub variant: String,
    pub sky130_period_ps: u64,
    pub source: String,
    /// The smallest period the flow of `sky130_period_ps` meets (the search of
    /// `bench corpus pnr --min-search`), and where it comes from.
    #[serde(default)]
    pub sky130_min_ps: Option<u64>,
    #[serde(default)]
    pub min_source: Option<String>,
    /// The smallest period the competitor flow meets on this design, and its source.
    #[serde(default)]
    pub orfs_min_ps: Option<u64>,
    #[serde(default)]
    pub orfs_min_source: Option<String>,
    /// The smallest achieved period over all runs of the search of each flow (the flow is not
    /// monotone in the target, so it can lie below the smallest met target), and its source.
    #[serde(default)]
    pub sky130_best_ps: Option<u64>,
    #[serde(default)]
    pub best_source: Option<String>,
    #[serde(default)]
    pub orfs_best_ps: Option<u64>,
    #[serde(default)]
    pub orfs_best_source: Option<String>,
    /// The relaxed period of the placed fronts and the start of their minimum search, and its
    /// source. At or above every minimum of the variant.
    #[serde(default)]
    pub pnr_relaxed_ps: Option<u64>,
    #[serde(default)]
    pub pnr_relaxed_source: Option<String>,
    /// The clock period of the flow on `--kit asap7-mvt` and its source: the package constraint
    /// file is for the RVT kit, so the multi-Vt kit has a period of its own.
    #[serde(default)]
    pub asap7_mvt_period_ps: Option<u64>,
    #[serde(default)]
    pub asap7_mvt_period_source: Option<String>,
}

impl Periods {
    /// The table of the repository.
    pub(crate) fn builtin() -> Result<Periods> {
        Periods::parse(PERIODS_TOML)
    }

    /// Parses the table: a period is above 0, its source is not empty, a variant is listed once.
    pub(crate) fn parse(text: &str) -> Result<Periods> {
        let p: Periods = toml::from_str(text).context("parsing bench/corpus/pulp-periods.toml")?;
        let mut seen = std::collections::BTreeSet::new();
        for e in &p.period {
            if !seen.insert(e.variant.as_str()) {
                bail!("pulp-periods.toml: variant {} is listed twice", e.variant);
            }
            if e.sky130_period_ps == 0 {
                bail!("pulp-periods.toml: variant {} has period 0", e.variant);
            }
            if e.source.trim().is_empty() {
                bail!("pulp-periods.toml: variant {} has no source", e.variant);
            }
            match (e.sky130_min_ps, &e.min_source) {
                (Some(0), _) => bail!("pulp-periods.toml: variant {} has min period 0", e.variant),
                (Some(_), None) => {
                    bail!(
                        "pulp-periods.toml: variant {} has a min period and no min_source",
                        e.variant
                    )
                }
                (None, Some(_)) => {
                    bail!(
                        "pulp-periods.toml: variant {} has a min_source and no min period",
                        e.variant
                    )
                }
                (Some(_), Some(s)) => {
                    if s.trim().is_empty() {
                        bail!(
                            "pulp-periods.toml: variant {} has an empty min_source",
                            e.variant
                        );
                    }
                }
                (None, None) => {}
            }
            match (e.orfs_min_ps, &e.orfs_min_source) {
                (Some(0), _) => bail!(
                    "pulp-periods.toml: variant {} has ORFS min period 0",
                    e.variant
                ),
                (Some(_), Some(s)) if !s.trim().is_empty() => {}
                (None, None) => {}
                _ => bail!(
                    "pulp-periods.toml: variant {}: orfs_min_ps and orfs_min_source go together",
                    e.variant
                ),
            }
            for (field, ps, src) in [
                ("sky130_best_ps", e.sky130_best_ps, &e.best_source),
                ("orfs_best_ps", e.orfs_best_ps, &e.orfs_best_source),
                (
                    "asap7_mvt_period_ps",
                    e.asap7_mvt_period_ps,
                    &e.asap7_mvt_period_source,
                ),
            ] {
                match (ps, src) {
                    (Some(0), _) => bail!("pulp-periods.toml: variant {}: {field} is 0", e.variant),
                    (Some(_), Some(s)) if !s.trim().is_empty() => {}
                    (None, None) => {}
                    _ => bail!(
                        "pulp-periods.toml: variant {}: {field} and its source go together",
                        e.variant
                    ),
                }
            }
            check_relaxed(
                &e.variant,
                e.pnr_relaxed_ps,
                e.pnr_relaxed_source.as_deref(),
                e.sky130_min_ps,
                e.orfs_min_ps,
            )?;
        }
        Ok(p)
    }
}

/// The placed relaxed period is above 0, has a source and is at or above both minima.
fn check_relaxed(
    id: &str,
    relaxed: Option<u64>,
    source: Option<&str>,
    ours: Option<u64>,
    orfs: Option<u64>,
) -> Result<()> {
    match (relaxed, source) {
        (None, None) => return Ok(()),
        (Some(_), None) => bail!("variant {id}: pnr_relaxed_ps has no pnr_relaxed_source"),
        (None, Some(_)) => bail!("variant {id}: pnr_relaxed_source has no pnr_relaxed_ps"),
        (Some(0), _) => bail!("variant {id}: pnr_relaxed_ps is 0"),
        (Some(_), Some(s)) if s.trim().is_empty() => {
            bail!("variant {id}: pnr_relaxed_source is empty")
        }
        (Some(_), Some(_)) => {}
    }
    let r = relaxed.unwrap_or(0);
    for (field, m) in [("sky130_min_ps", ours), ("orfs_min_ps", orfs)] {
        if let Some(m) = m
            && m > r
        {
            bail!("variant {id}: pnr_relaxed_ps {r} is below {field} {m}");
        }
    }
    Ok(())
}

/// The manifest file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    /// The variants, in the order of `targets.mk`.
    pub variant: Vec<Variant>,
}

/// One variant of the package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Variant {
    /// `design.variant`, the name of `targets.mk` and the stable key in results.
    pub id: String,
    /// The variant of the package this corpus variant is made from, by the copies of
    /// `bench/corpus/pulp-replace.toml` (`[[derived]]`). Absent: a variant of the package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The design name of the README table.
    pub design: String,
    /// The description of the README table.
    pub description: String,
    /// The top module (`<id>.TOP` of `targets.mk`).
    pub top: String,
    /// The cell count estimate of the README table, as written.
    pub size: String,
    /// The same estimate as a number.
    pub cells: u64,
    /// The clock period of the README table, as written (`TBD` when not yet set).
    pub period: String,
    /// The period of the ASAP7 SDC (`set clk_period`), in ps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asap7_period_ps: Option<u64>,
    /// The sky130 clock period in ps (`bench/corpus/pulp-periods.toml`; the package has no sky130
    /// constraint file). Absent: the variant has no sky130 period yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sky130_period_ps: Option<u64>,
    /// Where `sky130_period_ps` comes from; present exactly when the period is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sky130_period_source: Option<String>,
    /// The smallest sky130 period the flow meets, in ps (`bench/corpus/pulp-periods.toml`, found
    /// by `bench corpus pnr --min-search`). Absent: not searched yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky130_min_ps: Option<u64>,
    /// Where `sky130_min_ps` comes from; present exactly when the period is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky130_min_source: Option<String>,
    /// The smallest sky130 period the competitor flow meets, in ps (`orfs_min_ps` of
    /// `bench/corpus/pulp-periods.toml`). Absent: not searched yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orfs_min_ps: Option<u64>,
    /// Where `orfs_min_ps` comes from; present exactly when the period is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orfs_min_source: Option<String>,
    /// The relaxed period of the placed fronts and of the start of `--min-search`, in ps
    /// (`pnr_relaxed_ps` of `bench/corpus/pulp-periods.toml`), at or above the minima of both
    /// flows. Absent: none set; a front or a search of the variant is then an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pnr_relaxed_ps: Option<u64>,
    /// Where `pnr_relaxed_ps` comes from; present exactly when the period is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pnr_relaxed_source: Option<String>,
    /// The technologies that have an SDC for this variant.
    pub technologies: Vec<String>,
    /// The Slang options of `yosys-slang.args`.
    pub slang_args: Vec<String>,
    /// The cells that the Yosys script keeps as black boxes (memory macros), as written.
    pub macros: Vec<String>,
    /// The benchmark targets that apply.
    pub targets: Vec<String>,
    /// The definitions the flow makes blocks (`design.block`) right after `elaborate`, by their
    /// RTL name (`blocks` of a `[[derived]]` entry of `bench/corpus/pulp-replace.toml`). A variant
    /// with blocks runs synthesis only: `targets` never has `pnr` or `full-flow`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<String>,
}

/// The most blocks of one variant (one step each, `synth::BLOCK_STEPS`).
pub(crate) const MAX_BLOCKS: usize = 4;

impl Variant {
    /// The names of the block steps of the flow, one per entry of `blocks`, after `elaborate`.
    ///
    /// # Errors
    /// More than `MAX_BLOCKS` blocks, an empty or doubled name.
    pub(crate) fn block_steps(&self) -> Result<Vec<&'static str>> {
        check_blocks(&self.id, &self.blocks)?;
        Ok(super::synth::BLOCK_STEPS[..self.blocks.len()].to_vec())
    }

    /// The directory of the variant in the package `pkg`: that of `base` for a derived variant.
    ///
    /// # Errors
    /// The id is not `design.variant`.
    pub(crate) fn package_dir(&self, pkg: &Path) -> Result<std::path::PathBuf> {
        let id = self.base.as_deref().unwrap_or(&self.id);
        let (family, name) = id.split_once('.').context("id is not design.variant")?;
        Ok(pkg.join(family).join("variants").join(name))
    }

    /// The clock period in ps the flow of `kit` runs at, and where it comes from. `over` is the
    /// period of `--period-ps` (a measurement, say so where it is used).
    ///
    /// ASAP7: `over`, else `asap7_period_ps` (`None` when the SDC has none); multi-Vt ASAP7: `over`, else `asap7_mvt_period_ps` of the periods file, an error without one. sky130: `over`,
    /// else `sky130_period_ps`; a variant without one is an error, never a default.
    pub(crate) fn period_ps(&self, kit: Kit, over: Option<u64>) -> Result<Option<Period>> {
        if over == Some(0) {
            bail!("--period-ps 0: a clock period is above 0");
        }
        if let Some(ps) = over {
            return Ok(Some(Period {
                ps,
                source: format!("--period-ps {ps} (a measurement, not a target)"),
                in_sdc: true,
            }));
        }
        match kit {
            Kit::Asap7Mvt => {
                let periods = Periods::builtin()?;
                let entry = periods.period.iter().find(|e| e.variant == self.id);
                match entry
                    .and_then(|e| e.asap7_mvt_period_ps.zip(e.asap7_mvt_period_source.clone()))
                {
                    Some((ps, source)) => Ok(Some(Period {
                        ps,
                        source,
                        in_sdc: true,
                    })),
                    None => bail!(
                        "{} has no asap7_mvt_period_ps in bench/corpus/pulp-periods.toml; the multi-Vt period is never taken from the RVT constraint file (measure with --period-ps)",
                        self.id
                    ),
                }
            }
            Kit::Asap7 => Ok(self.asap7_period_ps.map(|ps| Period {
                ps,
                source: "set clk_period of asap7/default.sdc of the package".to_owned(),
                in_sdc: false,
            })),
            Kit::Sky130 => match (self.sky130_period_ps, &self.sky130_period_source) {
                (Some(ps), Some(source)) => Ok(Some(Period {
                    ps,
                    source: source.clone(),
                    in_sdc: true,
                })),
                _ => bail!(
                    "{} has no sky130_period_ps in bench/corpus/pulp-periods.toml; the sky130 period is never taken from the ASAP7 file (measure with --period-ps)",
                    self.id
                ),
            },
        }
    }
}

impl Variant {
    /// The relaxed period of the placed fronts and the start of `--min-search`, with its source.
    /// Never `sky130_period_ps`, which is the relaxed period of the synthesis benches.
    ///
    /// # Errors
    /// The variant has no `pnr_relaxed_ps`, or another kit than sky130.
    pub(crate) fn pnr_relaxed(&self, kit: Kit) -> Result<Period> {
        if kit != Kit::Sky130 {
            bail!("{}: pnr_relaxed_ps is a sky130 period", self.id);
        }
        match (self.pnr_relaxed_ps, &self.pnr_relaxed_source) {
            (Some(ps), Some(source)) => Ok(Period {
                ps,
                source: source.clone(),
                in_sdc: true,
            }),
            _ => bail!(
                "{} has no pnr_relaxed_ps in bench/corpus/pulp-periods.toml; a placed front or search starts from it",
                self.id
            ),
        }
    }
}

/// One target of a front: its index (`front<index>` is its run folder) and its period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrontTarget {
    pub index: u8,
    pub period: Period,
}

/// The minimum period of `flow` on `v` and its source, if searched.
fn flow_min(v: &Variant, flow: Flow) -> Option<(u64, &String)> {
    match flow {
        Flow::Ours => v.sky130_min_ps.zip(v.sky130_min_source.as_ref()),
        Flow::Orfs => v.orfs_min_ps.zip(v.orfs_min_source.as_ref()),
    }
}

/// The front targets of `v` on `kit` for `flow`, with `r` the placed relaxed period
/// (`pnr_relaxed_ps`, at or above the minima of both flows) and `m` the minimum period of that
/// flow (`sky130_min_ps` for ours, `orfs_min_ps` for ORFS; the minimum of one flow never stands
/// in for the other): `r`, two periods evenly spaced between `m` and `r` (rounded to whole ps
/// toward `r`), `m` and 0.9 `m` (rounded up).
///
/// Index 0 is the relaxed period, 1 and 2 the spaced points, 3 the minimum and 4 0.9 `m`. A
/// target that repeats an earlier one is skipped; the others keep their index. A flow without a
/// minimum has the relaxed period only (see [`front_targets_complete`]). Only sky130 has a
/// stored front; the periods of other kits are refused.
///
/// # Errors
/// No placed relaxed period, a minimum above it, or another kit.
pub(crate) fn front_targets(v: &Variant, kit: Kit, flow: Flow) -> Result<Vec<FrontTarget>> {
    if kit != Kit::Sky130 {
        bail!("{}: the front targets are stored for sky130 only", v.id);
    }
    let relaxed = v.pnr_relaxed(kit)?;
    let r = relaxed.ps;
    let mut all = vec![FrontTarget {
        index: 0,
        period: relaxed.clone(),
    }];
    all[0].period.source = format!("relaxed period: {}", relaxed.source);
    let Some((m, src)) = flow_min(v, flow) else {
        return Ok(all);
    };
    if m > r {
        bail!(
            "{}: pnr_relaxed_ps {r} is below the minimum {m} of the flow",
            v.id
        );
    }
    let mk = |index: u8, ps: u64, what: &str| FrontTarget {
        index,
        period: Period {
            ps,
            source: format!("{what} of {}: {src}", v.id),
            in_sdc: true,
        },
    };
    let span = r - m;
    let third = |k: u64| m + (span * k).div_ceil(3);
    all.push(mk(
        1,
        third(2),
        "one third from the relaxed to the minimum period",
    ));
    all.push(mk(
        2,
        third(1),
        "two thirds from the relaxed to the minimum period",
    ));
    all.push(mk(3, m, "minimum period"));
    all.push(mk(4, (m * 9).div_ceil(10), "0.9 x the minimum period"));
    let mut seen = std::collections::BTreeSet::new();
    all.retain(|t| seen.insert(t.period.ps));
    Ok(all)
}

/// Fails unless `v` has the minimum period of `flow`.
///
/// # Errors
/// The variant has no `sky130_min_ps` (ours) or `orfs_min_ps` (ORFS).
pub(crate) fn front_targets_complete(v: &Variant, kit: Kit, flow: Flow) -> Result<()> {
    front_targets(v, kit, flow)?;
    if flow_min(v, flow).is_none() {
        let field = match flow {
            Flow::Ours => "sky130_min_ps",
            Flow::Orfs => "orfs_min_ps",
        };
        let how = match flow {
            Flow::Ours => "bench corpus pnr --min-search",
            Flow::Orfs => "bench corpus pnr --min-search --flow orfs",
        };
        bail!(
            "{} has no {field} in bench/corpus/pulp-periods.toml; run `{how}` first",
            v.id
        );
    }
    Ok(())
}

/// A clock period of a run and its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Period {
    pub ps: u64,
    pub source: String,
    /// The constraint file of the package has another period, so the copy the flow reads must
    /// be rewritten (`timing::kit_sdc`). False when the file already has this period.
    pub in_sdc: bool,
}

impl Manifest {
    /// Parses a manifest and checks its targets and ids.
    pub(crate) fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(text).context("parsing the PULP manifest")?;
        let mut seen = std::collections::BTreeSet::new();
        for v in &m.variant {
            if !seen.insert(v.id.as_str()) {
                bail!("variant {} is listed twice", v.id);
            }
            if v.id.split('.').count() != 2 {
                bail!("variant id {} is not `design.variant`", v.id);
            }
            if let Some(t) = v.targets.iter().find(|t| !TARGETS.contains(&t.as_str())) {
                bail!("variant {}: unknown target {t}", v.id);
            }
            if v.sky130_period_ps == Some(0) {
                bail!("variant {}: sky130_period_ps is 0", v.id);
            }
            match (&v.sky130_period_ps, &v.sky130_period_source) {
                (Some(_), None) => bail!("variant {}: sky130_period_ps has no source", v.id),
                (None, Some(_)) => bail!("variant {}: sky130_period_source has no period", v.id),
                (Some(_), Some(s)) if s.trim().is_empty() => {
                    bail!("variant {}: sky130_period_source is empty", v.id)
                }
                _ => {}
            }
            match (&v.sky130_min_ps, &v.sky130_min_source) {
                (Some(_), None) => bail!("variant {}: sky130_min_ps has no source", v.id),
                (None, Some(_)) => bail!("variant {}: sky130_min_source has no period", v.id),
                (Some(m), Some(src)) => {
                    if *m == 0 {
                        bail!("variant {}: sky130_min_ps is 0", v.id);
                    }
                    if src.trim().is_empty() {
                        bail!("variant {}: sky130_min_source is empty", v.id);
                    }
                }
                (None, None) => {}
            }
            match (&v.orfs_min_ps, &v.orfs_min_source) {
                (Some(_), None) => bail!("variant {}: orfs_min_ps has no source", v.id),
                (None, Some(_)) => bail!("variant {}: orfs_min_source has no period", v.id),
                (Some(0), _) => bail!("variant {}: orfs_min_ps is 0", v.id),
                (Some(_), Some(src)) if src.trim().is_empty() => {
                    bail!("variant {}: orfs_min_source is empty", v.id)
                }
                _ => {}
            }
            check_relaxed(
                &v.id,
                v.pnr_relaxed_ps,
                v.pnr_relaxed_source.as_deref(),
                v.sky130_min_ps,
                v.orfs_min_ps,
            )?;
            if parse_cells(&v.size)? != v.cells {
                bail!("variant {}: cells {} is not size {}", v.id, v.cells, v.size);
            }
        }
        Ok(m)
    }

    /// The manifest text: a header and the variants.
    pub(crate) fn text(&self) -> Result<String> {
        let body = toml::to_string(self).context("writing the PULP manifest")?;
        Ok(format!(
            "# The variants of the PULP benchmark suite (nix/pulp-bench.nix, SC_PULP_BENCH).\n\
             # Generated by `cargo xtask bench corpus manifest` from the package; do not edit.\n\
             # `cells` and `period` are the estimates of the package README. `targets`: elaborate\n\
             # (a file list), synth (a Yosys script for a technology), full-flow (an SDC and no\n\
             # memory macro) and pnr (an SDC, and no memory macro or views for the memory macros\n\
             # in bench/corpus/pulp-macros.toml). `sky130_period_ps` and its source come from\n\
             # bench/corpus/pulp-periods.toml, not from the package. A variant with a `base` is a\n\
             # corpus variant made from that variant of the package by the source copies of\n\
             # bench/corpus/pulp-replace.toml (`[[derived]]`).\n\n{body}"
        ))
    }
}

/// A cell count as written in the README: `20k`, `1M`.
pub(crate) fn parse_cells(text: &str) -> Result<u64> {
    let t = text.trim();
    let (num, mul) = match t.chars().last() {
        Some('k') => (&t[..t.len() - 1], 1_000),
        Some('M') => (&t[..t.len() - 1], 1_000_000),
        _ => (t, 1),
    };
    let n: u64 = num
        .parse()
        .with_context(|| format!("cell count {text:?} is not a number with k or M"))?;
    Ok(n * mul)
}

/// The variants and tops of `targets.mk`, in order. The `TARGETS :=` list may be written
/// with backslash continuations and repeated; every repetition must be equal.
pub(crate) fn parse_targets_mk(text: &str) -> Result<Vec<(String, String)>> {
    let joined = text.replace("\\\n", " ");
    let mut lists: Vec<Vec<String>> = Vec::new();
    let mut tops: BTreeMap<String, String> = BTreeMap::new();
    for line in joined.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once(":=") else {
            bail!("targets.mk: line {line:?} is not an assignment");
        };
        let lhs = lhs.trim();
        if lhs == "TARGETS" {
            lists.push(rhs.split_whitespace().map(str::to_owned).collect());
        } else if let Some(id) = lhs.strip_suffix(".TOP") {
            if tops.insert(id.to_owned(), rhs.trim().to_owned()).is_some() {
                bail!("targets.mk: {id}.TOP is set twice");
            }
        } else {
            bail!("targets.mk: unknown variable {lhs}");
        }
    }
    let Some(first) = lists.first() else {
        bail!("targets.mk: no TARGETS list");
    };
    if lists.iter().any(|l| l != first) {
        bail!("targets.mk: the TARGETS lists differ");
    }
    let mut out = Vec::new();
    for id in first {
        let top = tops
            .remove(id)
            .with_context(|| format!("targets.mk: {id} has no TOP"))?;
        out.push((id.clone(), top));
    }
    if let Some(extra) = tops.keys().next() {
        bail!("targets.mk: {extra}.TOP names no target");
    }
    Ok(out)
}

/// One row of the README table "Included designs".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadmeRow {
    pub design: String,
    pub variant: String,
    pub size: String,
    pub period: String,
    pub description: String,
}

/// The rows of the table under `## Included designs` of the package README.
pub(crate) fn parse_readme(text: &str) -> Result<Vec<ReadmeRow>> {
    let mut rows = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("## ") {
            inside = line.trim() == "## Included designs";
            continue;
        }
        if !inside || !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        if cells.len() != 5 {
            bail!("README: row {line:?} does not have 5 columns");
        }
        if cells[0] == "Design" || cells[0].starts_with('-') {
            continue;
        }
        rows.push(ReadmeRow {
            design: cells[0].to_owned(),
            variant: cells[1].trim_matches('`').to_owned(),
            size: cells[2].to_owned(),
            period: cells[3].to_owned(),
            description: cells[4].to_owned(),
        });
    }
    if rows.is_empty() {
        bail!("README: no table under `## Included designs`");
    }
    Ok(rows)
}

/// A name with only its lowercase letters and digits: `Snitch Cluster` and `snitch_cluster`
/// both become `snitchcluster`.
fn fold_name(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The non-empty, non-comment lines of a Slang argument file.
pub(crate) fn parse_args_file(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// The patterns of the `yosys blackbox` lines of a Yosys script, as written, `\$` unescaped.
pub(crate) fn blackboxes(script: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in script.lines() {
        if let Some(rest) = line.trim().strip_prefix("yosys blackbox ") {
            for w in rest.split_whitespace() {
                let w = w.strip_prefix("N:").unwrap_or(w).replace("\\$", "$");
                if !out.contains(&w) {
                    out.push(w);
                }
            }
        }
    }
    out
}

/// The value of `set clk_period N` in an SDC, when it is an integer.
pub(crate) fn sdc_period(sdc: &str) -> Option<u64> {
    sdc.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        (w.next()? == "set" && w.next()? == "clk_period")
            .then(|| w.next()?.parse().ok())
            .flatten()
    })
}

/// What a variant has, for the targets that apply.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "five independent facts of the package and the macro data"
)]
pub(crate) struct Has {
    /// A `filelist.f`.
    pub filelist: bool,
    /// A Yosys script for a technology.
    pub script: bool,
    /// An SDC for a technology.
    pub sdc: bool,
    /// Memory macros (black boxes).
    pub macros: bool,
    /// Views for the memory macros (`bench/corpus/pulp-macros.toml`).
    pub views: bool,
}

/// The targets that apply, from what the variant has.
pub(crate) fn applicable(h: Has) -> Vec<String> {
    let mut t = Vec::new();
    if h.filelist {
        t.push("elaborate");
    }
    if h.filelist && h.script {
        t.push("synth");
        if h.sdc && !h.macros {
            t.push("full-flow");
        }
        if h.sdc && (!h.macros || h.views) {
            t.push("pnr");
        }
    }
    t.into_iter().map(str::to_owned).collect()
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}

/// The sorted names of the directories in `dir`.
fn subdirs(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).with_context(|| format!("cannot list {}", dir.display()))? {
        let e = e?;
        if e.file_type()?.is_dir() {
            out.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    out.sort();
    Ok(out)
}

/// The manifest of the package at `pkg`.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the variants of the package"
)]
pub(crate) fn generate(pkg: &Path) -> Result<Manifest> {
    let periods = Periods::builtin()?;
    let views = super::macros::MacroData::builtin()?;
    let targets = parse_targets_mk(&read(&pkg.join("targets.mk"))?)?;
    let readme = parse_readme(&read(&pkg.join("README.md"))?)?;
    let mut variants = Vec::new();
    for (id, top) in targets {
        let (family, name) = id
            .split_once('.')
            .with_context(|| format!("target {id} is not `design.variant`"))?;
        let row = readme
            .iter()
            .find(|r| fold_name(&r.design) == fold_name(family) && r.variant == name)
            .with_context(|| format!("README: no row for {id}"))?;
        let dir = pkg.join(family).join("variants").join(name);
        let has_filelist = dir.join("filelist.f").is_file();
        let args = dir.join("yosys-slang.args");
        let slang_args = if args.is_file() {
            parse_args_file(&read(&args)?)
        } else {
            Vec::new()
        };
        let mut technologies = Vec::new();
        let mut macros = Vec::new();
        let mut has_script = false;
        let mut asap7_period_ps = None;
        for tech in subdirs(&dir)? {
            let sdc = dir.join(&tech).join("default.sdc");
            if !sdc.is_file() {
                continue;
            }
            if tech == "asap7" {
                asap7_period_ps = sdc_period(&read(&sdc)?);
            }
            let script = dir.join(&tech).join("yosys.tcl");
            if script.is_file() {
                has_script = true;
                for b in blackboxes(&read(&script)?) {
                    if !macros.contains(&b) {
                        macros.push(b);
                    }
                }
            }
            technologies.push(tech);
        }
        let targets = applicable(Has {
            filelist: has_filelist,
            script: has_script,
            sdc: !technologies.is_empty(),
            macros: !macros.is_empty(),
            views: views.has_views(&id),
        });
        let mut v = Variant {
            id,
            base: None,
            design: row.design.clone(),
            description: row.description.clone(),
            top,
            cells: parse_cells(&row.size)?,
            size: row.size.clone(),
            period: row.period.clone(),
            asap7_period_ps,
            sky130_period_ps: None,
            sky130_period_source: None,
            sky130_min_ps: None,
            sky130_min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            technologies,
            slang_args,
            macros,
            targets,
            blocks: vec![],
        };
        set_periods(&mut v, &periods);
        variants.push(v);
    }
    add_derived(
        &mut variants,
        &super::filelist::derived()?,
        &periods,
        |id| views.has_views(id),
    )?;
    if let Some(e) = periods
        .period
        .iter()
        .find(|e| !variants.iter().any(|v| v.id == e.variant))
    {
        bail!(
            "pulp-periods.toml: {} is not a variant of the package",
            e.variant
        );
    }
    super::sdc_overlay::check_variants(
        &super::sdc_overlay::overlays()?,
        &variants.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
    )?;
    Ok(Manifest { variant: variants })
}

/// Checks the `blocks` of variant `id`.
///
/// # Errors
/// More than `MAX_BLOCKS` names, an empty name or a name twice.
pub(super) fn check_blocks(id: &str, blocks: &[String]) -> Result<()> {
    if blocks.len() > MAX_BLOCKS {
        bail!("{id}: {} blocks, at most {MAX_BLOCKS}", blocks.len());
    }
    let mut seen = BTreeSet::new();
    for b in blocks {
        if b.trim().is_empty() {
            bail!("{id}: a block has an empty name");
        }
        if !seen.insert(b.as_str()) {
            bail!("{id}: block {b} is listed twice");
        }
    }
    Ok(())
}

/// Sets the periods of `v` and their sources to its row of the periods file, or to none without a
/// row.
fn set_periods(v: &mut Variant, periods: &Periods) {
    let p = periods.period.iter().find(|e| e.variant == v.id);
    v.sky130_period_ps = p.map(|e| e.sky130_period_ps);
    v.sky130_period_source = p.map(|e| e.source.clone());
    v.sky130_min_ps = p.and_then(|e| e.sky130_min_ps);
    v.sky130_min_source = p.and_then(|e| e.min_source.clone());
    v.orfs_min_ps = p.and_then(|e| e.orfs_min_ps);
    v.orfs_min_source = p.and_then(|e| e.orfs_min_source.clone());
    v.pnr_relaxed_ps = p.and_then(|e| e.pnr_relaxed_ps);
    v.pnr_relaxed_source = p.and_then(|e| e.pnr_relaxed_source.clone());
}

/// Adds the derived variants `derived` to `variants`, the package variants: each is a copy of
/// its base with its own id, description, base and sky130 period. A base with memory macros
/// keeps `pnr` only when the derived variant has views of its own (`has_views`).
///
/// # Errors
/// A base is not a variant of the package, or an id is.
fn add_derived(
    variants: &mut Vec<Variant>,
    derived: &[super::filelist::Derived],
    periods: &Periods,
    has_views: impl Fn(&str) -> bool,
) -> Result<()> {
    for d in derived {
        if variants.iter().any(|v| v.id == d.id) {
            bail!("pulp-replace.toml: {} is a variant of the package", d.id);
        }
        let base = variants
            .iter()
            .find(|v| v.id == d.base && v.base.is_none())
            .with_context(|| {
                format!(
                    "pulp-replace.toml: {}: base {} is not a variant of the package",
                    d.id, d.base
                )
            })?;
        let mut v = base.clone();
        v.id.clone_from(&d.id);
        v.base = Some(d.base.clone());
        v.description.clone_from(&d.description);
        check_blocks(&d.id, &d.blocks)?;
        v.blocks.clone_from(&d.blocks);
        if !v.blocks.is_empty() {
            // The flow with blocks is synthesis only.
            v.targets.retain(|t| t == "elaborate" || t == "synth");
        }
        if !v.macros.is_empty() && !has_views(&d.id) {
            v.targets.retain(|t| t != "pnr");
        }
        set_periods(&mut v, periods);
        variants.push(v);
    }
    Ok(())
}

/// Writes the manifest of `pkg`, or with `check` compares it with the file and fails on a
/// difference.
pub(crate) fn run(root: &Path, pkg: &Path, check: bool) -> Result<()> {
    let text = generate(pkg)?.text()?;
    Manifest::parse(&text)?;
    write_or_check(root, MANIFEST, &text, check)
}

/// Writes `text` to the manifest `rel` under `root`, or with `check` fails when the file is not
/// `text`. Shared by the manifests of the corpora.
pub(crate) fn write_or_check(root: &Path, rel: &str, text: &str, check: bool) -> Result<()> {
    let path = root.join(rel);
    if check {
        let have = read(&path)?;
        if have != text {
            bail!("{rel} differs from the package; run `cargo xtask bench corpus manifest`");
        }
        println!("{rel} matches the package");
    } else {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, text).with_context(|| format!("cannot write {rel}"))?;
        println!("wrote {rel}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MK: &str = "# c\nTARGETS := \\\n  a.x \\\n  b.y\n\na.x.TOP := top_a\n\nb.y.TOP := top_b\n\nTARGETS := a.x b.y\n";

    #[test]
    fn targets_mk_gives_ids_and_tops_in_order() {
        let t = parse_targets_mk(MK).unwrap();
        assert_eq!(
            t,
            [
                ("a.x".to_owned(), "top_a".to_owned()),
                ("b.y".to_owned(), "top_b".to_owned())
            ]
        );
    }

    #[test]
    fn targets_mk_rejects_a_missing_top_differing_lists_and_unknown_variables() {
        let e = parse_targets_mk("TARGETS := a.x b.y\na.x.TOP := t\n").unwrap_err();
        assert_eq!(e.to_string(), "targets.mk: b.y has no TOP");
        let e = parse_targets_mk("TARGETS := a.x\nTARGETS := a.y\na.x.TOP := t\n").unwrap_err();
        assert_eq!(e.to_string(), "targets.mk: the TARGETS lists differ");
        let e = parse_targets_mk("TARGETS := a.x\na.x.TOP := t\nFOO := 1\n").unwrap_err();
        assert_eq!(e.to_string(), "targets.mk: unknown variable FOO");
        let e = parse_targets_mk("TARGETS := a.x\na.x.TOP := t\nc.z.TOP := u\n").unwrap_err();
        assert_eq!(e.to_string(), "targets.mk: c.z.TOP names no target");
    }

    const README: &str = "# x\n\n## Included designs\n\nText.\n\n| Design | Variant | Cell count | Clock period | Description |\n";

    #[test]
    fn readme_table_is_read_from_its_section_only() {
        let text = "## Other\n\n| A | B | C | D |\n| - | - | - | - |\n| q | `r` | 1k | 1 ns |\n\n## Included designs\n\n| Design | Variant | Cell count | Clock period | Description |\n| --- | --- | ---: | ---: | --- |\n| Snitch Cluster | `default` | 2M | TBD | Eight cores. |\n| SPI Host | `default` | 20k | 0.5 ns | SPI. |\n\n## Next\n| z | z | z | z |\n";
        let rows = parse_readme(text).unwrap();
        assert_eq!(
            rows,
            [
                ReadmeRow {
                    design: "Snitch Cluster".into(),
                    variant: "default".into(),
                    size: "2M".into(),
                    period: "TBD".into(),
                    description: "Eight cores.".into()
                },
                ReadmeRow {
                    design: "SPI Host".into(),
                    variant: "default".into(),
                    size: "20k".into(),
                    period: "0.5 ns".into(),
                    description: "SPI.".into()
                },
            ]
        );
        // A row without the description column is an error.
        let e = parse_readme(&format!("{README}| A | `b` | 1k | 1 ns |\n")).unwrap_err();
        assert!(e.to_string().contains("does not have 5 columns"), "{e}");
        assert!(parse_readme(&format!("{README}| A | `b` | 1k | 1 ns | d |\n")).is_ok());
        assert!(parse_readme("## Included designs\n\nno table\n").is_err());
    }

    #[test]
    fn names_fold_to_the_directory_names() {
        assert_eq!(fold_name("Snitch Cluster"), fold_name("snitch_cluster"));
        assert_eq!(fold_name("PULP C910"), fold_name("pulp_c910"));
        assert_eq!(fold_name("O-POPE"), fold_name("opope"));
        assert_ne!(fold_name("CVA6"), fold_name("cv32e40p"));
    }

    #[test]
    fn cells_parse_with_k_and_m() {
        assert_eq!(parse_cells("20k").unwrap(), 20_000);
        assert_eq!(parse_cells("1M").unwrap(), 1_000_000);
        assert_eq!(parse_cells("100M").unwrap(), 100_000_000);
        assert!(parse_cells("1G").is_err());
        assert!(parse_cells("").is_err());
    }

    #[test]
    fn blackboxes_and_periods_come_from_the_scripts() {
        let tcl = "yosys blackbox N:tc_sram_blackbox\\$*\nwrite_blackboxes [list =N:x]\nyosys blackbox N:RAMDP_* N:RAMPDP_*\nyosys blackbox N:tc_sram_blackbox\\$*\n";
        assert_eq!(
            blackboxes(tcl),
            ["tc_sram_blackbox$*", "RAMDP_*", "RAMPDP_*"]
        );
        assert_eq!(
            sdc_period("set clk_name clk\nset clk_period 1500\n"),
            Some(1500)
        );
        assert_eq!(sdc_period("set clk_period 1.5\n"), None);
        assert_eq!(sdc_period("create_clock -period 8000\n"), None);
    }

    #[test]
    fn targets_follow_the_files() {
        let has = |filelist, script, sdc, macros, views| {
            applicable(Has {
                filelist,
                script,
                sdc,
                macros,
                views,
            })
        };
        assert_eq!(
            has(true, true, true, false, false),
            ["elaborate", "synth", "full-flow", "pnr"]
        );
        assert_eq!(has(true, true, true, true, false), ["elaborate", "synth"]);
        // Macros with views take the pnr target, not the full flow of `synth`.
        assert_eq!(
            has(true, true, true, true, true),
            ["elaborate", "synth", "pnr"]
        );
        assert_eq!(has(true, true, false, true, true), ["elaborate", "synth"]);
        assert_eq!(has(true, true, false, false, false), ["elaborate", "synth"]);
        assert_eq!(has(true, false, true, false, false), ["elaborate"]);
        assert_eq!(has(false, true, true, false, false), [] as [String; 0]);
    }

    fn variant(id: &str) -> Variant {
        Variant {
            id: id.into(),
            base: None,
            design: "D".into(),
            description: "d".into(),
            top: "t".into(),
            size: "20k".into(),
            cells: 20_000,
            period: "1.0 ns".into(),
            asap7_period_ps: Some(1000),
            sky130_period_ps: None,
            sky130_period_source: None,
            sky130_min_ps: None,
            sky130_min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            technologies: vec!["asap7".into()],
            slang_args: vec!["--ignore-assertions".into()],
            macros: vec![],
            targets: vec!["elaborate".into()],
            blocks: vec![],
        }
    }

    #[test]
    fn the_blocks_key_of_a_derived_variant_is_read_and_makes_it_synthesis_only() {
        let text = "[[replace]]\nvariant = \"x.y\"\nsource = \"s\"\nsha256 = \"0\"\nwith = \"w\"\nreason = \"r\"\n\
                    [[derived]]\nid = \"c.blk\"\nbase = \"c.default\"\ndescription = \"d\"\nblocks = [\"tile\", \"core\"]\n";
        let f: super::super::filelist::ReplaceFile = toml::from_str(text).unwrap();
        assert_eq!(f.derived[0].blocks, ["tile", "core"]);
        // A key the file does not have is refused, `blocks` misspelt included.
        let bad = text.replace("blocks =", "block =");
        assert!(toml::from_str::<super::super::filelist::ReplaceFile>(&bad).is_err());
        let mut base = variant("c.default");
        base.targets = vec![
            "elaborate".into(),
            "synth".into(),
            "full-flow".into(),
            "pnr".into(),
        ];
        let periods = Periods::parse(
            "[[period]]\nvariant = \"c.blk\"\nsky130_period_ps = 5\nsource = \"s\"\n",
        )
        .unwrap();
        let mut vs = vec![base];
        add_derived(&mut vs, &f.derived, &periods, |_| true).unwrap();
        assert_eq!(vs[1].blocks, ["tile", "core"]);
        assert_eq!(vs[1].targets, ["elaborate", "synth"]);
        assert_eq!(vs[1].block_steps().unwrap(), ["block0", "block1"]);
        assert_eq!(vs[0].blocks, Vec::<String>::new());
    }

    #[test]
    fn a_derived_variant_copies_its_base_and_needs_views_of_its_own_for_pnr() {
        let mut base = variant("c.default");
        base.macros = vec!["m".into()];
        base.targets = vec!["elaborate".into(), "synth".into(), "pnr".into()];
        let d = |id: &str, b: &str| super::super::filelist::Derived {
            id: id.into(),
            base: b.into(),
            description: "narrow".into(),
            blocks: vec![],
        };
        let periods = Periods::parse(
            "[[period]]\nvariant = \"c.narrow\"\nsky130_period_ps = 5\nsource = \"s\"\n",
        )
        .unwrap();
        let mut vs = vec![base.clone()];
        add_derived(&mut vs, &[d("c.narrow", "c.default")], &periods, |_| true).unwrap();
        let n = &vs[1];
        assert_eq!(n.id, "c.narrow");
        assert_eq!(n.base.as_deref(), Some("c.default"));
        assert_eq!(n.description, "narrow");
        assert_eq!(n.top, base.top);
        assert_eq!(n.targets, base.targets);
        assert_eq!(n.sky130_period_ps, Some(5));
        assert_eq!(vs[0], base);
        let mut vs = vec![base.clone()];
        add_derived(&mut vs, &[d("c.narrow", "c.default")], &periods, |_| false).unwrap();
        assert_eq!(vs[1].targets, ["elaborate", "synth"]);
        let e = add_derived(
            &mut vec![base.clone()],
            &[d("c.x", "c.none")],
            &periods,
            |_| true,
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "pulp-replace.toml: c.x: base c.none is not a variant of the package"
        );
        let e = add_derived(
            &mut vec![base.clone()],
            &[d("c.default", "c.default")],
            &periods,
            |_| true,
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "pulp-replace.toml: c.default is a variant of the package"
        );
    }

    #[test]
    fn manifest_round_trips_and_rejects_bad_entries() {
        let m = Manifest {
            variant: vec![variant("a.x"), variant("b.y")],
        };
        let text = m.text().unwrap();
        assert!(text.contains("[[variant]]\nid = \"a.x\""), "{text}");
        assert_eq!(Manifest::parse(&text).unwrap(), m);
        let dup = Manifest {
            variant: vec![variant("a.x"), variant("a.x")],
        };
        let e = Manifest::parse(&dup.text().unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "variant a.x is listed twice");
        let mut bad = variant("a.x");
        bad.targets = vec!["route".into()];
        let e = Manifest::parse(&Manifest { variant: vec![bad] }.text().unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "variant a.x: unknown target route");
        let mut bad = variant("a.x");
        bad.cells = 1;
        let e = Manifest::parse(&Manifest { variant: vec![bad] }.text().unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "variant a.x: cells 1 is not size 20k");
        let e = Manifest::parse("[[variant]]\nid = \"a.x\"\nextra = 1\n").unwrap_err();
        assert!(format!("{e:#}").contains("unknown field `extra`"), "{e:#}");
    }

    #[test]
    fn periods_come_from_the_kit_never_from_the_other_kit() {
        let mut v = variant("a.x");
        // ASAP7: the package value, already in the file.
        let p = v.period_ps(Kit::Asap7, None).unwrap().unwrap();
        assert_eq!((p.ps, p.in_sdc), (1000, false));
        // sky130 without a value is an error that names the variant and the file.
        let e = v.period_ps(Kit::Sky130, None).unwrap_err().to_string();
        assert!(e.starts_with("a.x has no sky130_period_ps"), "{e}");
        assert!(e.contains("pulp-periods.toml"), "{e}");
        assert!(v.period_ps(Kit::Sky130, Some(0)).is_err());
        // The override is a measurement and says so.
        let p = v.period_ps(Kit::Sky130, Some(9000)).unwrap().unwrap();
        assert_eq!((p.ps, p.in_sdc), (9000, true));
        assert!(p.source.contains("measurement"), "{}", p.source);
        v.sky130_period_ps = Some(8000);
        v.sky130_period_source = Some("v0: test".into());
        let p = v.period_ps(Kit::Sky130, None).unwrap().unwrap();
        assert_eq!(
            (p.ps, p.in_sdc, p.source.as_str()),
            (8000, true, "v0: test")
        );
        // No period in the ASAP7 file: none, not a default.
        v.asap7_period_ps = None;
        assert_eq!(v.period_ps(Kit::Asap7, None).unwrap(), None);
    }

    #[test]
    fn a_sky130_period_needs_its_source() {
        let mut v = variant("a.x");
        v.sky130_period_ps = Some(8000);
        let text = Manifest {
            variant: vec![v.clone()],
        }
        .text()
        .unwrap();
        let e = Manifest::parse(&text).unwrap_err();
        assert_eq!(e.to_string(), "variant a.x: sky130_period_ps has no source");
        v.sky130_period_ps = None;
        v.sky130_period_source = Some("x".into());
        let text = Manifest {
            variant: vec![v.clone()],
        }
        .text()
        .unwrap();
        let e = Manifest::parse(&text).unwrap_err();
        assert_eq!(
            e.to_string(),
            "variant a.x: sky130_period_source has no period"
        );
        v.sky130_period_ps = Some(0);
        let text = Manifest {
            variant: vec![v.clone()],
        }
        .text()
        .unwrap();
        assert_eq!(
            Manifest::parse(&text).unwrap_err().to_string(),
            "variant a.x: sky130_period_ps is 0"
        );
        v.sky130_period_ps = Some(8000);
        v.sky130_period_source = Some("v0: from a run".into());
        let m = Manifest { variant: vec![v] };
        assert_eq!(Manifest::parse(&m.text().unwrap()).unwrap(), m);
    }

    #[test]
    fn the_periods_table_is_checked() {
        let t = "[[period]]\nvariant = \"a.x\"\nsky130_period_ps = 8000\nsource = \"v0\"\n";
        assert_eq!(Periods::parse(t).unwrap().period.len(), 1);
        assert_eq!(Periods::parse("# empty\n").unwrap().period.len(), 0);
        let twice = format!("{t}{t}");
        assert!(
            Periods::parse(&twice)
                .unwrap_err()
                .to_string()
                .contains("listed twice")
        );
        let zero = t.replace("8000", "0");
        assert!(
            Periods::parse(&zero)
                .unwrap_err()
                .to_string()
                .contains("period 0")
        );
        let none = t.replace("\"v0\"", "\" \"");
        assert!(
            Periods::parse(&none)
                .unwrap_err()
                .to_string()
                .contains("no source")
        );
        assert!(Periods::parse(&t.replace("source", "src")).is_err());
        assert!(Periods::builtin().is_ok());
    }

    #[test]
    fn front_targets_are_relaxed_two_spaced_min_and_one_over_constrained() {
        let mut v = variant("a.x");
        // The synthesis period is not the start of the placed front.
        v.sky130_period_ps = Some(8000);
        v.sky130_period_source = Some("v0: synthesis".into());
        v.pnr_relaxed_ps = Some(13000);
        v.pnr_relaxed_source = Some("v0: relaxed".into());
        v.sky130_min_ps = Some(10000);
        v.sky130_min_source = Some("search of run 1".into());
        let t = front_targets(&v, Kit::Sky130, Flow::Ours).unwrap();
        let ps: Vec<u64> = t.iter().map(|t| t.period.ps).collect();
        assert_eq!(ps, [13000, 12000, 11000, 10000, 9000]);
        let idx: Vec<u8> = t.iter().map(|t| t.index).collect();
        assert_eq!(idx, [0, 1, 2, 3, 4]);
        assert!(
            t[0].period.source.contains("v0: relaxed"),
            "{}",
            t[0].period.source
        );
        assert!(
            t[3].period.source.contains("search of run 1"),
            "{}",
            t[3].period.source
        );
        assert!(t.iter().all(|t| t.period.in_sdc));
        front_targets_complete(&v, Kit::Sky130, Flow::Ours).unwrap();
        // Spaced targets round toward the relaxed end.
        v.sky130_min_ps = Some(10001);
        let ps: Vec<u64> = front_targets(&v, Kit::Sky130, Flow::Ours)
            .unwrap()
            .iter()
            .map(|t| t.period.ps)
            .collect();
        assert_eq!(ps, [13000, 12001, 11001, 10001, 9001]);
    }

    #[test]
    fn front_targets_without_a_min_period_are_incomplete() {
        let mut v = variant("a.x");
        v.pnr_relaxed_ps = Some(13000);
        v.pnr_relaxed_source = Some("v0".into());
        let t = front_targets(&v, Kit::Sky130, Flow::Ours).unwrap();
        assert_eq!(t.len(), 1);
        let e = front_targets_complete(&v, Kit::Sky130, Flow::Ours)
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("a.x has no sky130_min_ps"), "{e}");
        assert!(front_targets(&variant("a.x"), Kit::Sky130, Flow::Ours).is_err());
    }

    #[test]
    fn a_missing_pnr_relaxed_period_is_an_error_naming_the_field_never_the_synthesis_period() {
        let mut v = variant("a.x");
        v.sky130_period_ps = Some(13000);
        v.sky130_period_source = Some("v0".into());
        v.sky130_min_ps = Some(10000);
        v.sky130_min_source = Some("search".into());
        for flow in [Flow::Ours, Flow::Orfs] {
            let e = front_targets(&v, Kit::Sky130, flow)
                .unwrap_err()
                .to_string();
            assert!(e.starts_with("a.x has no pnr_relaxed_ps"), "{e}");
        }
        let e = front_targets_complete(&v, Kit::Sky130, Flow::Ours)
            .unwrap_err()
            .to_string();
        assert!(e.contains("pnr_relaxed_ps"), "{e}");
        let e = v.pnr_relaxed(Kit::Sky130).unwrap_err().to_string();
        assert!(e.contains("pnr_relaxed_ps"), "{e}");
    }

    #[test]
    fn a_pnr_relaxed_period_below_a_minimum_is_refused() {
        let entry = |extra: &str| {
            format!(
                "[[period]]\nvariant = \"a.x\"\nsky130_period_ps = 8000\nsource = \"s\"\n{extra}"
            )
        };
        let mins = "sky130_min_ps = 9000\nmin_source = \"m\"\norfs_min_ps = 9500\norfs_min_source = \"o\"\n";
        let ok = entry(&format!(
            "{mins}pnr_relaxed_ps = 9500\npnr_relaxed_source = \"p\"\n"
        ));
        assert_eq!(
            Periods::parse(&ok).unwrap().period[0].pnr_relaxed_ps,
            Some(9500)
        );
        let e = Periods::parse(&entry(&format!(
            "{mins}pnr_relaxed_ps = 9499\npnr_relaxed_source = \"p\"\n"
        )))
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("a.x") && e.contains("9499") && e.contains("orfs_min_ps 9500"),
            "{e}"
        );
        let e = Periods::parse(&entry(&format!(
            "{mins}pnr_relaxed_ps = 8000\npnr_relaxed_source = \"p\"\n"
        )))
        .unwrap_err()
        .to_string();
        assert!(e.contains("sky130_min_ps 9000"), "{e}");
        // The manifest refuses it too, and a period needs its source.
        let mut v = variant("a.x");
        v.sky130_min_ps = Some(9000);
        v.sky130_min_source = Some("m".into());
        v.pnr_relaxed_ps = Some(8999);
        v.pnr_relaxed_source = Some("p".into());
        let text = |v: &Variant| {
            Manifest {
                variant: vec![v.clone()],
            }
            .text()
            .unwrap()
        };
        let e = Manifest::parse(&text(&v)).unwrap_err().to_string();
        assert!(
            e.contains("pnr_relaxed_ps 8999 is below sky130_min_ps 9000"),
            "{e}"
        );
        v.pnr_relaxed_ps = Some(9000);
        v.pnr_relaxed_source = None;
        let e = Manifest::parse(&text(&v)).unwrap_err().to_string();
        assert!(e.contains("no pnr_relaxed_source"), "{e}");
        // The targets of a table that was not parsed are refused as well.
        let mut v = with_mins(8000, Some(9000), None);
        v.pnr_relaxed_ps = Some(8000);
        let e = front_targets(&v, Kit::Sky130, Flow::Ours)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("a.x") && e.contains("8000") && e.contains("9000"),
            "{e}"
        );
    }

    #[test]
    fn a_min_period_needs_its_source() {
        let mut v = variant("a.x");
        v.sky130_period_ps = Some(13000);
        v.sky130_period_source = Some("v0".into());
        v.sky130_min_ps = Some(10000);
        let e = Manifest::parse(
            &Manifest {
                variant: vec![v.clone()],
            }
            .text()
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(e.to_string(), "variant a.x: sky130_min_ps has no source");
        v.sky130_min_ps = None;
        v.sky130_min_source = Some("x".into());
        let e = Manifest::parse(
            &Manifest {
                variant: vec![v.clone()],
            }
            .text()
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "variant a.x: sky130_min_source has no period"
        );
        v.sky130_min_ps = Some(10000);
        let m = Manifest { variant: vec![v] };
        assert_eq!(Manifest::parse(&m.text().unwrap()).unwrap(), m);
    }

    fn with_mins(relaxed: u64, ours: Option<u64>, orfs: Option<u64>) -> Variant {
        let mut v = variant("a.x");
        v.sky130_period_ps = Some(relaxed);
        v.sky130_period_source = Some("v0: relaxed".into());
        v.sky130_min_ps = ours;
        v.sky130_min_source = ours.map(|_| "our search".into());
        v.orfs_min_ps = orfs;
        v.orfs_min_source = orfs.map(|_| "orfs search".into());
        v.pnr_relaxed_ps = Some(relaxed);
        v.pnr_relaxed_source = Some("pnr relaxed".into());
        v
    }

    fn targets(v: &Variant, flow: Flow) -> Vec<(u8, u64)> {
        front_targets(v, Kit::Sky130, flow)
            .unwrap()
            .iter()
            .map(|t| (t.index, t.period.ps))
            .collect()
    }

    #[test]
    fn each_flow_uses_its_own_minimum() {
        let v = with_mins(13000, Some(10000), Some(11000));
        let ours = targets(&v, Flow::Ours);
        let orfs = targets(&v, Flow::Orfs);
        assert_eq!(
            ours,
            [(0, 13000), (1, 12000), (2, 11000), (3, 10000), (4, 9000)]
        );
        assert_eq!(
            orfs,
            [(0, 13000), (1, 12334), (2, 11667), (3, 11000), (4, 9900)]
        );
        let t = front_targets(&v, Kit::Sky130, Flow::Orfs).unwrap();
        assert!(
            t[3].period.source.contains("orfs search"),
            "{}",
            t[3].period.source
        );
        // No minimum of its own: an error naming the field, never the other flow's minimum.
        let e = front_targets_complete(
            &with_mins(13000, Some(10000), None),
            Kit::Sky130,
            Flow::Orfs,
        )
        .unwrap_err()
        .to_string();
        assert!(e.starts_with("a.x has no orfs_min_ps"), "{e}");
        let e = front_targets_complete(
            &with_mins(13000, None, Some(10000)),
            Kit::Sky130,
            Flow::Ours,
        )
        .unwrap_err()
        .to_string();
        assert!(e.starts_with("a.x has no sky130_min_ps"), "{e}");
    }

    #[test]
    fn a_target_that_repeats_an_earlier_one_is_skipped_and_the_others_keep_their_index() {
        // m == r: the minimum repeats the relaxed period.
        let v = with_mins(5000, Some(5000), None);
        assert_eq!(targets(&v, Flow::Ours), [(0, 5000), (4, 4500)]);
        // Downward with a minimum so close that a spaced point meets the relaxed period.
        let v = with_mins(10002, Some(10000), None);
        assert_eq!(
            targets(&v, Flow::Ours),
            [(0, 10002), (2, 10001), (3, 10000), (4, 9000)]
        );
    }

    #[test]
    fn the_checked_in_manifest_parses() {
        let path = crate::xtask_dir().join("..").join(MANIFEST);
        let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(m.variant.iter().any(|v| v.id == "ibex.minimal"));
    }

    /// `m` with the tables of `bench/corpus` applied again to its package variants: the periods,
    /// the targets that the macro views allow and the derived variants.
    fn with_tables_applied_again(
        m: &Manifest,
        periods: &Periods,
        derived: &[super::super::filelist::Derived],
        has_views: impl Fn(&str) -> bool,
    ) -> Manifest {
        let mut variant: Vec<Variant> = m
            .variant
            .iter()
            .filter(|v| v.base.is_none())
            .cloned()
            .collect();
        for v in &mut variant {
            set_periods(v, periods);
            let has = |t: &str| v.targets.iter().any(|x| x == t);
            v.targets = applicable(Has {
                filelist: has("elaborate"),
                script: has("synth"),
                sdc: !v.technologies.is_empty(),
                macros: !v.macros.is_empty(),
                views: has_views(&v.id),
            });
        }
        add_derived(&mut variant, derived, periods, has_views).unwrap();
        Manifest { variant }
    }

    /// The comparison of `manifest --check` that needs no package. A stale manifest stops every
    /// sweep at its start, so a table and the manifest change together.
    #[test]
    fn the_checked_in_manifest_has_the_rows_of_its_tables() {
        let path = crate::xtask_dir().join("..").join(MANIFEST);
        let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut periods = Periods::builtin().unwrap();
        let mut derived = super::super::filelist::derived().unwrap();
        let views = super::super::macros::MacroData::builtin().unwrap();
        let again = |p: &Periods, d: &[super::super::filelist::Derived]| {
            with_tables_applied_again(&m, p, d, |id| views.has_views(id))
        };
        for (have, want) in m.variant.iter().zip(&again(&periods, &derived).variant) {
            assert_eq!(
                have, want,
                "{MANIFEST} is stale; run `cargo xtask bench corpus manifest`"
            );
        }
        assert_eq!(m, again(&periods, &derived), "{MANIFEST} is stale");

        // A table that changes alone is seen.
        assert_ne!(
            m,
            with_tables_applied_again(&m, &periods, &derived, |_| false)
        );
        derived[0].description.push('x');
        assert_ne!(m, again(&periods, &derived));
        derived[0].description.pop();
        periods.period[0].sky130_period_ps += 1;
        assert_ne!(m, again(&periods, &derived));
    }

    #[test]
    fn the_multi_vt_kit_has_a_period_of_its_own_and_never_the_package_one() {
        // A row of the periods file gives it, with its source; the package period is not used.
        let p = variant("ibex.minimal")
            .period_ps(Kit::Asap7Mvt, None)
            .unwrap()
            .unwrap();
        assert_eq!(p.ps, 890);
        assert!(p.source.contains("asap7-mvt"), "{}", p.source);
        assert!(p.in_sdc);
        // A variant with no row is refused, naming the field, and `--period-ps` still overrides.
        let e = variant("a.x")
            .period_ps(Kit::Asap7Mvt, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("a.x has no asap7_mvt_period_ps"), "{e}");
        let o = variant("a.x")
            .period_ps(Kit::Asap7Mvt, Some(700))
            .unwrap()
            .unwrap();
        assert_eq!(o.ps, 700);
    }
}
