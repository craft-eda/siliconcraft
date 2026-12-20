//! The vetted CPU time limits of the synthesis sweep, for both corpora.
//!
//! A row is the measured CPU time of a stated run times a margin, with its source. The rtl-bench
//! corpus keeps its rows in `[[cpu_limit]]` of `bench/corpus/rtl-bench-overlay.toml`; the PULP
//! corpus keeps them in `bench/corpus/pulp-cpu-limits.toml`. Both read the same row type and
//! check it with [`check_rows`]; the largest limit of the selected variants for the kit of the
//! run is the limit of the run (`synth::resolve_cpu_limit`).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The kits a CPU limit row can be for.
pub(super) const KITS: [&str; 2] = ["sky130", "asap7"];

/// The file of the PULP corpus rows, relative to the repository root.
const PULP: &str = "bench/corpus/pulp-cpu-limits.toml";

/// The PULP rows, read at build time like the other data files of the corpus.
const PULP_TOML: &str = include_str!("../../../bench/corpus/pulp-cpu-limits.toml");

/// The CPU time limit of a variant of the synthesis sweep for one kit: the measured CPU time of
/// a stated run times a margin, with the source of the measurement.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayCpuLimit {
    pub variant: String,
    /// The kit (`sky130` or `asap7`) the measurement is for.
    pub kit: String,
    /// The CPU time of the whole flow in that run, in whole seconds, rounded up.
    pub measured_cpu_s: u64,
    /// The margin on the measured time, in percent; at least 100.
    pub margin_percent: u64,
    /// The commit the measurement ran on.
    pub commit: String,
    /// The day of the measurement, `YYYY-MM-DD`.
    pub date: String,
    /// The 1-minute load average at the start and end of the run, `start/end`.
    pub loadavg: String,
    /// Why the default limit does not do.
    pub reason: String,
}

/// A CPU time limit of a variant for one kit, as the manifest keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CpuLimit {
    pub kit: String,
    pub measured_cpu_s: u64,
    pub margin_percent: u64,
    pub commit: String,
    pub date: String,
    pub loadavg: String,
    pub reason: String,
}

impl CpuLimit {
    /// The limit: the measured CPU time times the margin, rounded up to a whole second.
    pub(crate) fn cpu_s(&self) -> u64 {
        (self.measured_cpu_s * self.margin_percent).div_ceil(100)
    }
}

impl From<&OverlayCpuLimit> for CpuLimit {
    fn from(c: &OverlayCpuLimit) -> Self {
        Self {
            kit: c.kit.clone(),
            measured_cpu_s: c.measured_cpu_s,
            margin_percent: c.margin_percent,
            commit: c.commit.clone(),
            date: c.date.clone(),
            loadavg: c.loadavg.clone(),
            reason: c.reason.clone(),
        }
    }
}

/// The limit of `kit` among `limits`, when there is a row for it.
pub(crate) fn limit_for(limits: &[CpuLimit], kit: &str) -> Option<u64> {
    limits.iter().find(|c| c.kit == kit).map(CpuLimit::cpu_s)
}

/// Checks the rows of `file`: a known kit, a source, a positive time, a margin of at least 100
/// percent, and one row per variant and kit.
///
/// # Errors
/// A row breaks one of these.
pub(crate) fn check_rows(file: &str, rows: &[OverlayCpuLimit]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for c in rows {
        let what = format!("CPU limit of {} for {}", c.variant, c.kit);
        if !KITS.contains(&c.kit.as_str()) {
            bail!("{file}: {what}: the kit is not sky130 or asap7");
        }
        if c.reason.trim().is_empty() || c.commit.trim().is_empty() || c.date.trim().is_empty() {
            bail!("{file}: {what} has no reason, commit or date");
        }
        if c.measured_cpu_s == 0 {
            bail!("{file}: {what}: the measured CPU time is not positive");
        }
        if c.margin_percent < 100 {
            bail!("{file}: {what}: the margin is below 100 percent");
        }
        if !seen.insert((c.variant.as_str(), c.kit.as_str())) {
            bail!("{file}: {what} is listed twice");
        }
    }
    Ok(())
}

/// The rows file of the PULP corpus.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PulpFile {
    #[serde(default)]
    cpu_limit: Vec<OverlayCpuLimit>,
}

/// The CPU limits of the PULP variants by id, from `text` (the contents of [`PULP`]).
///
/// # Errors
/// The text does not parse, a row is not valid, or a row names a variant that is not in `known`.
pub(crate) fn parse_pulp(
    text: &str,
    known: &BTreeSet<&str>,
) -> Result<BTreeMap<String, Vec<CpuLimit>>> {
    let f: PulpFile = toml::from_str(text).with_context(|| format!("bad {PULP}"))?;
    check_rows(PULP, &f.cpu_limit)?;
    let mut by_id: BTreeMap<String, Vec<CpuLimit>> = BTreeMap::new();
    for c in &f.cpu_limit {
        if !known.contains(c.variant.as_str()) {
            bail!("{PULP}: {} is not a variant of the PULP corpus", c.variant);
        }
        by_id.entry(c.variant.clone()).or_default().push(c.into());
    }
    Ok(by_id)
}

/// The CPU limits of the PULP variants by id, from the file of the repository.
///
/// # Errors
/// See [`parse_pulp`].
pub(crate) fn pulp(known: &BTreeSet<&str>) -> Result<BTreeMap<String, Vec<CpuLimit>>> {
    parse_pulp(PULP_TOML, known)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: &str = "[[cpu_limit]]\nvariant = \"a.v\"\nkit = \"sky130\"\nmeasured_cpu_s = 1000\n\
                       margin_percent = 125\ncommit = \"abc\"\ndate = \"2026-12-17\"\n\
                       loadavg = \"2/4\"\nreason = \"slow\"\n";

    #[test]
    fn a_pulp_row_gives_the_limit_of_its_variant_and_kit() {
        let known = BTreeSet::from(["a.v", "b.v"]);
        let m = parse_pulp(ROW, &known).unwrap();
        assert_eq!(limit_for(&m["a.v"], "sky130"), Some(1250));
        assert_eq!(limit_for(&m["a.v"], "asap7"), None);
        assert!(!m.contains_key("b.v"));
    }

    #[test]
    fn a_pulp_row_of_an_unknown_variant_is_refused() {
        let known = BTreeSet::from(["b.v"]);
        let e = parse_pulp(ROW, &known).unwrap_err().to_string();
        assert_eq!(
            e,
            "bench/corpus/pulp-cpu-limits.toml: a.v is not a variant of the PULP corpus"
        );
    }

    #[test]
    fn a_pulp_row_is_checked_like_an_overlay_row() {
        let known = BTreeSet::from(["a.v"]);
        let e = |t: &str| parse_pulp(t, &known).unwrap_err().to_string();
        assert_eq!(
            e(&ROW.replace("125", "99")),
            "bench/corpus/pulp-cpu-limits.toml: CPU limit of a.v for sky130: the margin is below 100 percent"
        );
        assert_eq!(
            e(&format!("{ROW}\n{ROW}")),
            "bench/corpus/pulp-cpu-limits.toml: CPU limit of a.v for sky130 is listed twice"
        );
    }

    #[test]
    fn the_rows_of_the_repository_name_variants_of_the_manifest() {
        #[derive(Deserialize)]
        struct Ids {
            variant: Vec<Id>,
        }
        #[derive(Deserialize)]
        struct Id {
            id: String,
        }
        let ids: Ids = toml::from_str(include_str!("../../../bench/corpus/pulp.toml")).unwrap();
        let known: BTreeSet<&str> = ids.variant.iter().map(|v| v.id.as_str()).collect();
        let m = pulp(&known).unwrap();
        assert_eq!(limit_for(&m["spatz.default"], "sky130"), Some(11048));
    }
}
