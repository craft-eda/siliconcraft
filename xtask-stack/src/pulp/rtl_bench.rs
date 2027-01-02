//! The corpus manifest `bench/corpus/rtl-bench.toml`, generated from the rtl-bench package.
//!
//! The package (`SC_RTL_BENCH`, `nix/rtl-bench.nix`) has a `MANIFEST.toml` with one variant per
//! entry: top, language, the path of the synthesis file list, include directories, defines,
//! macros, clocks and resets, all relative to the package root, and the options of the
//! synthesis view (`single_unit`, `slang_flags`, `frontend_flags`, `parameters`). No other file
//! of the package is read. The manifest holds the path of the file list, never its lines, and no
//! version or hash. The package gives the ASAP7 clock periods; the table
//! `bench/corpus/rtl-bench-periods.toml`, read at build time, gives the others, and a
//! variant without a row has none.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use super::cpu_limits::{self, CpuLimit, OverlayCpuLimit};
use super::filelist::{self, FileList};
use super::kit::Kit;
use super::module_names;
use super::pnr::Flow;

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
    #[serde(default)]
    pub source: Vec<OverlaySource>,
    #[serde(default)]
    pub io_library: Vec<OverlayIoLibrary>,
}

/// The library of library cells that a kit view of the package names but the standard cell
/// library of the kit does not have (the pad cells of the I/O cell package of the kit): the
/// Liberty and LEF files, file names in that package. A run that binds one of `cells` loads the
/// library built from them, as it does for the cells of a `[[replace]]` adapter.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayIoLibrary {
    /// The kit (`sky130` or `asap7`).
    pub kit: String,
    /// The cells the files define.
    pub cells: Vec<String>,
    pub liberty: String,
    pub lef: Vec<String>,
    pub reason: String,
}

/// A source of a variant that the flow reads from a copy of the corpus: the source in the file
/// list (relative to the package root), the SHA-256 of the source the copy was made from, the
/// copy (relative to `bench/corpus`) and why.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlaySource {
    pub variant: String,
    pub source: String,
    pub sha256: String,
    pub with: String,
    pub reason: String,
    /// The top module of the place and route flow, when the copy defines a wrapper that the flow
    /// takes in place of the top of the variant (the ports of the wrapper are the ports of the
    /// chip).
    #[serde(default)]
    pub pnr_top: Option<String>,
}

/// [`OverlaySource`] as the manifest keeps it, under its variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceCopy {
    pub source: String,
    pub sha256: String,
    pub with: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pnr_top: Option<String>,
}

impl From<&OverlaySource> for SourceCopy {
    fn from(r: &OverlaySource) -> Self {
        Self {
            source: r.source.clone(),
            sha256: r.sha256.clone(),
            with: r.with.clone(),
            reason: r.reason.clone(),
            pnr_top: r.pnr_top.clone(),
        }
    }
}

/// A variant that the package does not have: a copy of its base (after the other rows of the
/// overlay) with its own id and description, that runs `design.block` for each name of `blocks`
/// (the RTL name of a definition) right after `elaborate`. Its CPU limits are its own
/// (`[[cpu_limit]]` rows of its id); it has the periods of its own row in the periods file, and
/// none when the base has none. It reads the sources of its base, or the copies of its own
/// `[[source]]` rows when it has any, and uses the macro rows of its base. It has blocks, copies
/// of sources, or both.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayDerived {
    pub id: String,
    pub base: String,
    pub description: String,
    #[serde(default)]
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
    /// The modules of the upstream source that the adapter builds from library cells, as the
    /// module of the upstream source that it is (a macro of the variant or a module the upstream
    /// source defines). The adapter defines every module of that source, so one row stands for
    /// one source file; a module of the source that the row does not name is copied into the
    /// adapter.
    pub modules: Vec<String>,
    /// The upstream source that defines the modules, relative to the package root.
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
    /// package of the kit. A row without it uses cells of the standard cell library of the kit.
    #[serde(default)]
    pub liberty: Option<String>,
    /// The LEF files of those cells, file names in the same package (with `liberty`).
    #[serde(default)]
    pub lef: Vec<String>,
    /// The modules that the adapter declares, without a body, for the cells it instantiates:
    /// each is a black box bound to the library cell of the same name, its ports the pins of
    /// the cell (the frontend binds bus and bidirectional pins of a cell through a module).
    pub cells: Vec<String>,
    /// Why the modules are read from the adapter for this kit.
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
    pub modules: Vec<String>,
    pub upstream: String,
    pub upstream_sha256: String,
    /// The other sources the adapter copies from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<SourceHash>,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liberty: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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

    /// Checks that the adapter replaces its upstream source as a whole: with the defines of the
    /// variant (`defines`, and `SYNTHESIS`, which the frontend defines when the variant does not)
    /// the upstream source defines the modules of the row, and the adapter defines each module of
    /// the upstream source once and each cell of the row once, and no other module. So no module
    /// of the source is lost and none is defined twice.
    ///
    /// # Errors
    /// A source that cannot be read or has an unbalanced conditional, or a difference of the two
    /// sets; the message names the module and the file.
    pub(crate) fn check_modules(
        &self,
        variant: &str,
        defines: &BTreeMap<String, String>,
        pkg: &Path,
        corpus: &Path,
    ) -> Result<()> {
        let mut names: BTreeSet<String> = defines.keys().cloned().collect();
        names.insert("SYNTHESIS".to_owned());
        let read = |p: &Path| -> Result<Vec<String>> {
            let text = std::fs::read_to_string(p)
                .with_context(|| format!("{OVERLAY}: cannot read {}", p.display()))?;
            module_names::defined_modules(&text, &names)
                .map_err(|e| anyhow::anyhow!("{OVERLAY}: {variant}: {}: {e}", p.display()))
        };
        let up = read(&filelist::join_clean(pkg, &self.upstream))?;
        let ad = read(&corpus.join(&self.adapter))?;
        let what = |m: &str| {
            format!(
                "{OVERLAY}: {variant}: the adapter {} for {}",
                self.adapter, m
            )
        };
        for m in &self.modules {
            if !up.contains(m) {
                bail!(
                    "{OVERLAY}: {variant}: {} does not define the module {m} of the row",
                    self.upstream
                );
            }
        }
        for c in &self.cells {
            if up.contains(c) {
                bail!(
                    "{OVERLAY}: {variant}: {} defines the cell {c} of the row as a module",
                    self.upstream
                );
            }
        }
        let want: BTreeSet<&String> = up.iter().chain(&self.cells).collect();
        for m in &want {
            match ad.iter().filter(|a| a == m).count() {
                1 => {}
                0 => bail!(
                    "{} does not define {m}, so it is lost",
                    what(&self.upstream)
                ),
                _ => bail!("{} defines {m} twice", what(&self.upstream)),
            }
        }
        if let Some(extra) = ad.iter().find(|a| !want.contains(a)) {
            bail!(
                "{} defines {extra}, which the source does not define and the row does not list in `cells`",
                what(&self.upstream)
            );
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

/// The options that `read_slang` of the reference flows gets for every variant.
const PACKAGE_ARGS: [&str; 4] = [
    "--compat-mode",
    "--compat=vcs",
    "--allow-use-before-declare",
    "--best-effort-hierarchy",
];

/// The end of the name of a constraint file that is written for the ASAP7 kit.
const KIT_SDC_SUFFIX: &str = ".asap7.sdc";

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
}

/// A Tcl variable of the package that has no value: the kit gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitVariable {
    pub name: String,
    /// What the package says the variable stands for.
    pub source: String,
}

/// A fault of a constraint file that the package records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SdcDefect {
    /// The file, relative to the package root.
    pub file: String,
    /// The line of the command; absent: a fault of the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub reason: String,
}

/// A Tcl variable the flow sets before it reads the constraint files of a variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SdcVariable {
    pub name: String,
    pub value: String,
    /// Where the package says the variable is read; absent for a row of the overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The kit the value is for; absent: every kit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
}

use cpu_limits::KITS as OVERLAY_KITS;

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
        for s in &o.sdc_skip {
            let what = format!("skip of line {} of {} for {}", s.line, s.file, s.variant);
            if s.reason.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no reason");
            }
            if s.line == 0 {
                bail!("rtl-bench-overlay.toml: {what}: lines start at 1");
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
            if !seen.insert((u.variant.as_str(), u.pattern.as_str(), u.kit.as_deref())) {
                bail!("rtl-bench-overlay.toml: {what} is listed twice");
            }
        }
        cpu_limits::check_rows("rtl-bench-overlay.toml", &o.cpu_limit)?;
        for l in &o.io_library {
            let what = format!("I/O library of {:?} for {}", l.cells, l.kit);
            if !OVERLAY_KITS.contains(&l.kit.as_str()) {
                bail!("rtl-bench-overlay.toml: {what}: the kit is not sky130 or asap7");
            }
            if l.cells.is_empty() || l.reason.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no cells or no reason");
            }
            if !plain_name(&l.liberty) || l.lef.is_empty() || !l.lef.iter().all(|n| plain_name(n)) {
                bail!(
                    "rtl-bench-overlay.toml: {what}: the files are plain file names of the package"
                );
            }
        }
        let mut seen = BTreeSet::new();
        let mut sources = BTreeSet::new();
        for r in &o.replace {
            let what = format!(
                "replacement of {} of {} for {}",
                r.modules.join(", "),
                r.variant,
                r.kit
            );
            if !OVERLAY_KITS.contains(&r.kit.as_str()) {
                bail!("rtl-bench-overlay.toml: {what}: the kit is not sky130 or asap7");
            }
            if r.modules.is_empty() || r.modules.iter().any(|m| !plain_name(m)) {
                bail!(
                    "rtl-bench-overlay.toml: {what} has no module or a module that is no plain name"
                );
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
            if r.liberty.is_some() && r.lef.is_empty() {
                bail!("rtl-bench-overlay.toml: {what} lists no LEF file");
            }
            if r.liberty.is_none() && !r.lef.is_empty() {
                bail!(
                    "rtl-bench-overlay.toml: {what} lists LEF files but no Liberty file; the cells of the standard cell library need neither"
                );
            }
            if r.cells.is_empty() {
                bail!("rtl-bench-overlay.toml: {what} lists no cell");
            }
            if !r.cells.iter().all(|c| plain_name(c)) {
                bail!("rtl-bench-overlay.toml: {what}: a cell is not a plain module name");
            }
            if !r.liberty.as_deref().is_none_or(plain_name) || !r.lef.iter().all(|l| plain_name(l))
            {
                bail!(
                    "rtl-bench-overlay.toml: {what}: a Liberty or LEF file is not a plain file name"
                );
            }
            // A source file is replaced as a whole, so a source has one row and a module is in
            // one row.
            if !sources.insert((r.variant.as_str(), r.kit.as_str(), r.upstream.as_str())) {
                bail!("rtl-bench-overlay.toml: {what} is listed twice");
            }
            for m in &r.modules {
                if !seen.insert((r.variant.as_str(), r.kit.as_str(), m.as_str())) {
                    bail!("rtl-bench-overlay.toml: {what} is listed twice");
                }
            }
        }
        let mut seen = BTreeSet::new();
        for r in &o.source {
            let what = format!("copy of {} for {}", r.source, r.variant);
            if r.reason.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no reason");
            }
            if !inside(&r.source) || !plain_name(&r.with) {
                bail!(
                    "rtl-bench-overlay.toml: {what}: the source is not a relative path inside the package or the copy is not a plain file name"
                );
            }
            if r.sha256.len() != 64
                || !r
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                bail!(
                    "rtl-bench-overlay.toml: {what}: the SHA-256 is not 64 lower case hex digits"
                );
            }
            if !seen.insert((r.variant.as_str(), r.source.as_str())) {
                bail!("rtl-bench-overlay.toml: {what} is listed twice");
            }
        }
        for d in &o.derived {
            if d.blocks.is_empty() && !o.source.iter().any(|r| r.variant == d.id) {
                bail!(
                    "rtl-bench-overlay.toml: derived {} has no blocks and no [[source]] row",
                    d.id
                );
            }
        }
        let mut seen = BTreeSet::new();
        for t in &o.tcl {
            let what = format!("Tcl variable {} of {}", t.name, t.variant);
            if t.reason.trim().is_empty() {
                bail!("rtl-bench-overlay.toml: {what} has no reason");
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
        for r in self.source.iter().filter(|r| !self.is_derived(&r.variant)) {
            let i = find(variants, &r.variant)?;
            variants[i].source_copies.push(r.into());
        }
        for r in &self.replace {
            let i = find(variants, &r.variant)?;
            variants[i].replace.push(Replace {
                kit: r.kit.clone(),
                modules: r.modules.clone(),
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
            if !variants[i]
                .sdc_kit_variables
                .iter()
                .any(|k| k.name == t.name)
            {
                bail!(
                    "rtl-bench-overlay.toml: {} does not list {} without a value, so the kit does not give it",
                    t.variant,
                    t.name
                );
            }
            variants[i].sdc_variables.push(SdcVariable {
                name: t.name.clone(),
                value: t.value.clone(),
                source: None,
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
            check_blocks(&d.id, &d.blocks)?;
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
            let own: Vec<SourceCopy> = self
                .source
                .iter()
                .filter(|r| r.variant == d.id)
                .map(Into::into)
                .collect();
            if !own.is_empty() {
                v.source_copies = own;
            }
            v.cpu_limits = self
                .cpu_limit
                .iter()
                .filter(|c| c.variant == d.id)
                .map(Into::into)
                .collect();
            // A derived variant without a row of its own takes the periods of its base and says so.
            v.take_row(&PeriodEntry::none());
            v.clock_ps.clone_from(&base.clock_ps);
            v.sky130_clock_groups.clone_from(&base.sky130_clock_groups);
            // The kits of the row source (`sky130`, `asap7`) go with the base; the others have
            // a row of their own or no period.
            v.period_ps
                .retain(|k, _| SHARED_PERIOD_KITS.contains(&k.as_str()));
            if let Some(p) = periods.period.iter().find(|e| e.variant == d.id) {
                let asap7_row = p.period_ps.contains_key(Kit::ASAP7.id());
                v.period_ps
                    .retain(|k, _| k == Kit::ASAP7.id() && !asap7_row);
                v.period_ps.extend(p.period_ps.clone());
                if asap7_row {
                    v.asap7_period_clock = None;
                }
                v.period_source = Some(p.source.clone());
                v.take_row(p);
            } else if !v.period_ps.is_empty() {
                v.period_source = Some(format!("the period of its base {}", d.base));
            }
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

/// The clock periods of one variant and where the values come from, with the fields of the flows
/// of `bench corpus pnr`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PeriodEntry {
    pub variant: String,
    /// The clock period in ps by kit id.
    #[serde(default)]
    pub period_ps: BTreeMap<String, u64>,
    pub source: String,
    /// The cell count estimate of the variant.
    #[serde(default)]
    pub cells: Option<u64>,
    /// The variant runs place and route.
    #[serde(default)]
    pub pnr: bool,
    /// The smallest period the flow of the sky130 period meets (the search of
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
    /// The source of the period of a kit that has one of its own, by kit id: every kit but
    /// `sky130` and `asap7`, whose periods `source` covers (the package constraint file is for
    /// the RVT kit, so `asap7-mvt` has a period and a source of its own).
    #[serde(default)]
    pub kit_period_source: BTreeMap<String, String>,
    /// The period in ps of each clock of the variant by kit id and clock name, for a variant
    /// whose clocks are not scaled from the first one by published frequencies. The first clock
    /// takes the period of the kit, so its entry is the same value.
    #[serde(default)]
    pub clock_ps: BTreeMap<String, BTreeMap<String, u64>>,
    /// The groups of clocks that are asynchronous to each other on sky130, each a list of clock
    /// names (the generated constraint file has one `set_clock_groups -asynchronous` with a
    /// `-group` for each).
    #[serde(default)]
    pub sky130_clock_groups: Vec<Vec<String>>,
}

impl PeriodEntry {
    /// A row with nothing in it, for a variant that has no row.
    fn none() -> PeriodEntry {
        PeriodEntry {
            variant: String::new(),
            period_ps: BTreeMap::new(),
            source: String::new(),
            cells: None,
            pnr: false,
            sky130_min_ps: None,
            min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            sky130_best_ps: None,
            best_source: None,
            orfs_best_ps: None,
            orfs_best_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            kit_period_source: BTreeMap::new(),
            clock_ps: BTreeMap::new(),
            sky130_clock_groups: Vec::new(),
        }
    }
}

impl Periods {
    /// The table of the repository.
    pub(crate) fn builtin() -> Result<Periods> {
        Periods::parse(PERIODS_TOML)
    }

    /// Parses the table: a period is above 0, a row has at least one period and a source, a
    /// variant is listed once, a time and its source go together, and the relaxed period is at
    /// or above both minima.
    pub(crate) fn parse(text: &str) -> Result<Periods> {
        let p: Periods =
            toml::from_str(text).context("parsing bench/corpus/rtl-bench-periods.toml")?;
        let mut seen = BTreeSet::new();
        for e in &p.period {
            let id = &e.variant;
            if !seen.insert(id.as_str()) {
                bail!("rtl-bench-periods.toml: variant {id} is listed twice");
            }
            if e.period_ps.is_empty() {
                bail!("rtl-bench-periods.toml: variant {id} has no period");
            }
            for (kit, ps) in &e.period_ps {
                Kit::named(kit).with_context(|| format!("rtl-bench-periods.toml: {id}"))?;
                if *ps == 0 {
                    bail!("rtl-bench-periods.toml: variant {id} has period 0 on {kit}");
                }
            }
            for kit in e.clock_ps.keys() {
                if !e.period_ps.contains_key(kit) {
                    bail!(
                        "rtl-bench-periods.toml: variant {id}: clock_ps of {kit}, which has no period_ps"
                    );
                }
            }
            check_kit_sources(id, &e.period_ps, &e.kit_period_source)?;
            if e.source.trim().is_empty() {
                bail!("rtl-bench-periods.toml: variant {id} has no source");
            }
            for (field, ps, src) in [
                ("sky130_min_ps", e.sky130_min_ps, &e.min_source),
                ("orfs_min_ps", e.orfs_min_ps, &e.orfs_min_source),
                ("sky130_best_ps", e.sky130_best_ps, &e.best_source),
                ("orfs_best_ps", e.orfs_best_ps, &e.orfs_best_source),
                ("pnr_relaxed_ps", e.pnr_relaxed_ps, &e.pnr_relaxed_source),
            ] {
                match (ps, src) {
                    (Some(0), _) => bail!("rtl-bench-periods.toml: variant {id}: {field} is 0"),
                    (Some(_), Some(s)) if !s.trim().is_empty() => {}
                    (None, None) => {}
                    _ => bail!(
                        "rtl-bench-periods.toml: variant {id}: {field} and its source go together"
                    ),
                }
            }
            check_relaxed(
                id,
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
pub(crate) fn check_relaxed(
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    /// The variants, in the order of the package.
    pub variant: Vec<Variant>,
}

/// A module kept as a macro: the name pattern and the model file the package names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Macro {
    /// The module: a name, a pattern with `*` and `?`, or `name$*`, which is how a synthesis
    /// frontend names the copies of a module and stands for the module `name` here.
    pub module: String,
    /// The behavioural model or black box file, relative to the package root.
    pub model: String,
}

/// Whether the pattern of a macro names the definition `def`: `name$*` is the definition
/// `name`, `*` is any text and `?` any one character, and any other pattern is a name.
pub(crate) fn module_matches(pattern: &str, def: &str) -> bool {
    fn go(p: &[u8], d: &[u8]) -> bool {
        match p.split_first() {
            None => d.is_empty(),
            Some((b'*', rest)) => (0..=d.len()).any(|i| go(rest, &d[i..])),
            Some((b'?', rest)) => d.split_first().is_some_and(|(_, t)| go(rest, t)),
            Some((c, rest)) => d.split_first().is_some_and(|(x, t)| x == c && go(rest, t)),
        }
    }
    if let Some(name) = pattern.strip_suffix("$*") {
        return name == def;
    }
    go(pattern.as_bytes(), def.as_bytes())
}

/// A clock input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Clock {
    pub name: String,
    /// The port; absent for a virtual clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// A pin (`<instance>/<pin>`) the clock is defined on instead of the port, for a clock that
    /// enters through a pad cell: its core-side pin. The port stays the chip input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// The period in ps that the package gives for the clock, by open PDK (`asap7`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub period_ps: BTreeMap<String, f64>,
    /// The frequencies that the package states for the clock in another process. Only the
    /// first, and its ratio to that of the first clock, is used, to scale a generated constraint
    /// file ([`Variant::period_sdc`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference: Vec<ClockReference>,
}

/// A frequency that the package states for a clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClockReference {
    pub frequency_mhz: f64,
    /// The process the frequency is for.
    pub process: String,
}

/// The view of a variant for one open PDK (`[[variant.kits]]` of the package): files of the
/// synthesis list that the kit reads in place of the upstream file, and the library cells they
/// instantiate. Like a `[[replace]]` row of the overlay it swaps one source of the file list for
/// another file and binds the cells it names as black boxes of the same name; unlike it, the
/// package gives it (so no hash: the package is the version) and the module is no macro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitView {
    /// `sky130` or `asap7`.
    pub kit: String,
    /// Declares the library cells of the kit that the replacements instantiate, as modules
    /// without a body, relative to the package root; read last. Absent when no row has cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells_file: Option<String>,
    #[serde(default)]
    pub replace: Vec<KitReplace>,
}

/// A file of the synthesis list that a kit reads in place of the upstream file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitReplace {
    /// The file of the synthesis list, relative to the package root.
    pub file: String,
    /// The file read in its place, relative to the package root.
    pub with: String,
    /// The library cells the file instantiates, each declared by `cells_file`; none: the file
    /// declares its module itself.
    #[serde(default)]
    pub cells: Vec<String>,
}

/// One variant of the package.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// Target VHDL library (default `"work"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vhdl_library: Option<String>,
    /// The synthesis file list, relative to the package root. Its lines are relative to
    /// `designs/<design>/`.
    pub files: String,
    /// The include directories, relative to the package root.
    pub include_dirs: Vec<String>,
    /// The defines; the value of a macro without one is empty.
    pub defines: BTreeMap<String, String>,
    /// One compilation unit for the whole file list.
    pub single_unit: bool,
    /// The slang options of the variant.
    pub slang_flags: Vec<String>,
    /// The options of a synthesis frontend that slang does not have (`--ignore-assertions`,
    /// `--unroll-limit=N`, ...).
    pub frontend_flags: Vec<String>,
    /// The top-level parameter overrides, the value as `SystemVerilog` text.
    pub parameters: BTreeMap<String, String>,
    pub macros: Vec<Macro>,
    pub clocks: Vec<Clock>,
    pub resets: Vec<String>,
    /// The clock period in ps of the variant by kit id (`sky130`, `asap7`, `asap7-mvt`, ...):
    /// the `period_ps` row of `bench/corpus/rtl-bench-periods.toml`; for `asap7` the
    /// `period_ps` of the first clock in the package where it gives one. The map is keyed by kit
    /// id and not by technology because `asap7-mvt` has its own period (the package constraint
    /// file is for the RVT kit).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub period_ps: BTreeMap<String, u64>,
    /// Where the periods of the periods file come from; present exactly when the file gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_source: Option<String>,
    /// The clock the ASAP7 period is the package's `period_ps` of; present exactly when the
    /// package gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asap7_period_clock: Option<String>,
    /// The constraint files of the package, relative to its root, in the order it lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc: Vec<String>,
    /// The Tcl variables the constraint files read and do not set, with the value the flow sets
    /// before it reads them: those of the package with a value and the rows of
    /// `bench/corpus/rtl-bench-overlay.toml`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc_variables: Vec<SdcVariable>,
    /// The Tcl variables the package lists without a value (a name of the library of a kit);
    /// each has a row in the overlay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc_kit_variables: Vec<KitVariable>,
    /// The faults of the constraint files that the package records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdc_defects: Vec<SdcDefect>,
    /// The commands of the constraint files that the flow leaves out: those at the line of a
    /// defect of the package and the rows of the overlay.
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
    /// The kit views of the package: per open PDK, the files that replace stand-in models of
    /// foundry cells and the cells they instantiate ([`Variant::kit_file_list`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kits: Vec<KitView>,
    /// The cell count estimate of the variant, for the size filter of the sweeps
    /// (`bench/corpus/rtl-bench-periods.toml`). 0: none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cells: u64,
    /// Whether the variant runs place and route (`pnr` of its row of the periods file).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pnr: bool,
    /// The smallest sky130 period our flow meets, in ps (`bench corpus pnr --min-search`), and
    /// its source; both or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky130_min_ps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky130_min_source: Option<String>,
    /// The smallest sky130 period the competitor flow meets, in ps, and its source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orfs_min_ps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orfs_min_source: Option<String>,
    /// The relaxed period of the placed fronts and the start of `--min-search`, in ps, at or
    /// above the minima of both flows, and its source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pnr_relaxed_ps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pnr_relaxed_source: Option<String>,
    /// The source of the period of a kit that has one of its own, by kit id (every kit but
    /// `sky130` and `asap7`, which `period_source` covers).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kit_period_source: BTreeMap<String, String>,
    /// The period in ps of each clock, by kit id and clock name (`clock_ps` of the row).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clock_ps: BTreeMap<String, BTreeMap<String, u64>>,
    /// The groups of clocks that are asynchronous to each other on sky130.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sky130_clock_groups: Vec<Vec<String>>,
    /// The sources the flow reads from a copy of the corpus (`[[source]]` of the overlay).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_copies: Vec<SourceCopy>,
    /// The variant of the package this one reads the sources and the macro rows of
    /// (`[[derived]]` of the overlay). Absent: a variant of the package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The definitions the flow makes blocks (`design.block`) right after `elaborate`, by their
    /// RTL name (`blocks` of a `[[derived]]` row of the overlay).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<String>,
}

/// The kits whose period the `source` of a row of the periods file covers, and whose period a
/// derived variant takes from its base. Every other kit has a source of its own
/// (`kit_period_source`) and no inheritance: its period is for that variant alone.
const SHARED_PERIOD_KITS: [&str; 2] = ["sky130", "asap7"];

/// Checks that each kit outside [`SHARED_PERIOD_KITS`] has a period and a source together, and
/// that no source names a kit without a period or a source that is empty.
fn check_kit_sources(
    id: &str,
    periods: &BTreeMap<String, u64>,
    sources: &BTreeMap<String, String>,
) -> Result<()> {
    for kit in periods.keys() {
        if !SHARED_PERIOD_KITS.contains(&kit.as_str()) && !sources.contains_key(kit) {
            bail!(
                "rtl-bench-periods.toml: variant {id}: period_ps of {kit} and its kit_period_source go together"
            );
        }
    }
    for (kit, src) in sources {
        if !periods.contains_key(kit) || src.trim().is_empty() {
            bail!(
                "rtl-bench-periods.toml: variant {id}: kit_period_source of {kit} has no period or no text"
            );
        }
    }
    Ok(())
}

/// Whether `n` is 0, for the fields that are left out of the manifest then.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature serde calls"
)]
fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Variant {
    /// Sets what the periods file gives a variant of the package to its row `p`, or to nothing
    /// without one. An ASAP7 period of the package (it names its clock) stays.
    fn set_periods(&mut self, p: Option<&PeriodEntry>) {
        let package = match &self.asap7_period_clock {
            Some(_) => self.period_ps.get(Kit::ASAP7.id()).copied(),
            None => None,
        };
        self.period_ps = p.map(|e| e.period_ps.clone()).unwrap_or_default();
        if let Some(ps) = package {
            self.period_ps.insert(Kit::ASAP7.id().to_string(), ps);
        }
        self.period_source = p.map(|e| e.source.clone());
        match p {
            Some(e) => self.take_row(e),
            None => self.take_row(&PeriodEntry::none()),
        }
    }

    /// Takes the fields of the row `e` of the periods file that are for the flows of `bench
    /// corpus pnr`: the size, the placed minima, the relaxed period and the multi-Vt period.
    fn take_row(&mut self, e: &PeriodEntry) {
        self.cells = e.cells.unwrap_or(0);
        self.pnr = e.pnr;
        self.sky130_min_ps = e.sky130_min_ps;
        self.sky130_min_source.clone_from(&e.min_source);
        self.orfs_min_ps = e.orfs_min_ps;
        self.orfs_min_source.clone_from(&e.orfs_min_source);
        self.pnr_relaxed_ps = e.pnr_relaxed_ps;
        self.pnr_relaxed_source.clone_from(&e.pnr_relaxed_source);
        self.kit_period_source.clone_from(&e.kit_period_source);
        self.clock_ps.clone_from(&e.clock_ps);
        self.sky130_clock_groups.clone_from(&e.sky130_clock_groups);
    }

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

    /// The kit view of `kit` (`sky130` or `asap7`), if the package has one.
    pub(crate) fn kit_view(&self, kit: &str) -> Option<&KitView> {
        self.kits.iter().find(|k| k.kit == kit)
    }

    /// The file list of the variant for `kit`: [`Variant::file_list`] with each replaced file
    /// swapped for its `with` in the same place (the swap of the corpus copies,
    /// `filelist::swap_source`) and the `cells_file` last. Without a kit view it is the list of
    /// the package. Also returns the library cells the replacements instantiate, in the order of
    /// the rows, once each.
    ///
    /// # Errors
    /// The list cannot be read, a replaced file is not in it, or a replacement or the cells file
    /// is missing in the package.
    pub(crate) fn kit_file_list(&self, pkg: &Path, kit: &str) -> Result<(FileList, Vec<String>)> {
        let mut list = self.file_list(pkg)?;
        let mut cells: Vec<String> = Vec::new();
        let Some(view) = self.kit_view(kit) else {
            return Ok((list, cells));
        };
        let what = format!("MANIFEST.toml: {} kit {kit}", self.id);
        for r in &view.replace {
            let with = filelist::join_clean(pkg, &r.with);
            if !with.is_file() {
                bail!("{what}: the replacement {} is not in the package", r.with);
            }
            filelist::swap_source(&what, &mut list, &self.id, &r.file, pkg, with)?;
            for c in &r.cells {
                if !cells.contains(c) {
                    cells.push(c.clone());
                }
            }
        }
        match &view.cells_file {
            Some(f) => {
                let p = filelist::join_clean(pkg, f);
                if !p.is_file() {
                    bail!("{what}: the cells file {f} is not in the package");
                }
                list.sources.push(p);
            }
            None if !cells.is_empty() => {
                bail!("{what}: the rows name cells but the kit has no cells_file")
            }
            None => {}
        }
        Ok((list, cells))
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

    /// The top module of the place and route flow: that of a source copy, else the top of the
    /// variant.
    pub(crate) fn pnr_top(&self) -> &str {
        self.source_copies
            .iter()
            .find_map(|c| c.pnr_top.as_deref())
            .unwrap_or(&self.top)
    }

    /// The copies of sources of the overlay as replaced sources of the file list.
    pub(crate) fn source_copy_replaces(&self) -> Vec<filelist::Replace> {
        self.source_copies
            .iter()
            .map(|c| filelist::Replace {
                variant: self.id.clone(),
                source: c.source.clone(),
                sha256: c.sha256.clone(),
                with: c.with.clone(),
                reason: c.reason.clone(),
            })
            .collect()
    }

    /// The options of `read_slang` of the Yosys flows of the reference tools: the options of the
    /// package for every variant (`PACKAGE_ARGS`), the `frontend_flags` of the
    /// variant and the `slang_flags` that the package options do not give. The translate-off
    /// regions are `read_slang`'s own.
    pub(crate) fn read_slang_args(&self) -> Vec<String> {
        let mut out: Vec<String> = PACKAGE_ARGS.iter().map(|a| (*a).to_owned()).collect();
        for f in self.frontend_flags.iter().chain(&self.slang_flags) {
            if !out.contains(f) && !f.starts_with("--translate-off-format") {
                out.push(f.clone());
            }
        }
        out
    }

    /// The constraint file of a variant whose only file is written for one kit (`*.asap7.sdc`):
    /// another kit reads it through `timing::kit_sdc` at the period of the kit, and the period of
    /// the file is the ASAP7 one. None for a variant with no file or with files for no kit.
    pub(crate) fn kit_sdc(&self, pkg: &Path) -> Option<PathBuf> {
        match self.sdc.as_slice() {
            [f] if f.ends_with(KIT_SDC_SUFFIX) => Some(filelist::join_clean(pkg, f)),
            _ => None,
        }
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

    /// The constraint file of a variant whose package lists none: one `create_clock` for each
    /// clock port (times in ns, the unit of an SDC file). The first clock has `period_ps`. A
    /// further clock has the period its row gives (`clock_ps` of the kit, when `kit` is set), else keeps the ratio of the frequencies the package states (the period of the
    /// first times its frequency over the frequency of the clock), rounded to a whole ps. On
    /// sky130 the groups of the row (`sky130_clock_groups`) become one
    /// `set_clock_groups -asynchronous`.
    ///
    /// # Errors
    /// The variant has no clock, or a clock after the first has neither a period in its row nor
    /// a stated frequency.
    pub(crate) fn period_sdc(&self, period_ps: u64, kit: Option<Kit>) -> Result<String> {
        let sky130 = kit == Some(Kit::SKY130);
        let clocks_of = kit.and_then(|k| self.clock_ps.get(k.id()));
        let main = self
            .clocks
            .first()
            .with_context(|| format!("{} has no clock to give a period", self.id))?;
        let mut text = format!(
            "# The clocks of {}: {} ps on {}, the others as their row or the frequencies the package states.\n",
            self.id, period_ps, main.name
        );
        for (i, c) in self.clocks.iter().enumerate() {
            let own = clocks_of.and_then(|m| m.get(&c.name));
            let ps = if i == 0 {
                period_ps
            } else if let Some(ps) = own {
                *ps
            } else {
                let (Some(m), Some(f)) = (main.reference.first(), c.reference.first()) else {
                    bail!(
                        "{}: clock {} has no frequency in the package to scale its period by",
                        self.id,
                        c.name
                    );
                };
                scaled_ps(period_ps, m.frequency_mhz, f.frequency_mhz)
            };
            let ports = match (&c.pin, &c.port) {
                (Some(pin), _) => format!(" [get_pins {{{pin}}}]"),
                (None, Some(p)) => format!(" [get_ports {{{p}}}]"),
                (None, None) => String::new(),
            };
            let _ = writeln!(
                text,
                "create_clock -name {} -period {}.{:03}{ports}",
                c.name,
                ps / 1000,
                ps % 1000,
            );
        }
        if sky130 && !self.sky130_clock_groups.is_empty() {
            let groups: Vec<String> = self
                .sky130_clock_groups
                .iter()
                .map(|g| {
                    let clocks: Vec<String> =
                        g.iter().map(|n| format!("[get_clocks {{{n}}}]")).collect();
                    format!("-group [list {}]", clocks.join(" "))
                })
                .collect();
            let _ = writeln!(text, "set_clock_groups -asynchronous {}", groups.join(" "));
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

/// The clock periods and groups of the row name clocks of the variant, a period is above 0 and
/// a clock is in one group at most.
fn check_clock_rows(v: &Variant) -> Result<()> {
    let known = |n: &str| v.clocks.iter().any(|c| c.name == n);
    for (kit, clocks) in &v.clock_ps {
        for (n, ps) in clocks {
            if !known(n) {
                bail!("variant {}: clock_ps of {kit} names no clock `{n}`", v.id);
            }
            if *ps == 0 {
                bail!("variant {}: the period of clock `{n}` on {kit} is 0", v.id);
            }
        }
    }
    let mut seen = BTreeSet::new();
    for n in v.sky130_clock_groups.iter().flatten() {
        if !known(n) {
            bail!("variant {}: sky130_clock_groups names no clock `{n}`", v.id);
        }
        if !seen.insert(n.as_str()) {
            bail!("variant {}: clock `{n}` is in two clock groups", v.id);
        }
    }
    Ok(())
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
            for (kit, ps) in &v.period_ps {
                Kit::named(kit).with_context(|| format!("variant {}", v.id))?;
                if *ps == 0 {
                    bail!("variant {}: a period is 0 on {kit}", v.id);
                }
                let own = v.kit_period_source.contains_key(kit);
                let from_package = kit == Kit::ASAP7.id() && v.asap7_period_clock.is_some();
                if v.period_source.is_none() && !own && !from_package {
                    bail!("variant {}: periods and period_source go together", v.id);
                }
            }
            check_clock_rows(v)?;
            if (!v.sdc_variables.is_empty() || !v.sdc_kit_variables.is_empty()) && v.sdc.is_empty()
            {
                bail!("variant {}: Tcl variables without constraint files", v.id);
            }
        }
        Ok(m)
    }

    /// The manifest text: a header and the variants.
    pub(crate) fn text(&self) -> Result<String> {
        let body = toml::to_string(self).context("writing the rtl-bench manifest")?;
        Ok(format!(
            "# The variants of the rtl-bench suite (nix/rtl-bench.nix, SC_RTL_BENCH).\n\
             # Generated by `cargo xtask bench corpus manifest` from the package;\n\
             # do not edit. Paths are relative to the package root; the lines of the file list are\n\
             # relative to `designs/<design>/`. Every key is the package's `MANIFEST.toml`, with\n\
             # `sdc` its `constraints` (in its order), `sdc_variables` its `tcl_variables` with a\n\
             # value, `sdc_kit_variables` those without one, `sdc_defects` its `constraint_defects`\n\
             # and `sdc_skips` the commands at a line of one. The\n\
             # periods of the periods file and their source (bench/corpus/rtl-bench-periods.toml),\n\
             # the `sdc_variables` of the kit rows and the other rows of\n\
             # bench/corpus/rtl-bench-overlay.toml are added; none of them is in the package.\n\n{body}"
        ))
    }
}

/// `MANIFEST.toml` of the package. Every key is read or named: a key the corpus does not use
/// (`upstream`, `upstream_commit`, `sim`, `workloads`, `version`, `source_commit`) is accepted and
/// ignored, any other key is an error.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageManifest {
    variant: Vec<PackageVariant>,
    #[serde(default)]
    #[allow(dead_code, reason = "named so that deny_unknown_fields accepts it")]
    version: serde::de::IgnoredAny,
    #[serde(default)]
    #[allow(dead_code, reason = "named so that deny_unknown_fields accepts it")]
    source_commit: serde::de::IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageVariant {
    id: String,
    design: String,
    name: String,
    variant: String,
    description: String,
    licence: String,
    top: String,
    language: String,
    #[serde(default)]
    vhdl_library: Option<String>,
    synthesis_files: String,
    #[serde(default)]
    include_dirs: Vec<String>,
    #[serde(default)]
    defines: BTreeMap<String, String>,
    #[serde(default)]
    parameters: BTreeMap<String, String>,
    #[serde(default)]
    single_unit: bool,
    #[serde(default)]
    slang_flags: Vec<String>,
    #[serde(default)]
    frontend_flags: Vec<String>,
    #[serde(default)]
    macros: Vec<Macro>,
    #[serde(default)]
    kits: Vec<KitView>,
    #[serde(default)]
    clocks: Vec<Clock>,
    #[serde(default)]
    resets: Vec<String>,
    #[serde(default)]
    constraints: Vec<String>,
    #[serde(default)]
    tcl_variables: Vec<PackageTcl>,
    #[serde(default)]
    constraint_defects: Vec<SdcDefect>,
    #[serde(default)]
    #[allow(dead_code, reason = "named so that deny_unknown_fields accepts it")]
    upstream: serde::de::IgnoredAny,
    #[serde(default)]
    #[allow(dead_code, reason = "named so that deny_unknown_fields accepts it")]
    upstream_commit: serde::de::IgnoredAny,
    #[serde(default)]
    #[allow(dead_code, reason = "the simulation view is not read")]
    sim: serde::de::IgnoredAny,
    #[serde(default)]
    #[allow(dead_code, reason = "the workloads are not read")]
    workloads: serde::de::IgnoredAny,
}

/// A `[[variant.tcl_variables]]` of the package.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageTcl {
    name: String,
    /// Absent: a name the kit gives.
    value: Option<String>,
    source: String,
}

/// The period `period_ps` of the first clock scaled by the ratio of the frequencies `first` and
/// `other` (MHz), rounded to a whole ps.
fn scaled_ps(period_ps: u64, first: f64, other: f64) -> u64 {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "periods are far below 2^52 ps and the value is rounded and positive"
    )]
    let ps = (period_ps as f64 * first / other).round() as u64;
    ps
}

/// The variant `id` of the checked-in manifest under `root`.
///
/// # Errors
/// The manifest cannot be read or has no such variant.
pub(crate) fn variant_of(root: &Path, id: &str) -> Result<Variant> {
    let manifest = crate::pulp::set::MANIFEST;
    let m = Manifest::parse(&super::host::read(&root.join(manifest))?)?;
    m.variant
        .into_iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{id} is not in {manifest}"))
}

/// The checked-in manifest under `root`, after a check that it is what the package at `pkg` gives.
///
/// # Errors
/// The manifest cannot be read or differs from the package.
pub(crate) fn checked_manifest(root: &Path, pkg: &Path) -> Result<Manifest> {
    let manifest = super::set::MANIFEST;
    let m = Manifest::parse(&super::host::read(&root.join(manifest))?)?;
    if generate(pkg)? != m {
        bail!("{manifest} differs from the package; run `cargo xtask bench corpus manifest`");
    }
    Ok(m)
}

/// The manifest of the package at `pkg`.
pub(crate) fn generate(pkg: &Path) -> Result<Manifest> {
    let m = generate_with(pkg, &Periods::builtin()?, &Overlay::builtin()?)?;
    super::sdc_overlay::check_variants(
        &super::sdc_overlay::overlays()?,
        &m.variant.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
    )?;
    super::rtl_macros::RtlMacroData::builtin()?.check_against(&m)?;
    Ok(m)
}

/// The constraint lines that the flows skip because the package names a defect at them.
fn defect_skips(defects: &[SdcDefect]) -> Vec<SdcSkip> {
    defects
        .iter()
        .filter_map(|d| {
            Some(SdcSkip {
                file: d.file.clone(),
                line: d.line?,
                reason: d.reason.clone(),
            })
        })
        .collect()
}

/// The variant `v` of the package at `pkg` as the manifest keeps it.
fn variant_of_package(v: PackageVariant, periods: &Periods) -> Result<Variant> {
    if v.id != format!("{}.{}", v.design, v.variant) {
        bail!(
            "variant id {} is not `design.variant` of {} and {}",
            v.id,
            v.design,
            v.variant
        );
    }
    let clocks = v.clocks;
    let p = periods.period.iter().find(|e| e.variant == v.id);
    let package_period = match clocks
        .first()
        .and_then(|c| Some((c, c.period_ps.get("asap7")?)))
    {
        Some((c, ps)) => Some((c.name.clone(), whole_ps(&v.id, &c.name, *ps)?)),
        None => None,
    };
    if package_period.is_some() && p.is_some_and(|e| e.period_ps.contains_key(Kit::ASAP7.id())) {
        bail!(
            "rtl-bench-periods.toml: {} has an ASAP7 period, which the package gives too",
            v.id
        );
    }
    let mut sdc_variables = Vec::new();
    let mut sdc_kit_variables = Vec::new();
    for t in v.tcl_variables {
        match t.value {
            Some(value) => sdc_variables.push(SdcVariable {
                name: t.name,
                value,
                source: Some(t.source),
                kit: None,
            }),
            None => sdc_kit_variables.push(KitVariable {
                name: t.name,
                source: t.source,
            }),
        }
    }
    for d in &v.constraint_defects {
        if !v.constraints.contains(&d.file) {
            bail!(
                "{}: the constraint defect names {}, which is no constraint file of the variant",
                v.id,
                d.file
            );
        }
    }
    let mut out = Variant {
        id: v.id,
        design: v.design,
        name: v.name,
        description: v.description,
        licence: v.licence,
        top: v.top,
        language: v.language,
        vhdl_library: v.vhdl_library,
        files: v.synthesis_files,
        include_dirs: v.include_dirs,
        defines: v.defines,
        single_unit: v.single_unit,
        slang_flags: v.slang_flags,
        frontend_flags: v.frontend_flags,
        parameters: v.parameters,
        macros: v.macros,
        kits: v.kits,
        clocks,
        resets: v.resets,
        period_ps: package_period
            .as_ref()
            .map(|(_, ps)| (Kit::ASAP7.id().to_string(), *ps))
            .into_iter()
            .collect(),
        asap7_period_clock: package_period.map(|(c, _)| c),
        sdc: v.constraints,
        sdc_variables,
        sdc_kit_variables,
        sdc_skips: defect_skips(&v.constraint_defects),
        sdc_defects: v.constraint_defects,
        sdc_unresolved: Vec::new(),
        ..Variant::default()
    };
    out.set_periods(p);
    Ok(out)
}

/// The manifest of the package at `pkg` with the given periods and overlay.
pub(crate) fn generate_with(pkg: &Path, periods: &Periods, overlay: &Overlay) -> Result<Manifest> {
    let text = super::host::read(&pkg.join("MANIFEST.toml"))?;
    let pm: PackageManifest = toml::from_str(&text).context("parsing MANIFEST.toml")?;
    let mut variants = pm
        .variant
        .into_iter()
        .map(|v| variant_of_package(v, periods))
        .collect::<Result<Vec<_>>>()?;
    overlay.apply(&mut variants)?;
    overlay.derive(&mut variants, periods)?;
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

/// A period of the package in whole ps.
fn whole_ps(id: &str, clock: &str, ps: f64) -> Result<u64> {
    if !(ps.is_finite() && ps > 0.0 && ps.fract() == 0.0 && ps < 1e15) {
        bail!("{id}: the period {ps} of clock {clock} is not a whole number of ps above 0");
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked above"
    )]
    Ok(ps as u64)
}

/// The options of a variant as knobs of our frontend: its `slang_flags` and its
/// `frontend_flags`. Only options we know are accepted, so a new option of the package is never
/// skipped silently. `--timescale` is accepted and gives no knob: time has no meaning for
/// synthesis, and the frontend always gives slang a default time scale, which only meets the rule
/// that all design elements have one once one has.
///
/// # Errors
/// An option has no meaning for our frontend yet, or its value is not valid.
pub(crate) fn knobs(
    slang_flags: &[String],
    frontend_flags: &[String],
) -> Result<Vec<(String, craft_api::knob::KnobValue)>> {
    use craft_api::knob::KnobValue;
    let mut out: Vec<(String, KnobValue)> = Vec::new();
    let mut set = |name: &str, v: KnobValue| {
        out.retain(|(n, _)| n != name);
        out.push((name.to_owned(), v));
    };
    let formats = &craft_frontend::exchange::bundle::TRANSLATE_OFF_FORMATS;
    let mut i = 0;
    while i < slang_flags.len() {
        let f = slang_flags[i].as_str();
        // An option that takes a value as the next word.
        let mut value = |what: &str| -> Result<&str> {
            i += 1;
            slang_flags
                .get(i)
                .map(String::as_str)
                .with_context(|| format!("slang option `{what}` of the package has no value"))
        };
        if f.starts_with("--timescale=") {
            // Ignored, see above.
        } else if f == "--timescale" {
            value(f)?;
        } else if let Some(c) = f.strip_prefix("--compat=") {
            if c != "vcs" {
                bail!("slang compatibility mode `{c}` has no meaning for our frontend yet");
            }
            set("frontend.compat", KnobValue::Str(c.to_owned()));
        } else if f == "--allow-use-before-declare" {
            set("frontend.allow_use_before_declare", KnobValue::Bool(true));
        } else if f == "--translate-off-format" || f.starts_with("--translate-off-format=") {
            let spec = match f.strip_prefix("--translate-off-format=") {
                Some(spec) => spec,
                None => value(f)?,
            };
            if !formats.contains(&spec) {
                bail!("slang translate-off format `{spec}` is not in TRANSLATE_OFF_FORMATS");
            }
        } else if f == "--allow-toplevel-iface-ports" {
            // Accepted: top-level interface ports are allowed by slang when elaborating a
            // named top module with modport-qualified interface ports (as in caliptra_top).
        } else if f.starts_with("-Wno-") {
            // Warning suppression: warnings never fail elaboration in our frontend.
        } else {
            bail!("slang option `{f}` of the package has no meaning for our frontend yet");
        }
        i += 1;
    }
    for f in frontend_flags {
        match f.as_str() {
            // Already the behaviour of the frontend: assertions, initial procedures and delays
            // are ignored, each with the note RTL0301 (an event or repeat control inside an
            // assignment stays an error, because ignoring it would change the behaviour).
            "--ignore-assertions" | "--ignore-initial" | "--ignore-timing" => {}
            other => {
                let Some(n) = other.strip_prefix("--unroll-limit=") else {
                    bail!(
                        "frontend option `{other}` of the package has no meaning for our frontend yet"
                    );
                };
                let n = n.parse::<i64>().with_context(|| {
                    format!("frontend option `{other}`: `{n}` is not an integer")
                })?;
                set("frontend.unroll_limit", KnobValue::Int(n));
            }
        }
    }
    Ok(out)
}

impl Variant {
    /// The options of the variant as knobs of our frontend ([`knobs`]).
    ///
    /// # Errors
    /// An option has no meaning for our frontend yet.
    pub(crate) fn knobs(&self) -> Result<Vec<(String, craft_api::knob::KnobValue)>> {
        let mut k = knobs(&self.slang_flags, &self.frontend_flags)?;
        // The package defines `SYNTHESIS` itself where it needs it (with its value), so the
        // frontend does not define it a second time.
        if self.defines.contains_key("SYNTHESIS") {
            k.push((
                "frontend.synthesis_define".to_owned(),
                craft_api::knob::KnobValue::Bool(false),
            ));
        }
        Ok(k)
    }
}

/// Writes the manifest of `pkg`, or with `check` compares it with the file and fails on a
/// difference.
pub(crate) fn run(root: &Path, pkg: &Path, check: bool) -> Result<()> {
    let text = generate(pkg)?.text()?;
    Manifest::parse(&text)?;
    write_or_check(root, crate::pulp::set::MANIFEST, &text, check)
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

    /// The period of `kit` in `period_ps`, if the variant has one.
    pub(crate) fn period_of(&self, kit: Kit) -> Option<u64> {
        self.period_ps.get(kit.id()).copied()
    }

    /// The clock period in ps the flow of `kit` runs at, and where it comes from. `over` is the
    /// period of `--period-ps` (a measurement, say so where it is used).
    ///
    /// Else the entry of `kit` in `period_ps`. A kit with no entry is an error naming the
    /// variant and the kit, never another kit's period (the package constraint file is for the
    /// RVT kit, so `asap7-mvt` never takes the `asap7` period), with one exception: ASAP7 is
    /// `None`, because its constraint file carries the clock period and the package gives
    /// a period only where a source publishes one. The source is that of the kit
    /// (`kit_period_source`), else the row source (`period_source`), else for ASAP7 the clock
    /// of the package.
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
        let Some(&ps) = self.period_ps.get(kit.id()) else {
            if kit == Kit::ASAP7 {
                return Ok(None);
            }
            bail!(
                "{} has no period_ps for kit {} in bench/corpus/rtl-bench-periods.toml (a period is never taken from another kit; measure with --period-ps)",
                self.id,
                kit.id()
            );
        };
        if kit == Kit::ASAP7 {
            let source = match &self.asap7_period_clock {
                Some(c) => format!("MANIFEST.toml of the package, period_ps.asap7 of clock {c}"),
                None => self.period_source.clone().unwrap_or_default(),
            };
            return Ok(Some(Period {
                ps,
                source,
                in_sdc: false,
            }));
        }
        let source = self
            .kit_period_source
            .get(kit.id())
            .or(self.period_source.as_ref())
            .with_context(|| {
                format!("{}: the period of kit {} has no source", self.id, kit.id())
            })?;
        Ok(Some(Period {
            ps,
            source: source.clone(),
            in_sdc: true,
        }))
    }
}

impl Variant {
    /// The relaxed period of the placed fronts and the start of `--min-search`, with its source.
    /// Never the sky130 period, which is the relaxed period of the synthesis benches.
    ///
    /// # Errors
    /// The variant has no `pnr_relaxed_ps`, or another kit than sky130.
    pub(crate) fn pnr_relaxed(&self, kit: Kit) -> Result<Period> {
        if kit != Kit::SKY130 {
            bail!("{}: pnr_relaxed_ps is a sky130 period", self.id);
        }
        match (self.pnr_relaxed_ps, &self.pnr_relaxed_source) {
            (Some(ps), Some(source)) => Ok(Period {
                ps,
                source: source.clone(),
                in_sdc: true,
            }),
            _ => bail!(
                "{} has no pnr_relaxed_ps in bench/corpus/rtl-bench-periods.toml; a placed front or search starts from it",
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
    if kit != Kit::SKY130 {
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
            "{} has no {field} in bench/corpus/rtl-bench-periods.toml; run `{how}` first",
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

/// Checks the `blocks` of variant `id`.
///
/// # Errors
/// More than `MAX_BLOCKS` names, an empty name or a name twice.
pub(crate) fn check_blocks(id: &str, blocks: &[String]) -> Result<()> {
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

/// Writes `text` to the manifest `rel` under `root`, or with `check` fails when the file is not
/// `text`. Shared by the manifests of the corpora.
pub(crate) fn write_or_check(root: &Path, rel: &str, text: &str, check: bool) -> Result<()> {
    let path = root.join(rel);
    if check {
        let have = super::host::read(&path)?;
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

    #[test]
    fn cells_parse_with_k_and_m() {
        assert_eq!(parse_cells("20k").unwrap(), 20_000);
        assert_eq!(parse_cells("1M").unwrap(), 1_000_000);
        assert_eq!(parse_cells("100M").unwrap(), 100_000_000);
        assert!(parse_cells("1G").is_err());
        assert!(parse_cells("").is_err());
    }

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
        let p = v.period_ps(Kit::SKY130, None).unwrap().unwrap();
        let (ps, source) = (p.ps, p.source);
        assert_eq!(ps, 43000);
        assert!(source.contains("snitch_cluster.occamy"), "{source}");
        let sdc = v.period_sdc(ps, None).unwrap();
        println!("{sdc}");
        assert!(sdc.contains("create_clock -name clk_i -period 43.000 [get_ports {clk_i}]"));
        assert!(
            sdc.contains(
                "create_clock -name clk_periph_i -period 143.333 [get_ports {clk_periph_i}]"
            ),
            "{sdc}"
        );
        assert_eq!(v.period_ps(Kit::ASAP7, None).unwrap().unwrap().ps, 2000);
    }

    #[test]
    fn a_period_gives_every_clock_one_create_clock_in_the_ratio_of_the_package() {
        let mut v = variant("a.v");
        let clock = |n: &str, mhz: Option<f64>| Clock {
            name: n.into(),
            port: Some(format!("{n}_p")),
            pin: None,
            period_ps: BTreeMap::new(),
            reference: mhz
                .map(|f| ClockReference {
                    frequency_mhz: f,
                    process: "P".into(),
                })
                .into_iter()
                .collect(),
        };
        v.clocks = vec![
            clock("clk_i", Some(1000.0)),
            clock("clk_periph_i", Some(300.0)),
        ];
        let text = v.period_sdc(43000, None).unwrap();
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
        v.clocks[1].reference.clear();
        let e = format!("{:#}", v.period_sdc(43000, None).unwrap_err());
        assert!(
            e.contains("a.v: clock clk_periph_i has no frequency in the package"),
            "{e}"
        );
        v.clocks.clear();
        assert!(v.period_sdc(1, None).is_err());
    }

    fn variant(id: &str) -> Variant {
        let (design, _) = id.split_once('.').unwrap();
        Variant {
            clock_ps: BTreeMap::new(),
            sky130_clock_groups: Vec::new(),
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
            frontend_flags: Vec::new(),
            parameters: BTreeMap::new(),
            macros: vec![Macro {
                module: "m".into(),
                model: "designs/a/src/m.sv".into(),
            }],
            clocks: vec![Clock {
                reference: Vec::new(),
                name: "clk".into(),
                port: Some("clk_i".into()),
                pin: None,
                period_ps: BTreeMap::new(),
            }],
            resets: vec!["rst_ni".into()],
            period_ps: BTreeMap::new(),
            period_source: None,
            asap7_period_clock: None,
            sdc: Vec::new(),
            sdc_variables: Vec::new(),
            sdc_kit_variables: Vec::new(),
            sdc_defects: Vec::new(),
            sdc_skips: Vec::new(),
            sdc_unresolved: Vec::new(),
            cpu_limits: Vec::new(),
            replace: Vec::new(),
            kits: Vec::new(),
            cells: 0,
            pnr: false,
            sky130_min_ps: None,
            sky130_min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            kit_period_source: BTreeMap::new(),
            source_copies: Vec::new(),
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
        bad.period_ps.insert("sky130".into(), 1000);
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
        bad.period_ps.insert("sky130".into(), 0);
        let e = Manifest::parse(&Manifest { variant: vec![bad] }.text().unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "variant a.v: a period is 0 on sky130");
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

    /// A package folder with a file list of two sources and the files of a kit view.
    fn kit_package(tag: &str) -> (PathBuf, Variant) {
        let dir = std::env::temp_dir().join(format!("rtlb-kit-{tag}-{}", std::process::id()));
        let mut v = variant("a.v");
        let write = |rel: &str, text: &str| {
            let f = dir.join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        };
        write(&v.files, "src/x.sv\nsrc/cg.v\nsrc/z.sv\n");
        write("designs/a/kits/sky130/cg.v", "module cg; endmodule\n");
        write(
            "designs/a/kits/sky130/cells.v",
            "module cell_a; endmodule\n",
        );
        v.kits = vec![KitView {
            kit: "sky130".into(),
            cells_file: Some("designs/a/kits/sky130/cells.v".into()),
            replace: vec![KitReplace {
                file: "designs/a/src/cg.v".into(),
                with: "designs/a/kits/sky130/cg.v".into(),
                cells: vec!["cell_a".into()],
            }],
        }];
        (dir, v)
    }

    #[test]
    fn a_kit_view_swaps_its_files_in_place_and_reads_the_cells_file_last() {
        let (dir, v) = kit_package("swap");
        let (l, cells) = v.kit_file_list(&dir, "sky130").unwrap();
        let (base, none) = v.kit_file_list(&dir, "asap7").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            l.sources,
            [
                dir.join("designs/a/src/x.sv"),
                dir.join("designs/a/kits/sky130/cg.v"),
                dir.join("designs/a/src/z.sv"),
                dir.join("designs/a/kits/sky130/cells.v"),
            ]
        );
        assert_eq!(cells, ["cell_a"]);
        // Another kit has no view: the list of the package.
        assert_eq!(base.sources.len(), 3);
        assert_eq!(base.sources[1], dir.join("designs/a/src/cg.v"));
        assert_eq!(none, Vec::<String>::new());
    }

    #[test]
    fn a_kit_view_with_a_missing_file_or_an_unlisted_source_is_an_error() {
        let (dir, mut v) = kit_package("bad");
        v.kits[0].replace[0].file = "designs/a/src/other.v".into();
        let e = v.kit_file_list(&dir, "sky130").unwrap_err().to_string();
        assert!(
            e.contains("the file list has no designs/a/src/other.v"),
            "{e}"
        );
        v.kits[0].replace[0].file = "designs/a/src/cg.v".into();
        v.kits[0].replace[0].with = "designs/a/kits/sky130/none.v".into();
        let e = v.kit_file_list(&dir, "sky130").unwrap_err().to_string();
        assert!(
            e.contains("the replacement designs/a/kits/sky130/none.v is not in the package"),
            "{e}"
        );
        v.kits[0].replace[0].with = "designs/a/kits/sky130/cg.v".into();
        v.kits[0].cells_file = None;
        let e = v.kit_file_list(&dir, "sky130").unwrap_err().to_string();
        assert!(e.contains("no cells_file"), "{e}");
        // A row without cells needs no cells file.
        v.kits[0].replace[0].cells.clear();
        let (l, cells) = v.kit_file_list(&dir, "sky130").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(l.sources.len(), 3);
        assert_eq!(cells, Vec::<String>::new());
    }

    #[test]
    fn the_job_binds_the_cells_of_a_kit_view_as_black_boxes_of_the_same_name() {
        let mut boxes = Vec::new();
        super::super::rtl_job::bind_cells(&mut boxes, &["c1".to_owned(), "c2".to_owned()]);
        assert_eq!(boxes.len(), 2);
        assert_eq!(boxes[1]["module"], "c2");
        assert_eq!(boxes[1]["cell"], "c2");
    }

    #[test]
    fn a_clock_with_a_pin_is_defined_on_the_pin_and_the_port_gets_no_clock() {
        let mut v = variant("a.v");
        v.clocks[0].pin = Some("iocell_clk/i".into());
        let text = v.period_sdc(10000, Some(Kit::SKY130)).unwrap();
        assert!(
            text.contains("create_clock -name clk_i -period 10.000 [get_pins {iocell_clk/i}]\n")
                || text
                    .contains("create_clock -name clk -period 10.000 [get_pins {iocell_clk/i}]\n"),
            "{text}"
        );
        assert!(!text.contains("get_ports"), "{text}");
    }

    #[test]
    fn the_package_kit_views_and_clock_pins_are_read_and_survive_the_manifest_text() {
        let text = MINI
            .replacen(
                "[[variant.clocks]]",
                "[[variant.kits]]\nkit = \"sky130\"\ncells_file = \"k/cells.v\"\n\n[[variant.kits.replace]]\nfile = \"f.v\"\nwith = \"k/f.v\"\ncells = [\"c\"]\n\n[[variant.clocks]]",
                1,
            )
            .replacen("port = \"clk_i\"", "port = \"clk_i\"\npin = \"u/i\"", 1);
        let m = mini(&text).unwrap();
        let v = &m.variant[0];
        assert_eq!(v.kits[0].replace[0].cells, ["c"]);
        assert_eq!(v.kits[0].cells_file.as_deref(), Some("k/cells.v"));
        assert_eq!(v.clocks[0].pin.as_deref(), Some("u/i"));
        assert_eq!(Manifest::parse(&m.text().unwrap()).unwrap(), m);
        // The field `replaces_macros` of an older package is no key of the reader.
        let old = text.replace(
            "cells = [\"c\"]",
            "cells = [\"c\"]\nreplaces_macros = [\"m\"]",
        );
        assert!(
            format!("{:#}", mini(&old).unwrap_err()).contains("unknown field `replaces_macros`")
        );
    }

    #[test]
    fn an_io_library_row_is_checked_and_the_pad_cell_of_the_chipyard_kit_views_has_one() {
        const ROW: &str = "[[io_library]]\nkit = \"sky130\"\ncells = [\"c\"]\nliberty = \"c.lib\"\nlef = [\"c.lef\"]\nreason = \"r\"\n";
        Overlay::parse(ROW).unwrap();
        for (from, to, why) in [
            ("sky130", "gf180", "the kit is not sky130 or asap7"),
            ("reason = \"r\"", "reason = \" \"", "no cells or no reason"),
            ("cells = [\"c\"]", "cells = []", "no cells or no reason"),
            ("c.lib", "../c.lib", "plain file names"),
            ("[\"c.lef\"]", "[]", "plain file names"),
        ] {
            let e = Overlay::parse(&ROW.replace(from, to))
                .unwrap_err()
                .to_string();
            assert!(e.contains(why), "{e}");
        }
        let o = Overlay::builtin().unwrap();
        assert!(
            o.io_library
                .iter()
                .any(|l| l.kit == "sky130" && l.cells == ["sky130_ef_io__gpiov2_pad_wrapped"])
        );
    }

    #[test]
    fn the_periods_table_is_checked() {
        let t = "[[period]]\nvariant = \"a.v\"\nperiod_ps = { sky130 = 8000 }\nsource = \"s\"\n";
        assert_eq!(Periods::parse(t).unwrap().period.len(), 1);
        assert_eq!(Periods::parse("# empty\n").unwrap().period.len(), 0);
        let msg = |t: &str| Periods::parse(t).unwrap_err().to_string();
        assert_eq!(
            msg(&format!("{t}{t}")),
            "rtl-bench-periods.toml: variant a.v is listed twice"
        );
        assert_eq!(
            msg(&t.replace("8000", "0")),
            "rtl-bench-periods.toml: variant a.v has period 0 on sky130"
        );
        assert_eq!(
            msg(&t.replace("period_ps = { sky130 = 8000 }\n", "")),
            "rtl-bench-periods.toml: variant a.v has no period"
        );
        assert_eq!(
            msg(&t.replace("\"s\"", "\" \"")),
            "rtl-bench-periods.toml: variant a.v has no source"
        );
        assert!(Periods::parse(&t.replace("source", "src")).is_err());
        // A time of the placed flows goes with its source, and the relaxed period is not below a
        // minimum.
        assert_eq!(
            msg(&format!("{t}sky130_min_ps = 7000\n")),
            "rtl-bench-periods.toml: variant a.v: sky130_min_ps and its source go together"
        );
        let relaxed = format!(
            "{t}sky130_min_ps = 7000\nmin_source = \"m\"\npnr_relaxed_ps = 6000\npnr_relaxed_source = \"r\"\n"
        );
        assert_eq!(
            msg(&relaxed),
            "variant a.v: pnr_relaxed_ps 6000 is below sky130_min_ps 7000"
        );
        let ok =
            format!("{t}cells = 20000\npnr = true\nsky130_min_ps = 7000\nmin_source = \"m\"\n");
        let e = &Periods::parse(&ok).unwrap().period[0];
        let mut v = variant("a.v");
        v.take_row(e);
        assert_eq!(
            (
                v.cells,
                v.pnr,
                v.sky130_min_ps,
                v.sky130_min_source.as_deref()
            ),
            (20000, true, Some(7000), Some("m"))
        );
        assert!(Periods::builtin().is_ok());
    }

    #[test]
    fn the_overlay_has_no_row_for_what_the_package_has() {
        for kind in ["define", "macro"] {
            let e = Overlay::parse(&format!("[[{kind}]]\nvariant = \"a.v\"\n")).unwrap_err();
            assert!(
                format!("{e:#}").contains(&format!("unknown field `{kind}`")),
                "{e:#}"
            );
        }
        assert!(Overlay::parse("[[sdc_skip]]\nvariant = \"a.v\"\nredundant_in = \"x\"\n").is_err());
        assert!(Overlay::builtin().is_ok());
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_timescale_flag_is_ignored_and_unknown_flags_are_errors() {
        // No knob: the time scale is a fixed setting of the request.
        assert_eq!(knobs(&strings(&["--timescale=1ns/1ps"]), &[]).unwrap(), []);
        assert_eq!(
            knobs(&strings(&["--timescale", "1ns/1ps"]), &[]).unwrap(),
            []
        );
        assert_eq!(knobs(&[], &[]).unwrap(), []);
        let e = knobs(&strings(&["--foo"]), &[]).unwrap_err().to_string();
        assert_eq!(
            e,
            "slang option `--foo` of the package has no meaning for our frontend yet"
        );
        let e = knobs(&strings(&["--timescale"]), &[])
            .unwrap_err()
            .to_string();
        assert_eq!(e, "slang option `--timescale` of the package has no value");
        let e = knobs(&strings(&["--compat=all"]), &[])
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "slang compatibility mode `all` has no meaning for our frontend yet"
        );
    }

    #[test]
    fn the_flags_of_the_package_become_knobs_in_the_order_of_the_manifest() {
        use craft_api::knob::KnobValue::{Bool, Int, Str};
        let slang = strings(&[
            "--compat=vcs",
            "--allow-use-before-declare",
            "--translate-off-format=synopsys,translate_off,translate_on",
            "--translate-off-format",
            "pragma,translate_off,translate_on",
            "-Wno-index-oob",
        ]);
        let front = strings(&[
            "--ignore-assertions",
            "--ignore-initial",
            "--unroll-limit=100000",
        ]);
        assert_eq!(
            knobs(&slang, &front).unwrap(),
            [
                ("frontend.compat".to_owned(), Str("vcs".into())),
                ("frontend.allow_use_before_declare".to_owned(), Bool(true)),
                ("frontend.unroll_limit".to_owned(), Int(100_000)),
            ]
        );
        let e = knobs(&[], &strings(&["--unroll-limit=many"])).unwrap_err();
        assert!(
            format!("{e:#}").contains("`many` is not an integer"),
            "{e:#}"
        );
        let e = knobs(&[], &strings(&["--frobnicate"]))
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "frontend option `--frobnicate` of the package has no meaning for our frontend yet"
        );
        let e = knobs(&strings(&["--translate-off-format=nope,a,b"]), &[])
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "slang translate-off format `nope,a,b` is not in TRANSLATE_OFF_FORMATS"
        );
    }

    #[test]
    fn a_package_define_of_synthesis_replaces_the_one_of_the_frontend() {
        let mut v = variant("a.v");
        let off = (
            "frontend.synthesis_define".to_owned(),
            craft_api::knob::KnobValue::Bool(false),
        );
        assert!(v.knobs().unwrap().contains(&off));
        v.defines.remove("SYNTHESIS");
        assert!(!v.knobs().unwrap().contains(&off));
    }

    #[test]
    fn a_macro_pattern_names_the_definitions_it_matches() {
        assert!(module_matches("tc_sram_blackbox$*", "tc_sram_blackbox"));
        assert!(!module_matches("tc_sram_blackbox$*", "tc_sram_blackbox_2"));
        assert!(module_matches("RAMDP_*", "RAMDP_8X66_GL_M1_E2"));
        assert!(!module_matches("RAMDP_*", "RAMPDP_8X66"));
        assert!(module_matches("a?c", "abc"));
        assert!(!module_matches("a?c", "ac"));
        assert!(module_matches("cc_dir_ext", "cc_dir_ext"));
        assert!(!module_matches("cc_dir_ext", "cc_dir_ext2"));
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
                "ara.default",
                "blackparrot.unicore",
                "boom.smallv3",
                "bsg-manycore.pod_1x1_4x2y",
                "bsg-manycore.pod_1x1",
                "caliptra.core",
                "cheshire.default",
                "cv32e40p.default",
                "cva6.default",
                "cvfpu.fp32_fma",
                "cvfpu.full",
                "gemmini.rocket16x16",
                "ibex.minimal",
                "ibex.full",
                "ita.default",
                "mempool.minpool",
                "mempool.mempool",
                "mempool.terapool",
                "microwatt.core",
                "naxriscv.rv64",
                "neorv32.default",
                "nvdla.top",
                "occamy.full",
                "occamy.q2c2",
                "opentitan.earlgrey",
                "opope.default",
                "pulp_c910.default",
                "redmule.default",
                "saturn.rocketv256d128",
                "serial_link.default",
                "snitch_cluster.minimal",
                "snitch_cluster.default",
                "snitch_cluster.default_latch",
                "snitch_cluster.occamy",
                "spatz.default",
                "spi_host.default",
                "taxi.eth_phy_10g",
                "taxi.kc705_gmii",
                "vortex.default",
                "wally.rv64gc",
                "xiangshan.minimal",
                "occamy.q2c2_blocks",
                "occamy.full_blocks",
                "mempool.minpool_blocks",
                "snitch_cluster.default_blocks",
                "cva6.narrow",
            ]
        );
        let narrow = m.variant.iter().find(|v| v.id == "cva6.narrow").unwrap();
        assert_eq!(narrow.base.as_deref(), Some("cva6.default"));
        assert_eq!(narrow.blocks, Vec::<String>::new());
        assert_eq!(narrow.source_copies[0].with, "cva6-narrow-tc_sram_stubs.sv");
        assert_eq!(narrow.period_of(Kit::SKY130), Some(23_000));
        assert_eq!(narrow.period_of(Kit::ASAP7), Some(1000));
        assert!(narrow.pnr && narrow.cells > 0);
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

    /// `m` with the overlay and the periods applied again to its package variants.
    fn with_tables_applied_again(m: &Manifest, overlay: &Overlay, periods: &Periods) -> Manifest {
        let mut variant: Vec<Variant> = m
            .variant
            .iter()
            .filter(|v| v.base.is_none())
            .cloned()
            .collect();
        for v in &mut variant {
            // A variable of the package has its source, one of the overlay has none.
            v.sdc_variables.retain(|t| t.source.is_some());
            v.sdc_skips = defect_skips(&v.sdc_defects);
            v.sdc_unresolved.clear();
            v.cpu_limits.clear();
            v.source_copies.clear();
            v.replace.clear();
            v.set_periods(periods.period.iter().find(|e| e.variant == v.id));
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
                "bench/corpus/rtl-bench.toml is stale; run `cargo xtask bench corpus manifest`"
            );
        }
        assert_eq!(m, again, "bench/corpus/rtl-bench.toml is stale");

        // A table that changes alone is seen: a row less, another value, another period.
        let row = overlay.cpu_limit.pop().unwrap();
        assert_ne!(m, with_tables_applied_again(&m, &overlay, &periods));
        overlay.cpu_limit.push(row);
        overlay.tcl[0].value.push('x');
        assert_ne!(m, with_tables_applied_again(&m, &overlay, &periods));
        overlay.tcl[0].value.pop();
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
        let kit_var = |n: &str| KitVariable {
            name: n.into(),
            source: "s".into(),
        };
        with.sdc_kit_variables = vec![kit_var("X"), kit_var("Y")];
        let mut vs = vec![with];
        o.apply(&mut vs).unwrap();
        assert_eq!(
            vs[0].sdc_variables,
            [
                SdcVariable {
                    name: "X".into(),
                    value: "1".into(),
                    source: None,
                    kit: None
                },
                SdcVariable {
                    name: "Y".into(),
                    value: String::new(),
                    source: None,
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
        // A variable the package does not list without a value is not the kit's to give.
        let mut other = variant("a.v");
        other.sdc = vec!["designs/a/c.sdc".into()];
        other.sdc_kit_variables = vec![kit_var("Y")];
        let e = o.apply(&mut [other]).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: a.v does not list X without a value, so the kit does not give it"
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
                        source: None,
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
        let own =
            "[[period]]\nvariant = \"a.v_blocks\"\nperiod_ps = { sky130 = 9000 }\nsource = \"s\"\n";
        let base_only =
            "[[period]]\nvariant = \"a.v\"\nperiod_ps = { sky130 = 8000 }\nsource = \"s\"\n";
        let o = Overlay::parse(&t).unwrap();
        let run = |periods: &str| {
            let mut vs = vec![variant("a.v")];
            let p = Periods::parse(periods).unwrap();
            vs[0].period_ps = p
                .period
                .iter()
                .find(|e| e.variant == "a.v")
                .map(|e| e.period_ps.clone())
                .unwrap_or_default();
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
        // A base with a period and a derived variant without a row: the period of the base.
        assert_eq!(vs[0].period_of(Kit::SKY130), Some(8000));
        assert_eq!(d.period_of(Kit::SKY130), Some(8000));
        assert_eq!(
            d.period_source.as_deref(),
            Some("the period of its base a.v")
        );
        // A derived variant with its own row has it.
        let vs = run(own);
        assert_eq!(vs[1].period_of(Kit::SKY130), Some(9000));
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
            Overlay::parse(&t.replace("blocks = [\"tile\"]", "blocks = []"))
                .unwrap_err()
                .to_string(),
            "rtl-bench-overlay.toml: derived a.v_blocks has no blocks and no [[source]] row"
        );
        // A derived variant with a copy of a source and no blocks is a variant that runs the
        // flow, with the copy in place of the source of its base.
        let copy = "[[source]]\nvariant = \"a.v_copy\"\nsource = \"designs/a/src/m.sv\"\nsha256 = \"ce0001a0daefb3fe4640adaaab777d6432a7b46c3374ef6fd25d6da1cdc2e9f9\"\nwith = \"m-copy.sv\"\nreason = \"r\"\n";
        let t2 =
            format!("[[derived]]\nid = \"a.v_copy\"\nbase = \"a.v\"\ndescription = \"cp\"\n{copy}");
        let o2 = Overlay::parse(&t2).unwrap();
        let mut vs = vec![variant("a.v")];
        o2.apply(&mut vs).unwrap();
        o2.derive(&mut vs, &Periods::parse("").unwrap()).unwrap();
        assert!(vs[0].source_copies.is_empty() && vs[1].blocks.is_empty());
        assert_eq!(vs[1].source_copies[0].with, "m-copy.sv");
        let two = format!(
            "{t}[[derived]]\nid = \"a.v\"\nbase = \"a.v\"\ndescription = \"d\"\nblocks = [\"t\"]\n"
        );
        assert_eq!(
            msg(&two),
            "rtl-bench-overlay.toml: a.v is a variant of the package"
        );
    }

    const REPLACE_ROW: &str = "[[replace]]\nvariant = \"a.v\"\nkit = \"sky130\"\nmodules = [\"m\"]\n\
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

    /// A package with the upstream source `up` and a corpus with the adapter `ad`, and the row of
    /// the module `m` and the cell `c` for them.
    fn module_row(up: &str, ad: &str) -> (tempfile::TempDir, Replace) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("pkg")).unwrap();
        std::fs::create_dir_all(dir.path().join("corpus")).unwrap();
        std::fs::write(dir.path().join("pkg/up.sv"), up).unwrap();
        std::fs::write(dir.path().join("corpus/ad.sv"), ad).unwrap();
        let r = Replace {
            kit: "sky130".into(),
            modules: vec!["m".into()],
            upstream: "up.sv".into(),
            upstream_sha256: hex_of(up.as_bytes()),
            also: Vec::new(),
            adapter: "ad.sv".into(),
            liberty: None,
            lef: Vec::new(),
            cells: vec!["c".into()],
            reason: "r".into(),
        };
        (dir, r)
    }

    fn module_check(r: &Replace, dir: &tempfile::TempDir, defines: &[&str]) -> String {
        let defs = defines
            .iter()
            .map(|d| ((*d).to_owned(), String::new()))
            .collect();
        match r.check_modules(
            "a.v",
            &defs,
            &dir.path().join("pkg"),
            &dir.path().join("corpus"),
        ) {
            Ok(()) => String::new(),
            Err(e) => e.to_string().replace(dir.path().to_str().unwrap(), "<dir>"),
        }
    }

    #[test]
    fn an_adapter_defines_each_module_of_its_source_once() {
        let up = "module m;\nendmodule\nmodule k;\nendmodule\n`ifndef SYNTHESIS\nmodule sim;\nendmodule\n`endif\n";
        let ad = "module m;\n c i ();\nendmodule\nmodule k;\nendmodule\nmodule c (a);\ninput a;\nendmodule\n";
        let (dir, r) = module_row(up, ad);
        // `SYNTHESIS` is defined with or without a define of the variant; `sim` is not compiled.
        assert_eq!(module_check(&r, &dir, &[]), "");
        assert_eq!(module_check(&r, &dir, &["X"]), "");
        let p = "rtl-bench-overlay.toml: a.v: ";
        // A module of the source that the adapter does not define is lost.
        let (dir, r) = module_row(up, &ad.replace("module k;\nendmodule\n", ""));
        assert_eq!(
            module_check(&r, &dir, &[]),
            format!("{p}the adapter ad.sv for up.sv does not define k, so it is lost")
        );
        // A module defined twice, an extra module and a cell that is not defined.
        let (dir, r) = module_row(up, &format!("{ad}module k;\nendmodule\n"));
        assert_eq!(
            module_check(&r, &dir, &[]),
            format!("{p}the adapter ad.sv for up.sv defines k twice")
        );
        let (dir, r) = module_row(up, &format!("{ad}module extra;\nendmodule\n"));
        assert_eq!(
            module_check(&r, &dir, &[]),
            format!(
                "{p}the adapter ad.sv for up.sv defines extra, which the source does not define and the row does not list in `cells`"
            )
        );
        let (dir, r) = module_row(up, &ad.replace("module c (a);\ninput a;\nendmodule\n", ""));
        assert_eq!(
            module_check(&r, &dir, &[]),
            format!("{p}the adapter ad.sv for up.sv does not define c, so it is lost")
        );
        // Without `SYNTHESIS` of the frontend a source conditional on it would differ: the
        // module `sim` is compiled in a source that has its own branch for the macro.
        let up2 = "`ifdef SYNTHESIS\nmodule m;\nendmodule\n`else\nmodule m2;\nendmodule\n`endif\n";
        let (dir, r) = module_row(up2, "module m;\nendmodule\nmodule c;\nendmodule\n");
        assert_eq!(module_check(&r, &dir, &[]), "");
        // A listed module the source does not define, and a cell it does.
        let (dir, mut r) = module_row(up, ad);
        r.modules = vec!["nope".into()];
        assert_eq!(
            module_check(&r, &dir, &[]),
            format!("{p}up.sv does not define the module nope of the row")
        );
        let (dir, mut r) = module_row(up, ad);
        r.cells = vec!["k".into()];
        assert_eq!(
            module_check(&r, &dir, &[]),
            format!("{p}up.sv defines the cell k of the row as a module")
        );
        let (dir, r) = module_row("`ifdef A\nmodule m;\nendmodule\n", ad);
        assert!(module_check(&r, &dir, &[]).contains("a conditional directive has no `endif"));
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
                r[0].modules.as_slice(),
                r[0].adapter.as_str(),
                r[0].liberty.as_deref()
            ),
            (
                ["m".to_owned()].as_slice(),
                "adapters/sky130/m.sv",
                Some("pad.lib")
            )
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
        // The module need not be a macro of the variant: the row is for the modules of a source.
        let mut other = variant("a.v");
        other.macros.clear();
        o.apply(&mut [other]).unwrap();
        let mut plain = m.clone();
        plain.variant[0].macros.clear();
        assert_eq!(Manifest::parse(&plain.text().unwrap()).unwrap(), plain);
        let e = o.apply(&mut [variant("b.v")]).unwrap_err().to_string();
        assert_eq!(
            e,
            "rtl-bench-overlay.toml: a.v is not a variant of the package"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one table of the bad rows, a case after another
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
        for bad in ["modules = []", "modules = [\" \"]", "modules = [\"a/b\"]"] {
            assert!(
                msg(&t.replace("modules = [\"m\"]", bad))
                    .ends_with("sky130 has no module or a module that is no plain name"),
                "{bad}"
            );
        }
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
        // A row of cells of the standard cell library has no Liberty and no LEF file.
        let std = t.replace("liberty = \"pad.lib\"\nlef = [\"pad.lef\"]\n", "");
        assert!(Overlay::parse(&std).is_ok());
        assert_eq!(
            msg(&std.replace("cells = ", "lef = [\"pad.lef\"]\ncells = ")),
            format!(
                "rtl-bench-overlay.toml: {what} sky130 lists LEF files but no Liberty file; the cells of the standard cell library need neither"
            )
        );
        // A source is replaced as a whole, so it has one row, and a module is in one row.
        let same_source = std.replace("modules = [\"m\"]", "modules = [\"n\"]");
        assert_eq!(
            msg(&format!("{std}{same_source}")),
            "rtl-bench-overlay.toml: replacement of n of a.v for sky130 is listed twice"
        );
        let same_module = std.replace("designs/a/src/m.sv", "designs/a/src/n.sv");
        assert_eq!(
            msg(&format!("{std}{same_module}")),
            format!("rtl-bench-overlay.toml: {what} sky130 is listed twice")
        );
        let two = std.replace("modules = [\"m\"]", "modules = [\"m\", \"n\"]");
        assert_eq!(
            msg(&format!("{two}{same_module}")),
            "rtl-bench-overlay.toml: replacement of m of a.v for sky130 is listed twice"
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
        let all = ot.replacements_for("sky130");
        let r: Vec<_> = all
            .iter()
            .copied()
            .filter(|r| r.modules == ["prim_pad_wrapper"])
            .collect();
        assert_eq!(r.len(), 1);
        assert!(r[0].upstream.ends_with("/prim_pad_wrapper.sv"));
        // The pad wrapper is the only row of the I/O package; the other rows are clock cells of
        // the standard cell library of the kit, for both kits.
        assert!(
            ot.replacements_for("asap7")
                .iter()
                .all(|r| r.liberty.is_none())
        );
        assert_eq!(all.iter().filter(|r| r.liberty.is_some()).count(), 1);
        // The module is still a macro: asap7 keeps the black box of it.
        assert!(ot.macros.iter().any(|m| m.module == "prim_pad_wrapper"));
        assert!(
            m.variant
                .iter()
                .filter(|v| v.id != "opentitan.earlgrey")
                .flat_map(|v| &v.replace)
                .all(|r| r.liberty.is_none())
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
        assert!(r[0].liberty.is_some());
        // Each cell is declared by the adapter as a module of its own name.
        for cell in &r[0].cells {
            assert!(text.contains(&format!("\nmodule {cell} (")), "{cell}");
        }
        assert_eq!(r[0].cells.len(), 2);
        assert!(
            r[0].liberty
                .as_deref()
                .unwrap()
                .starts_with("sky130_ef_io__gpiov2_pad_wrapped_")
        );
    }

    /// The header of the module `name` in `text` (its parameters and ports): the words from
    /// `module name` to the first `);`, without comments and white space.
    fn header_words(text: &str, name: &str) -> Vec<String> {
        let mut clean = String::new();
        let mut rest = text;
        while let Some(i) = rest.find(['/', '"']) {
            clean.push_str(&rest[..i]);
            rest = &rest[i..];
            if rest.starts_with("//") {
                rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            } else if rest.starts_with("/*") {
                rest = &rest[rest.find("*/").map_or(rest.len(), |e| e + 2)..];
            } else {
                clean.push_str(&rest[..1]);
                rest = &rest[1..];
            }
        }
        clean.push_str(rest);
        let key = format!("module {name}");
        let at = clean
            .match_indices(&key)
            .find(|(i, _)| {
                clean[i + key.len()..]
                    .starts_with(|c: char| c.is_whitespace() || c == '#' || c == '(')
            })
            .unwrap_or_else(|| panic!("no module {name}"))
            .0;
        let head = &clean[at..];
        let end = head.find(");").unwrap();
        head[..end].split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn an_adapter_has_the_ports_and_parameters_of_the_modules_it_replaces() {
        let Some(pkg) = std::env::var_os("SC_RTL_BENCH") else {
            eprintln!("skipped: SC_RTL_BENCH is not set (nix develop .#synth)");
            return;
        };
        let root = crate::xtask_dir().join("..");
        let corpus = root.join("bench/corpus");
        let m = Manifest::parse(
            &std::fs::read_to_string(root.join("bench/corpus/rtl-bench.toml")).unwrap(),
        )
        .unwrap();
        let pkg = std::path::PathBuf::from(pkg);
        let mut rows = 0;
        for v in &m.variant {
            for r in &v.replace {
                rows += 1;
                let what = format!("{} {}", v.id, r.adapter);
                let upstream = std::fs::read(pkg.join(&r.upstream)).unwrap();
                assert_eq!(
                    super::super::host::sha256_hex(&upstream),
                    r.upstream_sha256,
                    "{what}"
                );
                // No module is lost or defined twice.
                r.check_modules(&v.id, &v.defines, &pkg, &corpus)
                    .unwrap_or_else(|e| panic!("{what}: {e:#}"));
                let up = String::from_utf8(upstream).unwrap();
                let ad = std::fs::read_to_string(corpus.join(&r.adapter)).unwrap();
                for module in &r.modules {
                    assert_eq!(
                        header_words(&ad, module),
                        header_words(&up, module),
                        "{what}: {module}"
                    );
                }
            }
        }
        assert!(rows > 0);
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
            source: None,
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
            (ot.period_of(Kit::SKY130), ot.period_of(Kit::ASAP7)),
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
        // No other variant has a Tcl variable, and the package says where each is read.
        assert!(
            m.variant
                .iter()
                .filter(|v| v.id != "opentitan.earlgrey")
                .all(|v| v.sdc_variables.is_empty() && v.sdc_kit_variables.is_empty())
        );
        assert!(
            ot.sdc_variables
                .iter()
                .filter(|v| v.kit.is_none())
                .all(|v| v.source.is_some())
        );
        // The commands at the lines of the defects are skipped, and the whole-file defect is kept.
        let lines: Vec<Option<u32>> = ot.sdc_defects.iter().map(|d| d.line).collect();
        assert_eq!(lines, [Some(31), Some(1500), None]);
        for line in [31, 1500] {
            assert!(ot.sdc_skips.iter().any(|s| s.line == line), "{line}");
        }
        assert_eq!(ot.sdc_skips.len(), 2 + 9);
    }

    #[test]
    fn chipyard_variants_read_their_io_pad_cells_from_a_kit_view_and_clock_the_pad_pins() {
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
            for kit in ["sky130", "asap7"] {
                let view = v
                    .kit_view(kit)
                    .unwrap_or_else(|| panic!("{id} has no {kit} view"));
                for cell in ["GenericDigitalInIOCell", "GenericDigitalOutIOCell"] {
                    assert!(
                        view.replace
                            .iter()
                            .any(|r| r.file.ends_with(&format!("{cell}.v"))),
                        "{id} {kit}: no replacement for {cell}"
                    );
                    assert!(
                        !v.macros.iter().any(|mac| mac.module == cell),
                        "{id}: {cell} is still a macro"
                    );
                }
            }
            assert!(
                v.clocks
                    .iter()
                    .any(|c| c.pin.as_deref().is_some_and(|p| p.starts_with("iocell_"))),
                "{id} has no clock on a pad pin"
            );
        }
    }

    const MINI: &str = r#"
[[variant]]
id = "d.v"
design = "d"
name = "D"
variant = "v"
description = "d"
licence = "MIT"
top = "t"
language = "sv-2017"
synthesis_files = "designs/d/v/synth.f"
single_unit = true
slang_flags = ["--compat=vcs"]
frontend_flags = ["--unroll-limit=77"]
constraints = ["designs/d/c.sdc"]
sim = { simulator = "verilator" }
workloads = []
upstream = "https://example.org/d"
upstream_commit = "abc"

[variant.parameters]
W = "8"

[variant.defines]
SYNTHESIS = "1"

[[variant.clocks]]
name = "clk"
port = "clk_i"
[variant.clocks.period_ps]
asap7 = 1000.0

[[variant.clocks.reference]]
frequency_mhz = 920.0
process = "P"

[[variant.clocks]]
name = "virt"
[variant.clocks.period_ps]
asap7 = 1500.0

[[variant.tcl_variables]]
name = "A"
value = "1"
source = "c.sdc:1"

[[variant.tcl_variables]]
name = "LIB"
source = "c.sdc:2"

[[variant.constraint_defects]]
file = "designs/d/c.sdc"
line = 7
reason = "stale"

[[variant.constraint_defects]]
file = "designs/d/c.sdc"
reason = "whole file"
"#;

    fn mini_with(text: &str, periods: &str) -> Result<Manifest> {
        let dir = std::env::temp_dir().join(format!("rtlb-gen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("MANIFEST.toml"), text).unwrap();
        let m = generate_with(
            &dir,
            &Periods::parse(periods).unwrap(),
            &Overlay::parse("").unwrap(),
        );
        std::fs::remove_dir_all(&dir).unwrap();
        m
    }

    fn mini(text: &str) -> Result<Manifest> {
        mini_with(text, "")
    }

    #[test]
    fn the_reader_takes_every_key_from_the_package_manifest() {
        let m = mini(MINI).unwrap();
        let v = &m.variant[0];
        assert!(v.single_unit);
        assert_eq!(v.slang_flags, ["--compat=vcs"]);
        assert_eq!(v.frontend_flags, ["--unroll-limit=77"]);
        assert_eq!(v.parameters["W"], "8");
        // The first clock gives the ASAP7 period; a virtual clock has no port.
        assert_eq!(v.period_of(Kit::ASAP7), Some(1000));
        assert_eq!(v.asap7_period_clock.as_deref(), Some("clk"));
        assert_eq!(v.clocks[1].port, None);
        assert_eq!(v.clocks[0].reference[0].frequency_mhz, 920.0);
        assert_eq!(scaled_ps(43000, 1000.0, 300.0), 143_333);
        let p = v.period_ps(Kit::ASAP7, None).unwrap().unwrap();
        let (ps, source) = (p.ps, p.source);
        assert_eq!(ps, 1000);
        assert!(source.contains("period_ps.asap7 of clock clk"), "{source}");
        let e = v.period_ps(Kit::SKY130, None).unwrap_err();
        assert!(
            e.to_string().contains("has no period_ps for kit sky130"),
            "{e}"
        );
        // A variable with a value is set for every kit; one without is the kit's.
        assert_eq!(v.sdc_variables.len(), 1);
        assert_eq!(v.sdc_variables[0].source.as_deref(), Some("c.sdc:1"));
        assert_eq!(v.sdc_kit_variables[0].name, "LIB");
        // A defect with a line is a skip; one without is kept as a fault of the file.
        assert_eq!(v.sdc_skips.len(), 1);
        assert_eq!(
            (v.sdc_skips[0].line, v.sdc_skips[0].reason.as_str()),
            (7, "stale")
        );
        assert_eq!(v.sdc_defects.len(), 2);
        let sdc = v.period_sdc(1000, None).unwrap_err().to_string();
        assert!(sdc.contains("no frequency"), "{sdc}");
        // The manifest of the variant survives its text.
        assert_eq!(Manifest::parse(&m.text().unwrap()).unwrap(), m);
    }

    #[test]
    fn a_key_the_reader_does_not_know_and_a_bad_defect_are_errors() {
        let e = mini(&MINI.replace("workloads = []", "workloads = []\nnovel = 1")).unwrap_err();
        assert!(format!("{e:#}").contains("unknown field `novel`"), "{e:#}");
        let other = MINI.replace(
            "file = \"designs/d/c.sdc\"\nline",
            "file = \"designs/d/other.sdc\"\nline",
        );
        assert_eq!(
            mini(&other).unwrap_err().to_string(),
            "d.v: the constraint defect names designs/d/other.sdc, which is no constraint file of the variant"
        );
        let e = mini(&MINI.replace("asap7 = 1000.0", "asap7 = 1000.5"))
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "d.v: the period 1000.5 of clock clk is not a whole number of ps above 0"
        );
        // The periods file and the package must not both give the period.
        let e = mini_with(
            MINI,
            "[[period]]\nvariant = \"d.v\"\nperiod_ps = { asap7 = 5 }\nsource = \"s\"\n",
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            e,
            "rtl-bench-periods.toml: d.v has an ASAP7 period, which the package gives too"
        );
    }

    #[test]
    fn a_virtual_clock_has_a_create_clock_without_a_port() {
        let mut v = variant("a.v");
        v.clocks = vec![Clock {
            name: "virt".into(),
            port: None,
            pin: None,
            period_ps: BTreeMap::new(),
            reference: Vec::new(),
        }];
        let text = v.period_sdc(1500, None).unwrap();
        assert!(
            text.contains("create_clock -name virt -period 1.500\n"),
            "{text}"
        );
    }

    /// A variant with the period of an ASAP7 constraint file.
    fn pvariant(id: &str) -> Variant {
        let mut v = variant(id);
        v.period_ps.insert("asap7".into(), 1000);
        v
    }

    #[test]
    fn periods_come_from_the_kit_never_from_the_other_kit() {
        let mut v = pvariant("a.x");
        // ASAP7: the package value, already in the file.
        let p = v.period_ps(Kit::ASAP7, None).unwrap().unwrap();
        assert_eq!((p.ps, p.in_sdc), (1000, false));
        // sky130 without a value is an error that names the variant and the file.
        let e = v.period_ps(Kit::SKY130, None).unwrap_err().to_string();
        assert!(e.starts_with("a.x has no period_ps for kit sky130"), "{e}");
        assert!(e.contains("rtl-bench-periods.toml"), "{e}");
        assert!(v.period_ps(Kit::SKY130, Some(0)).is_err());
        // The override is a measurement and says so.
        let p = v.period_ps(Kit::SKY130, Some(9000)).unwrap().unwrap();
        assert_eq!((p.ps, p.in_sdc), (9000, true));
        assert!(p.source.contains("measurement"), "{}", p.source);
        v.period_ps.insert("sky130".into(), 8000);
        v.period_source = Some("v0: test".into());
        let p = v.period_ps(Kit::SKY130, None).unwrap().unwrap();
        assert_eq!(
            (p.ps, p.in_sdc, p.source.as_str()),
            (8000, true, "v0: test")
        );
        // No period in the ASAP7 file: none, not a default.
        v.period_ps.remove("asap7");
        assert_eq!(v.period_ps(Kit::ASAP7, None).unwrap(), None);
    }

    #[test]
    fn front_targets_are_relaxed_two_spaced_min_and_one_over_constrained() {
        let mut v = pvariant("a.x");
        // The synthesis period is not the start of the placed front.
        v.period_ps.insert("sky130".into(), 8000);
        v.period_source = Some("v0: synthesis".into());
        v.pnr_relaxed_ps = Some(13000);
        v.pnr_relaxed_source = Some("v0: relaxed".into());
        v.sky130_min_ps = Some(10000);
        v.sky130_min_source = Some("search of run 1".into());
        let t = front_targets(&v, Kit::SKY130, Flow::Ours).unwrap();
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
        front_targets_complete(&v, Kit::SKY130, Flow::Ours).unwrap();
        // Spaced targets round toward the relaxed end.
        v.sky130_min_ps = Some(10001);
        let ps: Vec<u64> = front_targets(&v, Kit::SKY130, Flow::Ours)
            .unwrap()
            .iter()
            .map(|t| t.period.ps)
            .collect();
        assert_eq!(ps, [13000, 12001, 11001, 10001, 9001]);
    }

    #[test]
    fn front_targets_without_a_min_period_are_incomplete() {
        let mut v = pvariant("a.x");
        v.pnr_relaxed_ps = Some(13000);
        v.pnr_relaxed_source = Some("v0".into());
        let t = front_targets(&v, Kit::SKY130, Flow::Ours).unwrap();
        assert_eq!(t.len(), 1);
        let e = front_targets_complete(&v, Kit::SKY130, Flow::Ours)
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("a.x has no sky130_min_ps"), "{e}");
        assert!(front_targets(&pvariant("a.x"), Kit::SKY130, Flow::Ours).is_err());
    }

    #[test]
    fn a_missing_pnr_relaxed_period_is_an_error_naming_the_field_never_the_synthesis_period() {
        let mut v = pvariant("a.x");
        v.period_ps.insert("sky130".into(), 13000);
        v.period_source = Some("v0".into());
        v.sky130_min_ps = Some(10000);
        v.sky130_min_source = Some("search".into());
        for flow in [Flow::Ours, Flow::Orfs] {
            let e = front_targets(&v, Kit::SKY130, flow)
                .unwrap_err()
                .to_string();
            assert!(e.starts_with("a.x has no pnr_relaxed_ps"), "{e}");
        }
        let e = front_targets_complete(&v, Kit::SKY130, Flow::Ours)
            .unwrap_err()
            .to_string();
        assert!(e.contains("pnr_relaxed_ps"), "{e}");
        let e = v.pnr_relaxed(Kit::SKY130).unwrap_err().to_string();
        assert!(e.contains("pnr_relaxed_ps"), "{e}");
    }

    fn with_mins(relaxed: u64, ours: Option<u64>, orfs: Option<u64>) -> Variant {
        let mut v = pvariant("a.x");
        v.period_ps.insert("sky130".into(), relaxed);
        v.period_source = Some("v0: relaxed".into());
        v.sky130_min_ps = ours;
        v.sky130_min_source = ours.map(|_| "our search".into());
        v.orfs_min_ps = orfs;
        v.orfs_min_source = orfs.map(|_| "orfs search".into());
        v.pnr_relaxed_ps = Some(relaxed);
        v.pnr_relaxed_source = Some("pnr relaxed".into());
        v
    }

    fn targets(v: &Variant, flow: Flow) -> Vec<(u8, u64)> {
        front_targets(v, Kit::SKY130, flow)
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
        let t = front_targets(&v, Kit::SKY130, Flow::Orfs).unwrap();
        assert!(
            t[3].period.source.contains("orfs search"),
            "{}",
            t[3].period.source
        );
        // No minimum of its own: an error naming the field, never the other flow's minimum.
        let e = front_targets_complete(
            &with_mins(13000, Some(10000), None),
            Kit::SKY130,
            Flow::Orfs,
        )
        .unwrap_err()
        .to_string();
        assert!(e.starts_with("a.x has no orfs_min_ps"), "{e}");
        let e = front_targets_complete(
            &with_mins(13000, None, Some(10000)),
            Kit::SKY130,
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
    fn the_periods_of_a_row_are_one_map_by_kit_id_and_a_kit_beyond_the_two_has_its_own_source() {
        let row = |body: &str| format!("[[period]]\nvariant = \"a.x\"\nsource = \"s\"\n{body}");
        // A kit that is not in the table is refused, naming it.
        let e = format!(
            "{:#}",
            Periods::parse(&row("period_ps = { gt2n = 5 }\n")).unwrap_err()
        );
        assert!(e.contains("unknown kit `gt2n`"), "{e}");
        // A kit beyond sky130 and asap7 has a period only with a source of its own.
        let e = Periods::parse(&row("period_ps = { ics55 = 5000 }\n"))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("period_ps of ics55 and its kit_period_source go together"),
            "{e}"
        );
        let ok = row(
            "period_ps = { sky130 = 8000, ics55 = 5000 }\nkit_period_source = { ics55 = \"t\" }\n",
        );
        let p = Periods::parse(&ok).unwrap();
        let mut v = variant("a.x");
        v.set_periods(p.period.first());
        let ics = Kit::named("ics55").unwrap();
        let got = v.period_ps(ics, None).unwrap().unwrap();
        assert_eq!((got.ps, got.source.as_str(), got.in_sdc), (5000, "t", true));
        // The row source covers sky130; a kit with no entry is an error naming both.
        assert_eq!(v.period_ps(Kit::SKY130, None).unwrap().unwrap().source, "s");
        v.period_ps.remove("ics55");
        let e = v.period_ps(ics, None).unwrap_err().to_string();
        assert!(e.starts_with("a.x has no period_ps for kit ics55"), "{e}");
        // A source of a kit without a period is refused, and so is a clock table of one.
        let e = Periods::parse(&row(
            "period_ps = { sky130 = 1 }\nkit_period_source = { ics55 = \"t\" }\n",
        ))
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("kit_period_source of ics55 has no period"),
            "{e}"
        );
        let e = Periods::parse(&row(
            "period_ps = { sky130 = 1 }\nclock_ps = { asap7 = { clk = 2 } }\n",
        ))
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("clock_ps of asap7, which has no period_ps"),
            "{e}"
        );
    }

    #[test]
    fn the_multi_vt_kit_has_a_period_of_its_own_and_never_the_package_one() {
        // A row of the periods file gives it, with its source; the package period is not used.
        let m = Manifest::parse(
            &std::fs::read_to_string(crate::xtask_dir().join("../bench/corpus/rtl-bench.toml"))
                .unwrap(),
        )
        .unwrap();
        let p = m
            .variant
            .iter()
            .find(|v| v.id == "ibex.minimal")
            .unwrap()
            .period_ps(Kit::ASAP7_MVT, None)
            .unwrap()
            .unwrap();
        assert_eq!(p.ps, 890);
        assert!(p.source.contains("asap7-mvt"), "{}", p.source);
        assert!(p.in_sdc);
        // A variant with no row is refused, naming the field, and `--period-ps` still overrides.
        let e = pvariant("a.x")
            .period_ps(Kit::ASAP7_MVT, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("a.x has no period_ps for kit asap7-mvt"), "{e}");
        let o = pvariant("a.x")
            .period_ps(Kit::ASAP7_MVT, Some(700))
            .unwrap()
            .unwrap();
        assert_eq!(o.ps, 700);
    }
}
