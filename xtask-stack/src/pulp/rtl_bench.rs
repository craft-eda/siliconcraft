//! The corpus manifest `bench/corpus/rtl-bench.toml`, generated from the rtl-bench package.
//!
//! The package (`SC_RTL_BENCH`, `nix/rtl-bench.nix`) has a `MANIFEST.toml` with one variant per
//! entry: top, language, the path of the synthesis file list, include directories, defines,
//! macros, clocks and resets, all relative to the package root. Three fields that the
//! synthesis view of a variant has are not in it and are read from `designs/<design>/design.toml`
//! of the package: `single_unit`, `slang_flags` and `parameters`. The manifest holds the path of
//! the file list, never its lines, and no version or hash. The clock periods come from the table
//! `bench/corpus/rtl-bench-periods.toml`, read at build time: the package gives none, and a
//! variant without a row has none.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use super::cpu_limits::{self, CpuLimit, OverlayCpuLimit};
use super::filelist::{self, FileList};

/// The periods file, read at build time so that the manifest is a function of the package and of
/// this file only.
const PERIODS_TOML: &str = include_str!("../../../bench/corpus/rtl-bench-periods.toml");

/// The overlay file, read at build time for the same reason.
const OVERLAY_TOML: &str = include_str!("../../../bench/corpus/rtl-bench-overlay.toml");

/// The overlay: what we add to the variants of the package, by hand, with a reason per row.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Overlay {
    #[serde(default)]
    pub define: Vec<OverlayDefine>,
    #[serde(default, rename = "macro")]
    pub macros: Vec<OverlayMacro>,
    #[serde(default)]
    pub tcl: Vec<OverlayTcl>,
    #[serde(default)]
    pub sdc_skip: Vec<OverlaySkip>,
    #[serde(default)]
    pub sdc_unresolved: Vec<OverlayUnresolved>,
    #[serde(default)]
    pub cpu_limit: Vec<OverlayCpuLimit>,
    #[serde(default)]
    pub replace: Vec<OverlayReplace>,
    #[serde(default)]
    pub derived: Vec<OverlayDerived>,
}

/// A variant that the package does not have: a copy of its base (after the other rows of the
/// overlay) with its own id and description, that runs `design.block` for each name of `blocks`
/// (the RTL name of a definition) right after `elaborate`. Its CPU limits are its own
/// (`[[cpu_limit]]` rows of its id); it has the periods of its own row in the periods file, and
/// none when the base has none. It reads the sources of its base and uses the macro rows of its
/// base.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayDerived {
    pub id: String,
    pub base: String,
    pub description: String,
    pub blocks: Vec<String>,
}

/// A module of a variant that one kit builds from an adapter instead of keeping it as a macro:
/// the upstream source that defines it is read from a file of the corpus with the same module
/// name and ports, and the cells the adapter instantiates are the library of the kit's I/O cell
/// package.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayReplace {
    pub variant: String,
    /// The kit (`sky130` or `asap7`) the adapter is for.
    pub kit: String,
    /// The module the adapter defines; a macro of the variant.
    pub module: String,
    /// The upstream source that defines the module, relative to the package root.
    pub upstream: String,
    /// The SHA-256 of the upstream source the adapter was written against, in hex.
    pub upstream_sha256: String,
    /// The other sources of the package the adapter copies behaviour or types from, each with the
    /// SHA-256 it was written against.
    #[serde(default)]
    pub also: Vec<SourceHash>,
    /// The adapter, relative to `bench/corpus`.
    pub adapter: String,
    /// The Liberty file of the cells the adapter instantiates, a file name in the I/O cell
    /// package of the kit.
    pub liberty: String,
    /// The LEF files of those cells, file names in the same package.
    pub lef: Vec<String>,
    /// The modules that the adapter declares, without a body, for the cells it instantiates:
    /// each is a black box bound to the library cell of the same name, its ports the pins of
    /// the cell (the frontend binds bus and bidirectional pins of a cell through a module).
    pub cells: Vec<String>,
    /// Why the module is not a macro for this kit.
    pub reason: String,
}

/// A source of the package with the SHA-256 that a file of the corpus was written against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceHash {
    /// The source, relative to the package root.
    pub path: String,
    /// Its SHA-256 in hex.
    pub sha256: String,
}

/// A replaced module of a variant, as the manifest keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replace {
    pub kit: String,
    pub module: String,
    pub upstream: String,
    pub upstream_sha256: String,
    /// The other sources the adapter copies from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<SourceHash>,
    pub adapter: String,
    pub liberty: String,
    pub lef: Vec<String>,
    pub cells: Vec<String>,
    pub reason: String,
}

impl Replace {
    /// Checks the SHA-256 of every source in `also` in the package `pkg`, as the one of the
    /// upstream source is checked.
    ///
    /// # Errors
    /// A source that cannot be read, or has another hash than the row.
    pub(crate) fn check_also(&self, variant: &str, pkg: &Path) -> Result<()> {
        for s in &self.also {
            let from = filelist::join_clean(pkg, &s.path);
            let bytes = std::fs::read(&from)
                .with_context(|| format!("{OVERLAY}: cannot read {}", from.display()))?;
            let got = filelist::hex(&sha2::Sha256::digest(&bytes));
            if got != s.sha256 {
                bail!(
                    "{OVERLAY}: {variant}: {} has the SHA-256 {got}, the adapter {} was made from {}; compare the adapter with the new source",
                    s.path,
                    self.adapter,
                    s.sha256
                );
            }
        }
        Ok(())
    }

    /// The row as a replaced source of the file list of the variant `variant`.
    pub(crate) fn source_of(&self, variant: &str) -> filelist::Replace {
        filelist::Replace {
            variant: variant.to_owned(),
            source: self.upstream.clone(),
            sha256: self.upstream_sha256.clone(),
            with: self.adapter.clone(),
            reason: self.reason.clone(),
        }
    }
}

/// The name of the overlay in messages.
pub(crate) const OVERLAY: &str = "rtl-bench-overlay.toml";

/// Whether `p` is a non-empty relative path that stays inside its folder.
fn inside(p: &str) -> bool {
    !p.trim().is_empty()
        && !p.starts_with('/')
        && !p.split('/').any(|c| c.is_empty() || c == "." || c == "..")
}

/// Whether `n` is a plain file name.
fn plain_name(n: &str) -> bool {
    !n.trim().is_empty() && !n.contains('/') && n != "." && n != ".."
}

/// A command of a constraint file that the flow leaves out.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlaySkip {
    pub variant: String,
    /// The file, relative to the package root, as `sdc` of the variant lists it.
    pub file: String,
    /// The line the command starts on, from 1.
    pub line: u32,
    pub reason: String,
    /// The release of the package that makes the row redundant, when one will.
    pub redundant_in: Option<String>,
}

/// Objects of the constraint files that the netlist cannot have.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayUnresolved {
    pub variant: String,
    /// The name pattern (`*` and `?`).
    pub pattern: String,
    /// Why no such object can exist in the netlist.
    pub reason: String,
    /// The kit the row is for (`sky130` or `asap7`); absent: every kit.
    pub kit: Option<String>,
    /// The release of the package that makes the row redundant, when one will.
    pub redundant_in: Option<String>,
}

/// A command of a constraint file that the flow leaves out, as the manifest keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SdcSkip {
    pub file: String,
    pub line: u32,
    pub reason: String,
}

/// A declaration that objects of a name cannot exist in the netlist, as the manifest keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SdcUnresolved {
    pub pattern: String,
    pub reason: String,
    /// The kit the row is for; absent: every kit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
}

/// A Tcl variable that the constraint files of one variant read and do not set.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayTcl {
    pub variant: String,
    pub name: String,
    /// The value, as text. Empty: the empty string.
    #[serde(default)]
    pub value: String,
    /// The kit the value is for (`sky130` or `asap7`); absent: every kit.
    pub kit: Option<String>,
    pub reason: String,
    /// The release of the package that makes the row redundant, when one will.
    pub redundant_in: Option<String>,
}

/// A Tcl variable the flow sets before it reads the constraint files of a variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SdcVariable {
    pub name: String,
    pub value: String,
    /// The kit the value is for; absent: every kit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
}

use cpu_limits::KITS as OVERLAY_KITS;

/// A define of the analysis of one variant.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayDefine {
    pub variant: String,
    pub name: String,
    /// Empty: a macro without a value.
    #[serde(default)]
    pub value: String,
    pub reason: String,
    /// The release of the package that makes the row redundant, when one will.
    pub redundant_in: Option<String>,
}

/// A module that the variant keeps as a macro (a black box of the flow) and the package does not
/// list.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayMacro {
    pub variant: String,
    pub module: String,
    pub reason: String,
    /// The release of the package that makes the row redundant, when one will.
    pub redundant_in: Option<String>,
}

impl Overlay {
    /// The overlay of the repository.
    pub(crate) fn builtin() -> Result<Overlay> {
        Overlay::parse(OVERLAY_TOML)
    }

    /// Parses the overlay: every row has a reason, a row is listed once.
    #[allow(clippy::too_many_lines, reason = "one table per overlay section")]
    pub(crate) fn parse(text: &str) -> Result<Overlay> {
        let o: Overlay =
            toml::from_str(text).context("parsing bench/corpus/rtl-bench-overlay.toml")?;
        let mut seen = BTreeSet::new();
        for d in &o.define {
            if d.reason.trim().is_empty() {
                bail!(
                    "rtl-bench-overlay.toml: define {} of {} has no reason",
                    d.name,
                    d.variant
                );
            }
            if d.redundant_in
                .as_deref()
                .is_some_and(|r| r.trim().is_empty())
            {
                bail!(
                    "rtl-bench-overlay.toml: define {} of {} has an empty redundant_in",
                    d.name,
                    d.variant
                );
            }
            if !seen.insert((d.variant.as_str(), d.name.as_str())) {
                bail!(
                    "rtl-bench-overlay.toml: define {} of {} is listed twice",
                    d.name,
                    d.variant
                );
            }
        }
        let mut seen = BTreeSet::new();
        for m in &o.macros {
            if m.reason.trim().is_empty() {
                bail!(
                    "rtl-bench-overlay.toml: macro {} of {} has no reason",
                    m.module,
                    m.variant
                );
            }
            if m.redundant_in
                .as_deref()
                .is_some_and(|r| r.trim().is_empty())
            {
                bail!(
                    "rtl-bench-overlay.toml: macro {} of {} has an empty redundant_in",
                    m.module,
                    m.variant
                );
            }
            if !seen.insert((m.variant.as_str(), m.module.as_str())) {
                bail!(
                    "rtl-bench-overlay.toml: macro {} of {} is listed twice",
                    m.module,
                    m.variant
                );
            }
        }
        let mut seen = BTreeSet::new();
        for s in &o.sdc_skip {
            let what = format!("skip of line {} of {} for {}", s.line, s.file, s.variant);
            if s.reason.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no reason");
            }
            if s.line == 0 {
                bail!("rtl-bench-overlay.toml: {what}: lines start at 1");
            }
            if s.redundant_in
                .as_deref()
                .is_some_and(|r| r.trim().is_empty())
            {
                bail!("rtl-bench-overlay.toml: {what} has an empty redundant_in");
            }
            if !seen.insert((s.variant.as_str(), s.file.as_str(), s.line)) {
                bail!("rtl-bench-overlay.toml: {what} is listed twice");
            }
        }
        let mut seen = BTreeSet::new();
        for u in &o.sdc_unresolved {
            let what = format!("unresolved pattern {} of {}", u.pattern, u.variant);
            if u.reason.trim().is_empty() || u.pattern.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no reason or no pattern");
            }
            if let Some(k) = u.kit.as_deref()
                && !OVERLAY_KITS.contains(&k)
            {
                bail!("rtl-bench-overlay.toml: {what} is for the kit `{k}`, not sky130 or asap7");
            }
            if u.redundant_in
                .as_deref()
                .is_some_and(|r| r.trim().is_empty())
            {
                bail!("rtl-bench-overlay.toml: {what} has an empty redundant_in");
            }
            if !seen.insert((u.variant.as_str(), u.pattern.as_str(), u.kit.as_deref())) {
                bail!("rtl-bench-overlay.toml: {what} is listed twice");
            }
        }
        cpu_limits::check_rows("rtl-bench-overlay.toml", &o.cpu_limit)?;
        let mut seen = BTreeSet::new();
        for r in &o.replace {
            let what = format!("replacement of {} of {} for {}", r.module, r.variant, r.kit);
            if !OVERLAY_KITS.contains(&r.kit.as_str()) {
                bail!("rtl-bench-overlay.toml: {what}: the kit is not sky130 or asap7");
            }
            if r.module.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no module");
            }
            if r.reason.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no reason");
            }
            if !inside(&r.upstream) {
                bail!(
                    "rtl-bench-overlay.toml: {what}: the upstream source is not a relative path inside the package"
                );
            }
            if !inside(&r.adapter) {
                bail!(
                    "rtl-bench-overlay.toml: {what}: the adapter is not a relative path inside bench/corpus"
                );
            }
            if r.upstream_sha256.len() != 64
                || !r
                    .upstream_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                bail!(
                    "rtl-bench-overlay.toml: {what}: the SHA-256 is not 64 lower case hex digits"
                );
            }
            for a in &r.also {
                if !inside(&a.path) {
                    bail!(
                        "rtl-bench-overlay.toml: {what}: the source {} is not a relative path inside the package",
                        a.path
                    );
                }
                if a.sha256.len() != 64
                    || !a
                        .sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    bail!(
                        "rtl-bench-overlay.toml: {what}: the SHA-256 of {} is not 64 lower case hex digits",
                        a.path
                    );
                }
            }
            if r.lef.is_empty() {
                bail!("rtl-bench-overlay.toml: {what} lists no LEF file");
            }
            if r.cells.is_empty() {
                bail!("rtl-bench-overlay.toml: {what} lists no cell");
            }
            if !r.cells.iter().all(|c| plain_name(c)) {
                bail!("rtl-bench-overlay.toml: {what}: a cell is not a plain module name");
            }
            if !plain_name(&r.liberty) || !r.lef.iter().all(|l| plain_name(l)) {
                bail!(
                    "rtl-bench-overlay.toml: {what}: a Liberty or LEF file is not a plain file name"
                );
            }
            if !seen.insert((r.variant.as_str(), r.kit.as_str(), r.module.as_str())) {
                bail!("rtl-bench-overlay.toml: {what} is listed twice");
            }
        }
        let mut seen = BTreeSet::new();
        for t in &o.tcl {
            let what = format!("Tcl variable {} of {}", t.name, t.variant);
            if t.reason.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no reason");
            }
            if t.redundant_in
                .as_deref()
                .is_some_and(|r| r.trim().is_empty())
            {
                bail!("rtl-bench-overlay.toml: {what} has an empty redundant_in");
            }
            if let Some(k) = t.kit.as_deref()
                && !OVERLAY_KITS.contains(&k)
            {
                bail!("rtl-bench-overlay.toml: {what} is for the kit `{k}`, not sky130 or asap7");
            }
            if !seen.insert((t.variant.as_str(), t.name.as_str(), t.kit.as_deref())) {
                bail!("rtl-bench-overlay.toml: {what} is listed twice");
            }
            if o.tcl.iter().any(|u| {
                u.variant == t.variant && u.name == t.name && u.kit.is_some() != t.kit.is_some()
            }) {
                bail!("rtl-bench-overlay.toml: {what} is given for every kit and for one kit");
            }
        }
        Ok(o)
    }

    /// Adds the rows to `variants`.
    ///
    /// # Errors
    /// A row names a variant that is not there, or repeats what the package already has.
    #[allow(clippy::too_many_lines, reason = "one loop per overlay section")]
    pub(crate) fn apply(&self, variants: &mut [Variant]) -> Result<()> {
        let find = |variants: &mut [Variant], id: &str| {
            variants.iter().position(|v| v.id == id).with_context(|| {
                format!("rtl-bench-overlay.toml: {id} is not a variant of the package")
            })
        };
        for d in &self.define {
            let i = find(variants, &d.variant)?;
            if variants[i]
                .defines
                .insert(d.name.clone(), d.value.clone())
                .is_some()
            {
                bail!(
                    "rtl-bench-overlay.toml: the package already defines {} for {}",
                    d.name,
                    d.variant
                );
            }
        }
        for m in &self.macros {
            let i = find(variants, &m.variant)?;
            if variants[i].macros.iter().any(|x| x.module == m.module) {
                bail!(
                    "rtl-bench-overlay.toml: the package already lists the macro {} for {}",
                    m.module,
                    m.variant
                );
            }
            variants[i].macros.push(Macro {
                module: m.module.clone(),
                model: None,
                reason: Some(m.reason.clone()),
            });
        }
        for s in &self.sdc_skip {
            let i = find(variants, &s.variant)?;
            if !variants[i].sdc.contains(&s.file) {
                bail!(
                    "rtl-bench-overlay.toml: {} does not list the constraint file {}, so line {} cannot be skipped",
                    s.variant,
                    s.file,
                    s.line
                );
            }
            variants[i].sdc_skips.push(SdcSkip {
                file: s.file.clone(),
                line: s.line,
                reason: s.reason.clone(),
            });
        }
        for u in &self.sdc_unresolved {
            let i = find(variants, &u.variant)?;
            if variants[i].sdc.is_empty() {
                bail!(
                    "rtl-bench-overlay.toml: {} has no constraint files, so no object is unresolved",
                    u.variant
                );
            }
            variants[i].sdc_unresolved.push(SdcUnresolved {
                pattern: u.pattern.clone(),
                reason: u.reason.clone(),
                kit: u.kit.clone(),
            });
        }
        for c in self
            .cpu_limit
            .iter()
            .filter(|c| !self.is_derived(&c.variant))
        {
            let i = find(variants, &c.variant)?;
            variants[i].cpu_limits.push(c.into());
        }
        for r in &self.replace {
            let i = find(variants, &r.variant)?;
            if !variants[i].macros.iter().any(|m| m.module == r.module) {
                bail!(
                    "rtl-bench-overlay.toml: {} has no macro {}, so no kit can replace it",
                    r.variant,
                    r.module
                );
            }
            variants[i].replace.push(Replace {
                kit: r.kit.clone(),
                module: r.module.clone(),
                upstream: r.upstream.clone(),
                upstream_sha256: r.upstream_sha256.clone(),
                also: r.also.clone(),
                adapter: r.adapter.clone(),
                liberty: r.liberty.clone(),
                lef: r.lef.clone(),
                cells: r.cells.clone(),
                reason: r.reason.clone(),
            });
        }
        for t in &self.tcl {
            let i = find(variants, &t.variant)?;
            if variants[i].sdc.is_empty() {
                bail!(
                    "rtl-bench-overlay.toml: {} has no constraint files, so it reads no Tcl variable {}",
                    t.variant,
                    t.name
                );
            }
            variants[i].sdc_variables.push(SdcVariable {
                name: t.name.clone(),
                value: t.value.clone(),
                kit: t.kit.clone(),
            });
        }
        Ok(())
    }
}

impl Overlay {
    fn is_derived(&self, id: &str) -> bool {
        self.derived.iter().any(|d| d.id == id)
    }

    /// Adds the derived variants after the variants of the package, each a copy of its base with
    /// its own CPU limits (the rows of its id) and periods (its row of the periods file).
    ///
    /// # Errors
    /// A base is not a variant of the package, an id is one, or the blocks are not valid.
    pub(crate) fn derive(&self, variants: &mut Vec<Variant>, periods: &Periods) -> Result<()> {
        for d in &self.derived {
            if variants.iter().any(|v| v.id == d.id) {
                bail!(
                    "rtl-bench-overlay.toml: {} is a variant of the package",
                    d.id
                );
            }
            if d.blocks.is_empty() {
                bail!("rtl-bench-overlay.toml: derived {} has no blocks", d.id);
            }
            super::manifest::check_blocks(&d.id, &d.blocks)?;
            let base = variants
                .iter()
                .find(|v| v.id == d.base && v.base.is_none())
                .with_context(|| {
                    format!(
                        "rtl-bench-overlay.toml: {}: base {} is not a variant of the package",
                        d.id, d.base
                    )
                })?;
            let mut v = base.clone();
            v.id.clone_from(&d.id);
            v.base = Some(d.base.clone());
            v.description.clone_from(&d.description);
            v.blocks.clone_from(&d.blocks);
            v.cpu_limits = self
                .cpu_limit
                .iter()
                .filter(|c| c.variant == d.id)
                .map(Into::into)
                .collect();
            periods.set(&mut v);
            variants.push(v);
        }
        Ok(())
    }
}

/// The periods file: one entry per variant that has a period.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Periods {
    #[serde(default)]
    pub period: Vec<PeriodEntry>,
}

/// The clock periods of one variant and where the values come from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PeriodEntry {
    pub variant: String,
    pub sky130_period_ps: Option<u64>,
    pub asap7_period_ps: Option<u64>,
    pub source: String,
}

impl Periods {
    /// The table of the repository.
    pub(crate) fn builtin() -> Result<Periods> {
        Periods::parse(PERIODS_TOML)
    }

    /// Sets the periods of `v` and their source to its row, or to none without a row.
    fn set(&self, v: &mut Variant) {
        let p = self.period.iter().find(|e| e.variant == v.id);
        v.sky130_period_ps = p.and_then(|e| e.sky130_period_ps);
        v.asap7_period_ps = p.and_then(|e| e.asap7_period_ps);
        v.period_source = p.map(|e| e.source.clone());
    }

    /// Parses the table: a period is above 0, a row has at least one period and a source, a
    /// variant is listed once.
    pub(crate) fn parse(text: &str) -> Result<Periods> {
        let p: Periods =
            toml::from_str(text).context("parsing bench/corpus/rtl-bench-periods.toml")?;
        let mut seen = BTreeSet::new();
        for e in &p.period {
            let id = &e.variant;
            if !seen.insert(id.as_str()) {
                bail!("rtl-bench-periods.toml: variant {id} is listed twice");
            }
            if e.sky130_period_ps == Some(0) || e.asap7_period_ps == Some(0) {
                bail!("rtl-bench-periods.toml: variant {id} has period 0");
            }
            if e.sky130_period_ps.is_none() && e.asap7_period_ps.is_none() {
                bail!("rtl-bench-periods.toml: variant {id} has no period");
            }
            if e.source.trim().is_empty() {
                bail!("rtl-bench-periods.toml: variant {id} has no source");
            }
        }
        Ok(p)
    }
}

/// The manifest file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    /// The variants, in the order of the package.
    pub variant: Vec<Variant>,
}

/// A memory kept as a macro: the module and the behavioural model the package names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Macro {
    pub module: String,
    /// The behavioural model, relative to the package root. Absent for a macro of the overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Why the overlay lists the module; present exactly when `model` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A clock input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Clock {
    pub name: String,
    pub port: String,
    /// The frequency in MHz that the package states for the clock (`frequency_mhz` of its
    /// `[[variant.clock.reference]]`, for another process). Only its ratio to the first clock is
    /// used, to scale a generated constraint file ([`Variant::period_sdc`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_mhz: Option<u64>,
}

/// One variant of the package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Variant {
    /// `design.variant`, the stable key in results.
    pub id: String,
    /// The directory name of the design under `designs/`.
    pub design: String,
    /// The display name of the design.
    pub name: String,
    pub description: String,
    /// The SPDX expression of the variant.
    pub licence: String,
    /// The top module.
    pub top: String,
    /// `sv-2017`, `verilog-2005`, or `vhdl-2008`.
    pub language: String,
    /// Target VHDL library (`vhdl_library` of `design.toml`, default `"work"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vhdl_library: Option<String>,
    /// The synthesis file list, relative to the package root. Its lines are relative to
    /// `designs/<design>/`.
    pub files: String,
    /// The include directories, relative to the package root.
    pub include_dirs: Vec<String>,
    /// The defines; the value of a macro without one is empty.
    pub defines: BTreeMap<String, String>,
    /// One compilation unit for the whole file list (`single_unit` of `design.toml`).
    pub single_unit: bool,
    /// The further slang options of `design.toml`.
    pub slang_flags: Vec<String>,
    /// The top-level parameter overrides of `design.toml`.
    pub parameters: BTreeMap<String, String>,
    pub macros: Vec<Macro>,
    pub clocks: Vec<Clock>,
    pub resets: Vec<String>,
    /// The sky130 clock period in ps (`bench/corpus/rtl-bench-periods.toml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky130_period_ps: Option<u64>,
    /// The ASAP7 clock period in ps (`bench/corpus/rtl-bench-periods.toml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asap7_period_ps: Option<u64>,
    /// Where the periods come from; present exactly when one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_source: Option<String>,
    /// The constraint files of the package, relative to its root, in the order it lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc: Vec<String>,
    /// The Tcl variables the constraint files read and do not set
    /// (`bench/corpus/rtl-bench-overlay.toml`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc_variables: Vec<SdcVariable>,
    /// The commands of the constraint files that the flow leaves out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc_skips: Vec<SdcSkip>,
    /// The objects of the constraint files that the netlist cannot have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc_unresolved: Vec<SdcUnresolved>,
    /// The CPU time limits of the synthesis sweep that the default does not do for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpu_limits: Vec<CpuLimit>,
    /// The modules that a kit builds from an adapter instead of keeping them as macros
    /// (`bench/corpus/rtl-bench-overlay.toml`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replace: Vec<Replace>,
    /// The variant of the package this one reads the sources and the macro rows of
    /// (`[[derived]]` of the overlay). Absent: a variant of the package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The definitions the flow makes blocks (`design.block`) right after `elaborate`, by their
    /// RTL name (`blocks` of a `[[derived]]` row of the overlay).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<String>,
}

impl Variant {
    /// The CPU time limit of the synthesis sweep for `kit` (`sky130` or `asap7`), when the
    /// variant has a row for it.
    pub(crate) fn cpu_limit_for(&self, kit: &str) -> Option<u64> {
        cpu_limits::limit_for(&self.cpu_limits, kit)
    }

    /// The modules that `kit` (`sky130` or `asap7`) builds from an adapter, in the order of the
    /// overlay.
    pub(crate) fn replacements_for(&self, kit: &str) -> Vec<&Replace> {
        self.replace.iter().filter(|r| r.kit == kit).collect()
    }

    /// The constraint files of the flow in the order they are read: the Tcl scripts first, in the
    /// order of the package, then the SDC files in the order of the package. A Tcl script of the
    /// package sets the variables its SDC files use.
    pub(crate) fn sdc_files(&self, pkg: &Path) -> Vec<PathBuf> {
        let tcl = |f: &&String| {
            Path::new(f.as_str())
                .extension()
                .is_some_and(|e| e == "tcl")
        };
        self.sdc
            .iter()
            .filter(tcl)
            .chain(self.sdc.iter().filter(|f| !tcl(f)))
            .map(|f| filelist::join_clean(pkg, f))
            .collect()
    }

    /// The Tcl variables of the flow for `kit` (`sky130` or `asap7`), in the order of the file.
    pub(crate) fn sdc_variables_for(&self, kit: &str) -> Vec<(String, String)> {
        self.sdc_variables
            .iter()
            .filter(|v| v.kit.as_deref().is_none_or(|k| k == kit))
            .map(|v| (v.name.clone(), v.value.clone()))
            .collect()
    }

    /// The rows of the flow that declare objects missing, for `kit`.
    pub(crate) fn sdc_unresolved_for(&self, kit: &str) -> Vec<(String, String)> {
        self.sdc_unresolved
            .iter()
            .filter(|u| u.kit.as_deref().is_none_or(|k| k == kit))
            .map(|u| (u.pattern.clone(), u.reason.clone()))
            .collect()
    }

    /// The clock period in ps of `kit` (`sky130` or `asap7`) and the periods file's source, when
    /// the variant has one.
    pub(crate) fn period_for(&self, kit: &str) -> Option<(u64, &str)> {
        let ps = match kit {
            "sky130" => self.sky130_period_ps,
            _ => self.asap7_period_ps,
        }?;
        Some((ps, self.period_source.as_deref()?))
    }

    /// The constraint file of a variant whose package lists none: one `create_clock` for each
    /// clock port (times in ns, the unit of an SDC file). The first clock has `period_ps`; each
    /// further clock keeps the ratio of the frequencies the package states (the period of the
    /// first times its frequency over the frequency of the clock), rounded to a whole ps.
    ///
    /// # Errors
    /// The variant has no clock, or a clock after the first has no stated frequency.
    pub(crate) fn period_sdc(&self, period_ps: u64) -> Result<String> {
        let main = self
            .clocks
            .first()
            .with_context(|| format!("{} has no clock to give a period", self.id))?;
        let mut text = format!(
            "# The clocks of {}: {} ps on {}, the others in the ratio of the frequencies the package states.\n",
            self.id, period_ps, main.name
        );
        for (i, c) in self.clocks.iter().enumerate() {
            let ps = if i == 0 {
                period_ps
            } else {
                let (Some(m), Some(f)) = (main.reference_mhz, c.reference_mhz) else {
                    bail!(
                        "{}: clock {} has no frequency in the package to scale its period by",
                        self.id,
                        c.name
                    );
                };
                (period_ps * m + f / 2) / f
            };
            let _ = writeln!(
                text,
                "create_clock -name {} -period {}.{:03} [get_ports {{{}}}]",
                c.name,
                ps / 1000,
                ps % 1000,
                c.port
            );
        }
        Ok(text)
    }

    /// The directory of the design in the package `pkg`.
    pub(crate) fn design_dir(&self, pkg: &Path) -> PathBuf {
        pkg.join("designs").join(&self.design)
    }

    /// The file list of the variant: its sources (the lines are relative to the design
    /// directory), the include directories (relative to the package root) and the defines.
    ///
    /// # Errors
    /// The list cannot be read or has no source.
    pub(crate) fn file_list(&self, pkg: &Path) -> Result<FileList> {
        let text = super::host::read(&pkg.join(&self.files))?;
        let mut list = filelist::parse(&text, &self.design_dir(pkg))
            .with_context(|| format!("{}: {}", self.id, self.files))?;
        list.include_dirs = self
            .include_dirs
            .iter()
            .map(|d| filelist::join_clean(pkg, d))
            .collect();
        list.defines = self
            .defines
            .iter()
            .map(|(k, v)| {
                if v.is_empty() {
                    k.clone()
                } else {
                    format!("{k}={v}")
                }
            })
            .collect();
        Ok(list)
    }
}

impl Manifest {
    /// Parses a manifest and checks its ids and periods.
    pub(crate) fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(text).context("parsing the rtl-bench manifest")?;
        let mut seen = BTreeSet::new();
        for v in &m.variant {
            if !seen.insert(v.id.as_str()) {
                bail!("variant {} is listed twice", v.id);
            }
            if v.id != format!("{}.{}", v.design, v.id.rsplit('.').next().unwrap_or("")) {
                bail!(
                    "variant id {} is not `design.variant` of {}",
                    v.id,
                    v.design
                );
            }
            let has = v.sky130_period_ps.is_some() || v.asap7_period_ps.is_some();
            if has != v.period_source.is_some() {
                bail!("variant {}: periods and period_source go together", v.id);
            }
            if v.sky130_period_ps == Some(0) || v.asap7_period_ps == Some(0) {
                bail!("variant {}: a period is 0", v.id);
            }
            if !v.sdc_variables.is_empty() && v.sdc.is_empty() {
                bail!("variant {}: Tcl variables without constraint files", v.id);
            }
            if let Some(r) = v
                .replace
                .iter()
                .find(|r| !v.macros.iter().any(|m| m.module == r.module))
            {
                bail!(
                    "variant {}: the replaced module {} is no macro of the variant",
                    v.id,
                    r.module
                );
            }
        }
        Ok(m)
    }

    /// The manifest text: a header and the variants.
    pub(crate) fn text(&self) -> Result<String> {
        let body = toml::to_string(self).context("writing the rtl-bench manifest")?;
        Ok(format!(
            "# The variants of the rtl-bench suite (nix/rtl-bench.nix, SC_RTL_BENCH).\n\
             # Generated by `cargo xtask bench corpus manifest --corpus rtl-bench` from the package;\n\
             # do not edit. Paths are relative to the package root; the lines of the file list are\n\
             # relative to `designs/<design>/`. `single_unit`, `slang_flags` and `parameters` come\n\
             # from `designs/<design>/design.toml`, the rest from `MANIFEST.toml` (`sdc` is its\n\
             # `constraints`, in its order). The periods and their source come from\n\
             # bench/corpus/rtl-bench-periods.toml, and the rows of bench/corpus/rtl-bench-overlay.toml\n\
             # (defines, macros without a `model`, `sdc_variables`) are added; none of them is in the\n\
             # package.\n\n{body}"
        ))
    }
}

/// `MANIFEST.toml` of the package, the fields that the corpus reads.
#[derive(Debug, Deserialize)]
struct PackageManifest {
    variant: Vec<PackageVariant>,
}

#[derive(Debug, Deserialize)]
struct PackageVariant {
    id: String,
    design: String,
    name: String,
    variant: String,
    description: String,
    licence: String,
    top: String,
    language: String,
    synthesis_files: String,
    #[serde(default)]
    include_dirs: Vec<String>,
    #[serde(default)]
    defines: BTreeMap<String, String>,
    #[serde(default)]
    macros: Vec<Macro>,
    #[serde(default)]
    clocks: Vec<Clock>,
    #[serde(default)]
    resets: Vec<String>,
    #[serde(default)]
    constraints: Vec<String>,
}

/// `designs/<design>/design.toml`, the fields that `MANIFEST.toml` lacks.
#[derive(Debug, Deserialize)]
struct DesignFile {
    variant: Vec<DesignVariant>,
}

#[derive(Debug, Deserialize)]
struct DesignVariant {
    id: String,
    synth: DesignSynth,
    #[serde(default)]
    clock: Vec<DesignClock>,
}

/// A `[[variant.clock]]` of `design.toml`: the name and the first reference frequency.
#[derive(Debug, Deserialize)]
struct DesignClock {
    name: String,
    #[serde(default)]
    reference: Vec<DesignReference>,
}

#[derive(Debug, Deserialize)]
struct DesignReference {
    frequency_mhz: u64,
}

#[derive(Debug, Deserialize)]
struct DesignSynth {
    #[serde(default)]
    single_unit: bool,
    #[serde(default)]
    slang_flags: Vec<String>,
    #[serde(default)]
    parameters: BTreeMap<String, toml::Value>,
    #[serde(default)]
    vhdl_library: Option<String>,
}

fn parameter_text(design: &str, key: &str, v: &toml::Value) -> Result<String> {
    match v {
        toml::Value::String(s) => Ok(s.clone()),
        toml::Value::Integer(i) => Ok(i.to_string()),
        other => bail!("{design}: parameter {key} is {other}, not a string or an integer"),
    }
}

/// The variant `id` of the checked-in manifest under `root`.
///
/// # Errors
/// The manifest cannot be read or has no such variant.
pub(crate) fn variant_of(root: &Path, id: &str) -> Result<Variant> {
    let manifest = super::set::Corpus::RtlBench.manifest();
    let m = Manifest::parse(&super::host::read(&root.join(&manifest))?)?;
    m.variant
        .into_iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{id} is not in {manifest}"))
}

/// The manifest of the package at `pkg`.
pub(crate) fn generate(pkg: &Path) -> Result<Manifest> {
    let periods = Periods::builtin()?;
    let overlay = Overlay::builtin()?;
    let text = super::host::read(&pkg.join("MANIFEST.toml"))?;
    let pm: PackageManifest = toml::from_str(&text).context("parsing MANIFEST.toml")?;
    let mut designs: BTreeMap<String, DesignFile> = BTreeMap::new();
    let mut variants = Vec::new();
    for v in pm.variant {
        if !designs.contains_key(&v.design) {
            let path = pkg.join("designs").join(&v.design).join("design.toml");
            let d: DesignFile = toml::from_str(&super::host::read(&path)?)
                .with_context(|| format!("parsing {}", path.display()))?;
            designs.insert(v.design.clone(), d);
        }
        let dv = designs[&v.design]
            .variant
            .iter()
            .find(|d| d.id == v.variant)
            .with_context(|| {
                format!(
                    "designs/{}/design.toml has no variant {}",
                    v.design, v.variant
                )
            })?;
        let synth = &dv.synth;
        let mut clocks = v.clocks;
        for c in &mut clocks {
            c.reference_mhz = dv
                .clock
                .iter()
                .find(|d| d.name == c.name)
                .and_then(|d| d.reference.first())
                .map(|r| r.frequency_mhz);
        }
        let mut parameters = BTreeMap::new();
        for (k, val) in &synth.parameters {
            parameters.insert(k.clone(), parameter_text(&v.design, k, val)?);
        }
        let mut variant = Variant {
            id: v.id,
            design: v.design,
            name: v.name,
            description: v.description,
            licence: v.licence,
            top: v.top,
            language: v.language,
            vhdl_library: synth.vhdl_library.clone(),
            files: v.synthesis_files,
            include_dirs: v.include_dirs,
            defines: v.defines,
            single_unit: synth.single_unit,
            slang_flags: synth.slang_flags.clone(),
            parameters,
            macros: v.macros,
            clocks,
            resets: v.resets,
            sky130_period_ps: None,
            asap7_period_ps: None,
            period_source: None,
            sdc: v.constraints,
            sdc_variables: Vec::new(),
            sdc_skips: Vec::new(),
            sdc_unresolved: Vec::new(),
            cpu_limits: Vec::new(),
            replace: Vec::new(),
            base: None,
            blocks: Vec::new(),
        };
        periods.set(&mut variant);
        variants.push(variant);
    }
    overlay.apply(&mut variants)?;
    overlay.derive(&mut variants, &periods)?;
    if let Some(e) = periods
        .period
        .iter()
        .find(|e| !variants.iter().any(|v| v.id == e.variant))
    {
        bail!(
            "rtl-bench-periods.toml: {} is not a variant of the package",
            e.variant
        );
    }
    Ok(Manifest { variant: variants })
}

/// The slang options of a variant as knobs of our frontend. Only options we know are accepted, so
/// a new option of the package is never skipped silently. `--timescale=` is accepted and gives
/// no knob: time has no meaning for synthesis, and the frontend always gives slang a default
/// time scale, which only meets the rule that all design elements have one once one has.
///
/// # Errors
/// An option has no meaning for our frontend yet.
pub(crate) fn knobs(flags: &[String]) -> Result<Vec<(String, sc_api::knob::KnobValue)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        let f = flags[i].as_str();
        if f.starts_with("--timescale=") {
            // Ignored, see above.
        } else if f == "--timescale" {
            i += 1;
            if i >= flags.len() {
                bail!("slang option `--timescale` of design.toml has no value");
            }
        } else if f == "--allow-use-before-declare" {
            out.push((
                "frontend.allow_use_before_declare".to_owned(),
                sc_api::knob::KnobValue::Bool(true),
            ));
        } else if let Some(fmt) = f.strip_prefix("--translate-off-format=") {
            if !sc_frontend::exchange::bundle::TRANSLATE_OFF_FORMATS.contains(&fmt) {
                bail!("slang translate-off format `{fmt}` is not in TRANSLATE_OFF_FORMATS");
            }
        } else if f == "--translate-off-format" {
            i += 1;
            let Some(fmt) = flags.get(i).map(String::as_str) else {
                bail!("slang option `--translate-off-format` of design.toml has no value");
            };
            if !sc_frontend::exchange::bundle::TRANSLATE_OFF_FORMATS.contains(&fmt) {
                bail!("slang translate-off format `{fmt}` is not in TRANSLATE_OFF_FORMATS");
            }
        } else if f == "--allow-toplevel-iface-ports" {
            // Accepted: top-level interface ports are allowed by slang when elaborating a
            // named top module with modport-qualified interface ports (as in caliptra_top).
        } else if f.starts_with("-Wno-") {
            // Warning suppression: warnings never fail elaboration in our frontend.
        } else {
            bail!("slang option `{f}` of design.toml has no meaning for our frontend yet");
        }
        i += 1;
    }
    Ok(out)
}

/// Writes the manifest of `pkg`, or with `check` compares it with the file and fails on a
/// difference.
pub(crate) fn run(root: &Path, pkg: &Path, check: bool) -> Result<()> {
    let text = generate(pkg)?.text()?;
    Manifest::parse(&text)?;
    super::manifest::write_or_check(root, &super::set::Corpus::RtlBench.manifest(), &text, check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_occamy_blocks_variant_gets_two_clocks_from_its_own_row() {
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let v = m
            .variant
            .iter()
            .find(|v| v.id == "occamy.q2c2_blocks")
            .unwrap();
        let (ps, source) = v.period_for("sky130").unwrap();
        assert_eq!(ps, 43000);
        assert!(source.contains("snitch_cluster.occamy"), "{source}");
        let sdc = v.period_sdc(ps).unwrap();
        println!("{sdc}");
        assert!(sdc.contains("create_clock -name clk_i -period 43.000 [get_ports {clk_i}]"));
        assert!(
            sdc.contains(
                "create_clock -name clk_periph_i -period 143.333 [get_ports {clk_periph_i}]"
            ),
            "{sdc}"
        );
        assert_eq!(v.period_for("asap7").unwrap().0, 2000);
    }

    #[test]
    fn a_period_gives_every_clock_one_create_clock_in_the_ratio_of_the_package() {
        let mut v = variant("a.v");
        let clock = |n: &str, mhz| Clock {
            name: n.into(),
            port: format!("{n}_p"),
            reference_mhz: mhz,
        };
        v.clocks = vec![clock("clk_i", Some(1000)), clock("clk_periph_i", Some(300))];
        let text = v.period_sdc(43000).unwrap();
        assert!(
            text.contains("create_clock -name clk_i -period 43.000 [get_ports {clk_i_p}]\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "create_clock -name clk_periph_i -period 143.333 [get_ports {clk_periph_i_p}]\n"
            ),
            "{text}"
        );
        v.clocks[1].reference_mhz = None;
        let e = format!("{:#}", v.period_sdc(43000).unwrap_err());
        assert!(
            e.contains("a.v: clock clk_periph_i has no frequency in the package"),
            "{e}"
        );
        v.clocks.clear();
        assert!(v.period_sdc(1).is_err());
    }

    fn variant(id: &str) -> Variant {
        let (design, _) = id.split_once('.').unwrap();
        Variant {
            id: id.into(),
            design: design.into(),
            name: "D".into(),
            description: "d".into(),
            licence: "MIT".into(),
            top: "t".into(),
            language: "sv-2017".into(),
            vhdl_library: None,
            files: format!("designs/{design}/variants/v/synth.f"),
            include_dirs: vec!["designs/a/src/inc".into()],
            defines: BTreeMap::from([
                ("SYNTHESIS".into(), String::new()),
                ("W".into(), "8".into()),
            ]),
            single_unit: false,
            slang_flags: vec!["--timescale=1ns/1ps".into()],
            parameters: BTreeMap::new(),
            macros: vec![Macro {
                module: "m".into(),
                model: Some("designs/a/src/m.sv".into()),
                reason: None,
            }],
            clocks: vec![Clock {
                reference_mhz: None,
                name: "clk".into(),
                port: "clk_i".into(),
            }],
            resets: vec!["rst_ni".into()],
            sky130_period_ps: None,
            asap7_period_ps: None,
            period_source: None,
            sdc: Vec::new(),
            sdc_variables: Vec::new(),
            sdc_skips: Vec::new(),
            sdc_unresolved: Vec::new(),
            cpu_limits: Vec::new(),
            replace: Vec::new(),
            base: None,
            blocks: Vec::new(),
        }
    }

    #[test]
    fn manifest_round_trips_and_rejects_bad_entries() {
        let m = Manifest {
            variant: vec![variant("a.v"), variant("b.v")],
        };
        let text = m.text().unwrap();
        assert!(text.contains("[[variant]]\nid = \"a.v\""), "{text}");
        assert_eq!(Manifest::parse(&text).unwrap(), m);
        let dup = Manifest {
            variant: vec![variant("a.v"), variant("a.v")],
        };
        let e = Manifest::parse(&dup.text().unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "variant a.v is listed twice");
        let mut bad = variant("a.v");
        bad.design = "b".into();
        let e = Manifest::parse(&Manifest { variant: vec![bad] }.text().unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "variant id a.v is not `design.variant` of b");
        let mut bad = variant("a.v");
        bad.sky130_period_ps = Some(1000);
        let e = Manifest::parse(
            &Manifest {
                variant: vec![bad.clone()],
            }
            .text()
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "variant a.v: periods and period_source go together"
        );
        bad.period_source = Some("s".into());
        bad.sky130_period_ps = Some(0);
        let e = Manifest::parse(&Manifest { variant: vec![bad] }.text().unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "variant a.v: a period is 0");
        let e = Manifest::parse("[[variant]]\nid = \"a.v\"\nextra = 1\n").unwrap_err();
        assert!(format!("{e:#}").contains("unknown field `extra`"), "{e:#}");
    }

    #[test]
    fn the_file_list_resolves_against_the_design_and_the_package() {
        let dir = std::env::temp_dir().join(format!("rtlb-fl-{}", std::process::id()));
        let v = variant("a.v");
        let list = dir.join(&v.files);
        std::fs::create_dir_all(list.parent().unwrap()).unwrap();
        std::fs::write(&list, "# c\nsrc/x.sv\n../shared/y.sv\n").unwrap();
        let l = v.file_list(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            l.sources,
            [
                dir.join("designs/a/src/x.sv"),
                dir.join("designs/shared/y.sv")
            ]
        );
        assert_eq!(l.include_dirs, [dir.join("designs/a/src/inc")]);
        // A macro without a value stays a bare name.
        assert_eq!(l.defines, ["SYNTHESIS", "W=8"]);
    }

    #[test]
    fn the_periods_table_is_checked() {
        let t = "[[period]]\nvariant = \"a.v\"\nsky130_period_ps = 8000\nsource = \"s\"\n";
        assert_eq!(Periods::parse(t).unwrap().period.len(), 1);
        assert_eq!(Periods::parse("# empty\n").unwrap().period.len(), 0);
        let msg = |t: &str| Periods::parse(t).unwrap_err().to_string();
        assert_eq!(
            msg(&format!("{t}{t}")),
            "rtl-bench-periods.toml: variant a.v is listed twice"
        );
        assert_eq!(
            msg(&t.replace("8000", "0")),
            "rtl-bench-periods.toml: variant a.v has period 0"
        );
        assert_eq!(
            msg(&t.replace("sky130_period_ps = 8000\n", "")),
            "rtl-bench-periods.toml: variant a.v has no period"
        );
        assert_eq!(
            msg(&t.replace("\"s\"", "\" \"")),
            "rtl-bench-periods.toml: variant a.v has no source"
        );
        assert!(Periods::parse(&t.replace("source", "src")).is_err());
        assert!(Periods::builtin().is_ok());
    }

    #[test]
    fn the_overlay_adds_defines_and_macros_and_refuses_repeats() {
        let t = "[[define]]\nvariant = \"a.v\"\nname = \"YOSYS\"\nreason = \"r\"\n\
                 [[macro]]\nvariant = \"a.v\"\nmodule = \"ram\"\nreason = \"r2\"\n";
        let o = Overlay::parse(t).unwrap();
        let mut vs = vec![variant("a.v")];
        o.apply(&mut vs).unwrap();
        assert_eq!(vs[0].defines["YOSYS"], "");
        let m = vs[0].macros.last().unwrap();
        assert_eq!(
            (m.module.as_str(), m.model.as_deref(), m.reason.as_deref()),
            ("ram", None, Some("r2"))
        );
        // The package already has it.
        let e = o.apply(&mut vs).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: the package already defines YOSYS for a.v"
        );
        let t2 = "[[macro]]\nvariant = \"a.v\"\nmodule = \"m\"\nreason = \"r\"\n";
        let e = Overlay::parse(t2)
            .unwrap()
            .apply(&mut [variant("a.v")])
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: the package already lists the macro m for a.v"
        );
        let e = o.apply(&mut [variant("b.v")]).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: a.v is not a variant of the package"
        );
        assert_eq!(
            Overlay::parse(&t.replace("\"r\"", "\" \""))
                .unwrap_err()
                .to_string(),
            "rtl-bench-overlay.toml: define YOSYS of a.v has no reason"
        );
        assert!(Overlay::parse(&format!("{t}{t}")).is_err());
        assert!(Overlay::builtin().is_ok());
    }

    #[test]
    fn the_timescale_flag_is_ignored_and_unknown_flags_are_errors() {
        // No knob: the time scale is a fixed setting of the request.
        assert_eq!(knobs(&["--timescale=1ns/1ps".to_owned()]).unwrap(), []);
        assert_eq!(knobs(&[]).unwrap(), []);
        let e = knobs(&["--foo".to_owned()]).unwrap_err().to_string();
        assert_eq!(
            e,
            "slang option `--foo` of design.toml has no meaning for our frontend yet"
        );
    }

    #[test]
    fn the_checked_in_manifest_parses() {
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let ids: Vec<&str> = m.variant.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "blackparrot.unicore",
                "boom.smallv3",
                "bsg-manycore.pod_1x1_4x2y",
                "bsg-manycore.pod_1x1",
                "caliptra.core",
                "gemmini.rocket16x16",
                "microwatt.core",
                "naxriscv.rv64",
                "neorv32.default",
                "occamy.full",
                "occamy.q2c2",
                "opentitan.earlgrey",
                "saturn.rocketv256d128",
                "taxi.eth_phy_10g",
                "taxi.kc705_gmii",
                "vortex.default",
                "wally.rv64gc",
                "xiangshan.minimal",
                "occamy.q2c2_blocks",
                "occamy.full_blocks",
            ]
        );
        let blk = m
            .variant
            .iter()
            .find(|v| v.id == "occamy.q2c2_blocks")
            .unwrap();
        assert_eq!(blk.base.as_deref(), Some("occamy.q2c2"));
        assert_eq!(blk.blocks, ["occamy_cluster_wrapper"]);
        let ot = m
            .variant
            .iter()
            .find(|v| v.id == "opentitan.earlgrey")
            .unwrap();
        assert!(ot.single_unit);
        let boom = m.variant.iter().find(|v| v.id == "boom.smallv3").unwrap();
        assert_eq!(boom.slang_flags, ["--timescale=1ns/1ps"]);
    }

    /// `m` with the overlay and the periods applied again to its package variants. A macro of the
    /// overlay is one with a reason. A define has no such mark: a define that only the overlay
    /// gave and that lost its row is taken for one of the package.
    fn with_tables_applied_again(m: &Manifest, overlay: &Overlay, periods: &Periods) -> Manifest {
        let mut variant: Vec<Variant> = m
            .variant
            .iter()
            .filter(|v| v.base.is_none())
            .cloned()
            .collect();
        for v in &mut variant {
            for d in overlay.define.iter().filter(|d| d.variant == v.id) {
                v.defines.remove(&d.name);
            }
            v.macros.retain(|m| m.reason.is_none());
            v.sdc_variables.clear();
            v.sdc_skips.clear();
            v.sdc_unresolved.clear();
            v.cpu_limits.clear();
            v.replace.clear();
            periods.set(v);
        }
        overlay.apply(&mut variant).unwrap();
        overlay.derive(&mut variant, periods).unwrap();
        Manifest { variant }
    }

    /// The comparison of `manifest --check` that needs no package. A stale manifest stops every
    /// sweep at its start, so a table and the manifest change together.
    #[test]
    fn the_checked_in_manifest_has_the_rows_of_its_tables() {
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut overlay = Overlay::builtin().unwrap();
        let mut periods = Periods::builtin().unwrap();
        let again = with_tables_applied_again(&m, &overlay, &periods);
        for (have, want) in m.variant.iter().zip(&again.variant) {
            assert_eq!(
                have, want,
                "bench/corpus/rtl-bench.toml is stale; run `cargo xtask bench corpus manifest --corpus rtl-bench`"
            );
        }
        assert_eq!(m, again, "bench/corpus/rtl-bench.toml is stale");

        // A table that changes alone is seen: a row less, another value, another period.
        let row = overlay.cpu_limit.pop().unwrap();
        assert_ne!(m, with_tables_applied_again(&m, &overlay, &periods));
        overlay.cpu_limit.push(row);
        overlay.define[0].value.push('x');
        assert_ne!(m, with_tables_applied_again(&m, &overlay, &periods));
        overlay.define[0].value.pop();
        periods.period[0].source.push('x');
        assert_ne!(m, with_tables_applied_again(&m, &overlay, &periods));
    }

    #[test]
    fn the_overlay_adds_tcl_variables_and_checks_its_rows() {
        let t = "[[tcl]]\nvariant = \"a.v\"\nname = \"X\"\nvalue = \"1\"\nreason = \"r\"\n\
                 [[tcl]]\nvariant = \"a.v\"\nname = \"Y\"\nkit = \"sky130\"\nreason = \"r\"\n";
        let o = Overlay::parse(t).unwrap();
        let mut with = variant("a.v");
        with.sdc = vec!["designs/a/c.sdc".into()];
        let mut vs = vec![with];
        o.apply(&mut vs).unwrap();
        assert_eq!(
            vs[0].sdc_variables,
            [
                SdcVariable {
                    name: "X".into(),
                    value: "1".into(),
                    kit: None
                },
                SdcVariable {
                    name: "Y".into(),
                    value: String::new(),
                    kit: Some("sky130".into())
                }
            ]
        );
        // A variant with no constraint file reads no variable.
        let e = o.apply(&mut [variant("a.v")]).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: a.v has no constraint files, so it reads no Tcl variable X"
        );
        let msg = |t: &str| Overlay::parse(t).unwrap_err().to_string();
        assert_eq!(
            msg(&t.replace("reason = \"r\"", "reason = \" \"")),
            "rtl-bench-overlay.toml: Tcl variable X of a.v has no reason"
        );
        assert_eq!(
            msg(&t.replace("sky130", "gf180")),
            "rtl-bench-overlay.toml: Tcl variable Y of a.v is for the kit `gf180`, not sky130 or asap7"
        );
        assert_eq!(
            msg(&format!("{t}{t}")),
            "rtl-bench-overlay.toml: Tcl variable X of a.v is listed twice"
        );
        let both = format!("{t}[[tcl]]\nvariant = \"a.v\"\nname = \"Y\"\nreason = \"r\"\n");
        assert_eq!(
            msg(&both),
            "rtl-bench-overlay.toml: Tcl variable Y of a.v is given for every kit and for one kit"
        );
        let e = Manifest::parse(
            &Manifest {
                variant: vec![{
                    let mut v = variant("a.v");
                    v.sdc_variables = vec![SdcVariable {
                        name: "X".into(),
                        value: "1".into(),
                        kit: None,
                    }];
                    v
                }],
            }
            .text()
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "variant a.v: Tcl variables without constraint files"
        );
    }

    #[test]
    fn a_cpu_limit_row_is_checked_and_gives_the_limit_of_its_kit() {
        let t = "[[cpu_limit]]\nvariant = \"a.v\"\nkit = \"sky130\"\nmeasured_cpu_s = 2917\n\
                 margin_percent = 125\ncommit = \"abc\"\ndate = \"2026-11-15\"\nloadavg = \"4.2/1.7\"\n\
                 reason = \"the buffer step costs 1857 CPU s\"\n";
        let o = Overlay::parse(t).unwrap();
        let mut vs = vec![variant("a.v")];
        o.apply(&mut vs).unwrap();
        // 2917 s with a margin of 25 percent, rounded up.
        assert_eq!(vs[0].cpu_limit_for("sky130"), Some(3647));
        assert_eq!(vs[0].cpu_limit_for("asap7"), None);
        let msg = |t: &str| Overlay::parse(t).unwrap_err().to_string();
        assert_eq!(
            msg(&t.replace("125", "99")),
            "rtl-bench-overlay.toml: CPU limit of a.v for sky130: the margin is below 100 percent"
        );
        assert_eq!(
            msg(&t.replace("sky130", "gf180")),
            "rtl-bench-overlay.toml: CPU limit of a.v for gf180: the kit is not sky130 or asap7"
        );
        assert_eq!(
            msg(&t.replace("2917", "0")),
            "rtl-bench-overlay.toml: CPU limit of a.v for sky130: the measured CPU time is not positive"
        );
        assert_eq!(
            msg(&t.replace("the buffer step costs 1857 CPU s", " ")),
            "rtl-bench-overlay.toml: CPU limit of a.v for sky130 has no reason, commit or date"
        );
        assert_eq!(
            msg(&format!("{t}{t}")),
            "rtl-bench-overlay.toml: CPU limit of a.v for sky130 is listed twice"
        );
    }

    #[test]
    fn a_derived_variant_copies_its_base_with_blocks_and_its_own_cpu_limits_and_periods() {
        let limit = |id: &str, cpu: u32| {
            format!(
                "[[cpu_limit]]\nvariant = \"{id}\"\nkit = \"sky130\"\nmeasured_cpu_s = {cpu}\n\
                 margin_percent = 200\ncommit = \"abc\"\ndate = \"2026-12-22\"\nloadavg = \"1/1\"\n\
                 reason = \"r\"\n"
            )
        };
        let t = format!(
            "[[derived]]\nid = \"a.v_blocks\"\nbase = \"a.v\"\ndescription = \"blk\"\n\
             blocks = [\"tile\"]\n{}{}",
            limit("a.v", 50),
            limit("a.v_blocks", 100)
        );
        let own = "[[period]]\nvariant = \"a.v_blocks\"\nsky130_period_ps = 9000\nsource = \"s\"\n";
        let base_only = "[[period]]\nvariant = \"a.v\"\nsky130_period_ps = 8000\nsource = \"s\"\n";
        let o = Overlay::parse(&t).unwrap();
        let run = |periods: &str| {
            let mut vs = vec![variant("a.v")];
            let p = Periods::parse(periods).unwrap();
            vs[0].sky130_period_ps = p
                .period
                .iter()
                .find(|e| e.variant == "a.v")
                .and_then(|e| e.sky130_period_ps);
            o.apply(&mut vs).unwrap();
            o.derive(&mut vs, &p).unwrap();
            vs
        };
        let vs = run(base_only);
        assert_eq!(vs.len(), 2);
        let d = &vs[1];
        assert_eq!(d.id, "a.v_blocks");
        assert_eq!(d.base.as_deref(), Some("a.v"));
        assert_eq!(d.blocks, ["tile"]);
        assert_eq!(d.description, "blk");
        assert_eq!(d.files, vs[0].files);
        // The limit row of the base stays with the base; the derived variant has its own only.
        assert_eq!(vs[0].cpu_limit_for("sky130"), Some(100));
        assert_eq!(vs[0].cpu_limits.len(), 1);
        assert_eq!(d.cpu_limit_for("sky130"), Some(200));
        assert_eq!(d.cpu_limits.len(), 1);
        assert!(vs[0].blocks.is_empty() && vs[0].base.is_none());
        // A base with a period and a derived variant without a row has none.
        assert_eq!(vs[0].sky130_period_ps, Some(8000));
        assert_eq!(d.sky130_period_ps, None);
        assert_eq!(d.period_source, None);
        // A derived variant with its own row has it.
        let vs = run(own);
        assert_eq!(vs[1].sky130_period_ps, Some(9000));
        assert_eq!(vs[1].period_source.as_deref(), Some("s"));
        let msg = |t: &str| {
            let mut vs = vec![variant("a.v")];
            let o = Overlay::parse(t).unwrap();
            o.apply(&mut vs).unwrap();
            o.derive(&mut vs, &Periods::parse("").unwrap())
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            msg(&t.replace("base = \"a.v\"", "base = \"q.v\"")),
            "rtl-bench-overlay.toml: a.v_blocks: base q.v is not a variant of the package"
        );
        assert_eq!(
            msg(&t.replace("blocks = [\"tile\"]", "blocks = []")),
            "rtl-bench-overlay.toml: derived a.v_blocks has no blocks"
        );
        let two = format!(
            "{t}[[derived]]\nid = \"a.v\"\nbase = \"a.v\"\ndescription = \"d\"\nblocks = [\"t\"]\n"
        );
        assert_eq!(
            msg(&two),
            "rtl-bench-overlay.toml: a.v is a variant of the package"
        );
    }

    const REPLACE_ROW: &str = "[[replace]]\nvariant = \"a.v\"\nkit = \"sky130\"\nmodule = \"m\"\n\
         upstream = \"designs/a/src/m.sv\"\n\
         upstream_sha256 = \"ce0001a0daefb3fe4640adaaab777d6432a7b46c3374ef6fd25d6da1cdc2e9f9\"\n\
         adapter = \"adapters/sky130/m.sv\"\nliberty = \"pad.lib\"\nlef = [\"pad.lef\"]\n\
         cells = [\"pad\"]\nreason = \"the pad cells\"\n";

    #[test]
    fn the_other_sources_of_a_replace_row_are_hashed_like_the_upstream_source() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pkg.sv"), "package p; endpackage\n").unwrap();
        let good = hex_of(b"package p; endpackage\n");
        // The key goes in the row: an inline array of tables.
        let text = REPLACE_ROW.replace(
            "cells = [\"pad\"]",
            &format!("also = [{{ path = \"pkg.sv\", sha256 = \"{good}\" }}]\ncells = [\"pad\"]"),
        );
        let o = Overlay::parse(&text).unwrap();
        let mut vs = vec![variant("a.v")];
        o.apply(&mut vs).unwrap();
        let r = vs[0].replacements_for("sky130")[0];
        assert_eq!(r.also.len(), 1);
        r.check_also("a.v", dir.path()).unwrap();
        // Another source: the drift message names the file, both hashes and the adapter.
        std::fs::write(dir.path().join("pkg.sv"), "package p; // new\n").unwrap();
        let e = r.check_also("a.v", dir.path()).unwrap_err().to_string();
        assert!(
            e.contains("rtl-bench-overlay.toml: a.v: pkg.sv has the SHA-256 ")
                && e.contains(&format!(
                    "the adapter adapters/sky130/m.sv was made from {good}; compare the adapter with the new source"
                )),
            "{e}"
        );
        // A hash that is no hex, and a path outside the package.
        let bad = text.replace(&good, "xyz");
        let e = Overlay::parse(&bad).unwrap_err().to_string();
        assert!(
            e.contains("the SHA-256 of pkg.sv is not 64 lower case hex digits"),
            "{e}"
        );
        let out = text.replace("path = \"pkg.sv\"", "path = \"../pkg.sv\"");
        let e = Overlay::parse(&out).unwrap_err().to_string();
        assert!(
            e.contains("the source ../pkg.sv is not a relative path inside the package"),
            "{e}"
        );
    }

    fn hex_of(b: &[u8]) -> String {
        filelist::hex(&sha2::Sha256::digest(b))
    }

    #[test]
    fn a_replace_row_is_applied_for_its_kit_only() {
        let o = Overlay::parse(REPLACE_ROW).unwrap();
        let mut vs = vec![variant("a.v")];
        o.apply(&mut vs).unwrap();
        let r = vs[0].replacements_for("sky130");
        assert_eq!(r.len(), 1);
        assert_eq!(
            (
                r[0].module.as_str(),
                r[0].adapter.as_str(),
                r[0].liberty.as_str()
            ),
            ("m", "adapters/sky130/m.sv", "pad.lib")
        );
        assert_eq!(r[0].lef, ["pad.lef"]);
        assert_eq!(r[0].cells, ["pad"]);
        assert_eq!(vs[0].replacements_for("asap7").len(), 0);
        // The row is a source of the file list of its variant.
        let src = r[0].source_of("a.v");
        assert_eq!(
            (src.variant.as_str(), src.source.as_str(), src.with.as_str()),
            ("a.v", "designs/a/src/m.sv", "adapters/sky130/m.sv")
        );
        // It goes through the manifest text.
        let m = Manifest { variant: vs };
        assert_eq!(Manifest::parse(&m.text().unwrap()).unwrap(), m);
        // The module is a macro of the variant, also in the manifest.
        let mut other = variant("a.v");
        other.macros.clear();
        let e = o.apply(&mut [other]).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: a.v has no macro m, so no kit can replace it"
        );
        let mut bad = m.clone();
        bad.variant[0].macros.clear();
        let e = Manifest::parse(&bad.text().unwrap())
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "variant a.v: the replaced module m is no macro of the variant"
        );
        let e = o.apply(&mut [variant("b.v")]).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: a.v is not a variant of the package"
        );
    }

    #[test]
    fn a_replace_row_is_checked_and_every_key_is_known() {
        let msg = |t: &str| Overlay::parse(t).unwrap_err().to_string();
        let what = "replacement of m of a.v for";
        let t = REPLACE_ROW;
        assert_eq!(
            msg(&t.replace("\"sky130\"", "\"gf180\"")),
            format!("rtl-bench-overlay.toml: {what} gf180: the kit is not sky130 or asap7")
        );
        assert_eq!(
            msg(&t.replace("the pad cells", " ")),
            format!("rtl-bench-overlay.toml: {what} sky130 has no reason")
        );
        assert_eq!(
            msg(&t.replace("module = \"m\"", "module = \" \"")),
            "rtl-bench-overlay.toml: replacement of   of a.v for sky130 has no module"
        );
        for up in ["/designs/a/m.sv", "designs/../m.sv", "designs//m.sv", " "] {
            assert_eq!(
                msg(&t.replace("designs/a/src/m.sv", up)),
                format!(
                    "rtl-bench-overlay.toml: {what} sky130: the upstream source is not a relative path inside the package"
                ),
                "{up}"
            );
        }
        for ad in ["/adapters/m.sv", "../m.sv", "a/./m.sv"] {
            assert_eq!(
                msg(&t.replace("adapters/sky130/m.sv", ad)),
                format!(
                    "rtl-bench-overlay.toml: {what} sky130: the adapter is not a relative path inside bench/corpus"
                ),
                "{ad}"
            );
        }
        let sha = "ce0001a0daefb3fe4640adaaab777d6432a7b46c3374ef6fd25d6da1cdc2e9f9";
        for bad in [&sha[1..], &sha.to_uppercase(), &sha.replace('c', "g")] {
            assert_eq!(
                msg(&t.replace(sha, bad)),
                format!(
                    "rtl-bench-overlay.toml: {what} sky130: the SHA-256 is not 64 lower case hex digits"
                ),
                "{bad}"
            );
        }
        assert_eq!(
            msg(&t.replace("lef = [\"pad.lef\"]", "lef = []")),
            format!("rtl-bench-overlay.toml: {what} sky130 lists no LEF file")
        );
        for (from, to) in [
            ("liberty = \"pad.lib\"", "liberty = \"d/pad.lib\""),
            ("liberty = \"pad.lib\"", "liberty = \"\""),
            ("lef = [\"pad.lef\"]", "lef = [\"../pad.lef\"]"),
        ] {
            assert_eq!(
                msg(&t.replace(from, to)),
                format!(
                    "rtl-bench-overlay.toml: {what} sky130: a Liberty or LEF file is not a plain file name"
                ),
                "{to}"
            );
        }
        assert_eq!(
            msg(&t.replace("cells = [\"pad\"]", "cells = []")),
            format!("rtl-bench-overlay.toml: {what} sky130 lists no cell")
        );
        assert_eq!(
            msg(&t.replace("cells = [\"pad\"]", "cells = [\"a/b\"]")),
            format!("rtl-bench-overlay.toml: {what} sky130: a cell is not a plain module name")
        );
        assert_eq!(
            msg(&format!("{t}{t}")),
            format!("rtl-bench-overlay.toml: {what} sky130 is listed twice")
        );
        // The same module of one variant for two kits is two rows.
        assert!(Overlay::parse(&format!("{t}{}", t.replace("sky130", "asap7"))).is_ok());
        // No key is unknown, none is missing.
        let e = format!(
            "{:#}",
            Overlay::parse(&format!("{t}extra = 1\n")).unwrap_err()
        );
        assert!(e.contains("unknown field `extra`"), "{e}");
        let e = format!(
            "{:#}",
            Overlay::parse(&t.replace("adapter = \"adapters/sky130/m.sv\"\n", "")).unwrap_err()
        );
        assert!(e.contains("missing field `adapter`"), "{e}");
    }

    #[test]
    fn the_pad_wrapper_of_earl_grey_is_an_adapter_on_sky130_only() {
        let root = crate::xtask_dir().join("..");
        let m = Manifest::parse(
            &std::fs::read_to_string(root.join("bench/corpus/rtl-bench.toml")).unwrap(),
        )
        .unwrap();
        let ot = m
            .variant
            .iter()
            .find(|v| v.id == "opentitan.earlgrey")
            .unwrap();
        let r = ot.replacements_for("sky130");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].module, "prim_pad_wrapper");
        assert!(r[0].upstream.ends_with("/prim_pad_wrapper.sv"));
        assert_eq!(ot.replacements_for("asap7").len(), 0);
        // The module is still a macro: asap7 keeps the black box of it.
        assert!(ot.macros.iter().any(|m| m.module == "prim_pad_wrapper"));
        assert!(
            m.variant
                .iter()
                .filter(|v| v.id != "opentitan.earlgrey")
                .all(|v| v.replace.is_empty())
        );
        // The adapter defines the module and instantiates the cells of the row's library.
        let text = std::fs::read_to_string(root.join("bench/corpus").join(&r[0].adapter)).unwrap();
        assert!(text.contains("\nmodule prim_pad_wrapper\n"), "{text}");
        for cell in [
            "sky130_ef_io__gpiov2_pad_wrapped u_pad",
            "sky130_ef_io__analog_pad u_pad",
        ] {
            assert!(text.contains(cell), "{cell}");
        }
        assert!(r[0].lef.iter().any(|l| l == "sky130_ef_io__analog_pad.lef"));
        // Each cell is declared by the adapter as a module of its own name.
        for cell in &r[0].cells {
            assert!(text.contains(&format!("\nmodule {cell} (")), "{cell}");
        }
        assert_eq!(r[0].cells.len(), 2);
        assert!(
            r[0].liberty
                .starts_with("sky130_ef_io__gpiov2_pad_wrapped_")
        );
    }

    /// The names of the parameters and ports of the module in `text`: every identifier before a
    /// `,` or `)` or `=` at the end of a declaration of its header, as the words in order.
    fn header_words(text: &str) -> Vec<String> {
        let start = text.find("\nmodule prim_pad_wrapper").unwrap();
        let rest = &text[start..];
        let end = rest.find(");").unwrap();
        rest[..end]
            .lines()
            .map(|l| l.split("//").next().unwrap_or("").trim().to_owned())
            .filter(|l| !l.is_empty())
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    }

    #[test]
    fn the_adapter_has_the_ports_and_parameters_of_the_upstream_module_it_replaces() {
        let Some(pkg) = std::env::var_os("SC_RTL_BENCH") else {
            eprintln!("skipped: SC_RTL_BENCH is not set (nix develop .#synth)");
            return;
        };
        let root = crate::xtask_dir().join("..");
        let m = Manifest::parse(
            &std::fs::read_to_string(root.join("bench/corpus/rtl-bench.toml")).unwrap(),
        )
        .unwrap();
        let ot = m
            .variant
            .iter()
            .find(|v| v.id == "opentitan.earlgrey")
            .unwrap();
        let r = &ot.replacements_for("sky130")[0];
        let pkg = std::path::PathBuf::from(pkg);
        let upstream = std::fs::read(pkg.join(&r.upstream)).unwrap();
        assert_eq!(super::super::host::sha256_hex(&upstream), r.upstream_sha256);
        let up = header_words(&String::from_utf8(upstream).unwrap());
        let ad = std::fs::read_to_string(root.join("bench/corpus").join(&r.adapter)).unwrap();
        assert_eq!(header_words(&ad), up);
    }

    #[test]
    fn skip_and_unresolved_rows_are_checked_and_applied() {
        let t = "[[sdc_skip]]\nvariant = \"a.v\"\nfile = \"designs/a/c.sdc\"\nline = 5\nreason = \"r\"\n\
                 [[sdc_unresolved]]\nvariant = \"a.v\"\npattern = \"u/*/SR\"\nreason = \"in the pad\"\nkit = \"sky130\"\n";
        let o = Overlay::parse(t).unwrap();
        let mut with = variant("a.v");
        with.sdc = vec!["designs/a/c.sdc".into()];
        let mut vs = vec![with];
        o.apply(&mut vs).unwrap();
        assert_eq!(
            vs[0].sdc_skips,
            [SdcSkip {
                file: "designs/a/c.sdc".into(),
                line: 5,
                reason: "r".into()
            }]
        );
        let p = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(
            vs[0].sdc_unresolved_for("sky130"),
            [p("u/*/SR", "in the pad")]
        );
        assert_eq!(vs[0].sdc_unresolved_for("asap7"), []);
        // A skip names a file the variant lists.
        let mut other = variant("a.v");
        other.sdc = vec!["designs/a/d.sdc".into()];
        let e = o.apply(&mut [other]).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: a.v does not list the constraint file designs/a/c.sdc, so line 5 cannot be skipped"
        );
        let msg = |t: &str| Overlay::parse(t).unwrap_err().to_string();
        assert_eq!(
            msg(&t.replace("reason = \"r\"", "reason = \" \"")),
            "rtl-bench-overlay.toml: skip of line 5 of designs/a/c.sdc for a.v has no reason"
        );
        assert_eq!(
            msg(&t.replace("line = 5", "line = 0")),
            "rtl-bench-overlay.toml: skip of line 0 of designs/a/c.sdc for a.v: lines start at 1"
        );
        assert_eq!(
            msg(&t.replace("sky130", "gf180")),
            "rtl-bench-overlay.toml: unresolved pattern u/*/SR of a.v is for the kit `gf180`, not sky130 or asap7"
        );
    }

    #[test]
    fn the_flow_reads_the_tcl_scripts_before_the_sdc_files_and_the_variables_of_its_kit() {
        let mut v = variant("a.v");
        v.sdc = vec![
            "designs/a/x.sdc".into(),
            "designs/a/setup.tcl".into(),
            "designs/a/y.sdc".into(),
            "designs/a/more.tcl".into(),
        ];
        let pkg = Path::new("/pkg");
        assert_eq!(
            v.sdc_files(pkg),
            [
                "/pkg/designs/a/setup.tcl",
                "/pkg/designs/a/more.tcl",
                "/pkg/designs/a/x.sdc",
                "/pkg/designs/a/y.sdc"
            ]
            .map(PathBuf::from)
        );
        let var = |n: &str, val: &str, kit: Option<&str>| SdcVariable {
            name: n.into(),
            value: val.into(),
            kit: kit.map(str::to_owned),
        };
        v.sdc_variables = vec![
            var("A", "1", None),
            var("B", "sky", Some("sky130")),
            var("B", "asap", Some("asap7")),
        ];
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(
            v.sdc_variables_for("sky130"),
            [pair("A", "1"), pair("B", "sky")]
        );
        assert_eq!(
            v.sdc_variables_for("asap7"),
            [pair("A", "1"), pair("B", "asap")]
        );
    }

    #[test]
    fn earl_grey_reads_its_setup_script_and_sdc_with_the_variables_of_its_kit() {
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let ot = m
            .variant
            .iter()
            .find(|v| v.id == "opentitan.earlgrey")
            .unwrap();
        assert_eq!(
            ot.sdc,
            [
                "designs/opentitan/constraints/chip_earlgrey_asic.sdc",
                "designs/opentitan/constraints/ot.sdc_setup.tcl"
            ]
        );
        assert_eq!(
            (ot.sky130_period_ps, ot.asap7_period_ps),
            (Some(10000), Some(10000))
        );
        let names = |kit| -> Vec<String> {
            ot.sdc_variables_for(kit)
                .into_iter()
                .map(|(n, _)| n)
                .collect()
        };
        let common = [
            "synopsys_program_name",
            "IS_CDC_RUN",
            "FOUNDRY_ROOT",
            "spec_constr",
        ];
        let pads = [
            "DRIVING_PAD",
            "DRIVING_PAD_PIN",
            "LOAD_PAD_LIB",
            "LOAD_PAD",
            "LOAD_PAD_PIN",
        ];
        assert_eq!(
            names("sky130"),
            [common.as_slice(), pads.as_slice()].concat()
        );
        // ASAP7 has no stand-in pad cells yet: the reader reports them as undefined.
        assert_eq!(names("asap7"), common);
        // The other variants read no constraint file.
        assert!(
            m.variant
                .iter()
                .filter(|v| v.id != "opentitan.earlgrey")
                .all(|v| v.sdc.is_empty() && v.sdc_variables.is_empty())
        );
    }

    #[test]
    fn chipyard_variants_mark_their_io_pad_cells_as_macros() {
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        for id in [
            "boom.smallv3",
            "gemmini.rocket16x16",
            "saturn.rocketv256d128",
        ] {
            let v = m
                .variant
                .iter()
                .find(|v| v.id == id)
                .unwrap_or_else(|| panic!("missing variant {id}"));
            for cell in ["GenericDigitalInIOCell", "GenericDigitalOutIOCell"] {
                assert!(
                    v.macros.iter().any(|mac| mac.module == cell),
                    "{id} lacks macro entry for {cell}"
                );
            }
        }
    }
}
