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
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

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
}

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
        Ok(o)
    }

    /// Adds the rows to `variants`.
    ///
    /// # Errors
    /// A row names a variant that is not there, or repeats what the package already has.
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
    /// `sv-2017` or `verilog-2005`.
    pub language: String,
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
}

impl Variant {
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
        let text = super::elaborate::read(&pkg.join(&self.files))?;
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
             # from `designs/<design>/design.toml`, the rest from `MANIFEST.toml`. The periods and\n\
             # their source come from bench/corpus/rtl-bench-periods.toml, and the rows of\n             # bench/corpus/rtl-bench-overlay.toml (defines, macros without a `model`) are added; none\n             # of them is in the package.\n\n{body}"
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
}

#[derive(Debug, Deserialize)]
struct DesignSynth {
    #[serde(default)]
    single_unit: bool,
    #[serde(default)]
    slang_flags: Vec<String>,
    #[serde(default)]
    parameters: BTreeMap<String, toml::Value>,
}

fn parameter_text(design: &str, key: &str, v: &toml::Value) -> Result<String> {
    match v {
        toml::Value::String(s) => Ok(s.clone()),
        toml::Value::Integer(i) => Ok(i.to_string()),
        other => bail!("{design}: parameter {key} is {other}, not a string or an integer"),
    }
}

/// The manifest of the package at `pkg`.
pub(crate) fn generate(pkg: &Path) -> Result<Manifest> {
    let periods = Periods::builtin()?;
    let overlay = Overlay::builtin()?;
    let text = super::elaborate::read(&pkg.join("MANIFEST.toml"))?;
    let pm: PackageManifest = toml::from_str(&text).context("parsing MANIFEST.toml")?;
    let mut designs: BTreeMap<String, DesignFile> = BTreeMap::new();
    let mut variants = Vec::new();
    for v in pm.variant {
        if !designs.contains_key(&v.design) {
            let path = pkg.join("designs").join(&v.design).join("design.toml");
            let d: DesignFile = toml::from_str(&super::elaborate::read(&path)?)
                .with_context(|| format!("parsing {}", path.display()))?;
            designs.insert(v.design.clone(), d);
        }
        let synth = &designs[&v.design]
            .variant
            .iter()
            .find(|d| d.id == v.variant)
            .with_context(|| {
                format!(
                    "designs/{}/design.toml has no variant {}",
                    v.design, v.variant
                )
            })?
            .synth;
        let mut parameters = BTreeMap::new();
        for (k, val) in &synth.parameters {
            parameters.insert(k.clone(), parameter_text(&v.design, k, val)?);
        }
        let p = periods.period.iter().find(|e| e.variant == v.id);
        variants.push(Variant {
            id: v.id,
            design: v.design,
            name: v.name,
            description: v.description,
            licence: v.licence,
            top: v.top,
            language: v.language,
            files: v.synthesis_files,
            include_dirs: v.include_dirs,
            defines: v.defines,
            single_unit: synth.single_unit,
            slang_flags: synth.slang_flags.clone(),
            parameters,
            macros: v.macros,
            clocks: v.clocks,
            resets: v.resets,
            sky130_period_ps: p.and_then(|e| e.sky130_period_ps),
            asap7_period_ps: p.and_then(|e| e.asap7_period_ps),
            period_source: p.map(|e| e.source.clone()),
        });
    }
    overlay.apply(&mut variants)?;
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

/// The slang options of a variant as knobs of our frontend. Only options with a knob are
/// accepted, so a new option of the package is never skipped silently.
///
/// # Errors
/// An option has no meaning for our frontend yet.
pub(crate) fn knobs(flags: &[String]) -> Result<Vec<(String, sc_api::knob::KnobValue)>> {
    let mut out = Vec::new();
    for f in flags {
        if let Some(t) = f.strip_prefix("--timescale=") {
            out.push((
                "frontend.default_timescale".to_owned(),
                sc_api::knob::KnobValue::Str(t.into()),
            ));
        } else {
            bail!("slang option `{f}` of design.toml has no meaning for our frontend yet");
        }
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
                name: "clk".into(),
                port: "clk_i".into(),
            }],
            resets: vec!["rst_ni".into()],
            sky130_period_ps: None,
            asap7_period_ps: None,
            period_source: None,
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
    fn slang_flags_become_knobs_and_unknown_ones_are_errors() {
        let k = knobs(&["--timescale=1ns/1ps".to_owned()]).unwrap();
        assert_eq!(
            k,
            [(
                "frontend.default_timescale".to_owned(),
                sc_api::knob::KnobValue::Str("1ns/1ps".into())
            )]
        );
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
                "opentitan.earlgrey",
                "vortex.default",
                "wally.rv64gc"
            ]
        );
        let ot = m
            .variant
            .iter()
            .find(|v| v.id == "opentitan.earlgrey")
            .unwrap();
        assert!(ot.single_unit);
        let boom = m.variant.iter().find(|v| v.id == "boom.smallv3").unwrap();
        assert_eq!(boom.slang_flags, ["--timescale=1ns/1ps"]);
    }
}
