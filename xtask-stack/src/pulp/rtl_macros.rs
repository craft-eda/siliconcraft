//! The macros of the rtl-bench corpus: the modules that a variant keeps as black boxes, and the
//! views that stand for them.
//!
//! `bench/corpus/rtl-bench-macros.toml` is corpus data, written by hand, like
//! `macros.toml`, whose kit tables it shares (`macros::KitMacros`, `macros::check_kits`).
//! Per variant it has one row for each macro module of the manifest (`macros`, the package and
//! the overlay) with the stub spec of the module (`sram::StubSpec`): the size, the clock and the
//! timing values, each with a reason. The parameter sets and the ports of a module are not in the
//! file: they come from the elaboration of the variant by the slang worker (`views`), so a
//! stub's pins are the ports exactly as the exchange lists them, and one cell is made for each
//! parameter set. `elaborate` then keeps the module as a black box of that cell.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::kit::Kit;
use super::macros::{KitMacros, check_kits};
use super::rtl_bench;
use crate::corpus::{Job, Runner};
use crate::frontend::Worker;
use crate::sram::{PortDir, Profile, StubPort, StubSpec, Tech, first_repeat, generate_stub};

/// The file of the macro data, relative to the repository root.
pub(crate) const MACROS: &str = "bench/corpus/rtl-bench-macros.toml";

/// The macro data, read at build time so that a test can check it against the manifest.
const MACROS_TOML: &str = include_str!("../../../bench/corpus/rtl-bench-macros.toml");

/// The macro data file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RtlMacroData {
    /// The kits that have views.
    pub kit: Vec<KitMacros>,
    /// The variants with macros.
    pub variant: Vec<VariantStubs>,
}

/// The stub rows of one variant.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VariantStubs {
    /// `design.variant`.
    pub id: String,
    /// One row per macro module.
    pub module: Vec<ModuleStub>,
}

/// The stub spec of one macro module.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModuleStub {
    /// The module definition.
    pub module: String,
    /// The parameters that do not change what the cell is, left out of the parameter sets and of
    /// the match. A type parameter whose type follows from the others or has no effect on the
    /// ports belongs here: the readers print types differently.
    #[serde(default)]
    pub ignore_parameters: Vec<String>,
    /// The spec.
    pub stub: StubSpec,
}

/// The views of a variant, ready for the flow.
#[derive(Debug)]
pub(crate) struct VariantViews {
    /// One compiled library per cell, for `lib.load`.
    pub sclibs: Vec<PathBuf>,
    /// The `black_boxes` entries of `elaborate`.
    pub black_boxes: Vec<serde_json::Value>,
    /// One line for each cell and for each module without an instance.
    pub summaries: Vec<String>,
}

/// The ports of each parameter set of each definition that a macro row matches.
type ParameterSets = BTreeMap<(String, Vec<(String, String)>), Vec<StubPort>>;

impl ModuleStub {
    /// Adds to `sets` the elaboration of the module `def` with `params` and `ports`, without the
    /// ignored parameters.
    ///
    /// # Errors
    /// The module lacks an ignored parameter, or two elaborations that differ only in ignored
    /// parameters have different ports, so they are not one cell.
    fn add_set(
        &self,
        sets: &mut ParameterSets,
        def: &str,
        mut params: Vec<(String, String)>,
        ports: Vec<StubPort>,
    ) -> Result<()> {
        for name in &self.ignore_parameters {
            if !params.iter().any(|(n, _)| n == name) {
                bail!("{MACROS}: {def} has no parameter `{name}` to ignore");
            }
        }
        params.retain(|(n, _)| !self.ignore_parameters.contains(n));
        let key = (def.to_owned(), params);
        match sets.get(&key) {
            Some(first) if *first != ports => bail!(
                "{MACROS}: two instances of {def} differ only in ignored parameters, but their \
                 ports differ"
            ),
            Some(_) => {}
            None => {
                sets.insert(key, ports);
            }
        }
        Ok(())
    }
}

impl RtlMacroData {
    /// The data of the repository.
    pub(crate) fn builtin() -> Result<RtlMacroData> {
        RtlMacroData::parse(MACROS_TOML)
    }

    /// Parses and checks the data: the kits, unique variants and modules, valid stub specs.
    pub(crate) fn parse(text: &str) -> Result<RtlMacroData> {
        let d: RtlMacroData = toml::from_str(text).with_context(|| format!("bad {MACROS}"))?;
        check_kits(&d.kit, MACROS)?;
        let ids: Vec<&str> = d.variant.iter().map(|v| v.id.as_str()).collect();
        if let Some(id) = first_repeat(&ids) {
            bail!("{MACROS}: variant `{id}` is given twice");
        }
        for v in &d.variant {
            let mods: Vec<&str> = v.module.iter().map(|m| m.module.as_str()).collect();
            if let Some(m) = first_repeat(&mods) {
                bail!("{MACROS}: variant `{}` has module `{m}` twice", v.id);
            }
            for m in &v.module {
                m.stub
                    .check()
                    .with_context(|| format!("{MACROS}: {} {}", v.id, m.module))?;
            }
        }
        Ok(d)
    }

    /// Checks that each variant of the manifest has a row for each of its macro modules (the
    /// package and the overlay), and no other.
    ///
    /// # Errors
    /// A module without a row, a row without a module, or a variant that is not in the manifest.
    pub(crate) fn check_against(&self, m: &rtl_bench::Manifest) -> Result<()> {
        if let Some(v) = self
            .variant
            .iter()
            .find(|v| !m.variant.iter().any(|x| x.id == v.id && x.base.is_none()))
        {
            bail!("{MACROS}: `{}` is not a variant of the manifest", v.id);
        }
        let views = super::macros::MacroData::builtin()?;
        for x in &m.variant {
            // The macros of a variant with views of the sram generator are rows of
            // `macros.toml`.
            if views.has_views(&x.id) {
                continue;
            }
            let rows: Vec<&str> = self
                .variant
                .iter()
                .find(|v| v.id == x.base.as_deref().unwrap_or(&x.id))
                .map(|v| v.module.iter().map(|r| r.module.as_str()).collect())
                .unwrap_or_default();
            for mac in &x.macros {
                if !rows.contains(&mac.module.as_str()) {
                    bail!(
                        "{MACROS}: {} has no row for the macro `{}`",
                        x.id,
                        mac.module
                    );
                }
            }
            if let Some(r) = rows
                .iter()
                .find(|r| !x.macros.iter().any(|mac| mac.module == **r))
            {
                bail!(
                    "{MACROS}: {} has a row for `{r}`, which is no macro of the manifest",
                    x.id
                );
            }
        }
        Ok(())
    }

    /// Generates the views of the variant `v` on `kit` into `dir`, but none for a module of
    /// `skip` (a module that the kit builds from an adapter): elaborates the job with the
    /// slang worker, takes the parameter sets and ports of every macro module from the
    /// exchange, writes a LEF and a Liberty file for each and builds one library per cell.
    ///
    /// # Errors
    /// The variant has no rows, the RTL does not read, a port is not a packed vector, or a
    /// view does not generate or build.
    #[allow(
        clippy::too_many_lines,
        reason = "the kit, the elaboration and one view per parameter set in one sequence"
    )]
    pub(crate) fn views(
        &self,
        runner: &dyn Fn() -> Result<Runner>,
        v: &rtl_bench::Variant,
        job: &Job,
        kit: Kit,
        dir: &Path,
        skip: &[&str],
    ) -> Result<VariantViews> {
        let mut out = VariantViews {
            sclibs: Vec::new(),
            black_boxes: Vec::new(),
            summaries: Vec::new(),
        };
        if v.macros.iter().all(|m| skip.contains(&m.module.as_str())) {
            return Ok(out);
        }
        let name = kit.technology();
        let rows = self
            .variant
            .iter()
            .find(|r| r.id == v.base.as_deref().unwrap_or(&v.id))
            .with_context(|| format!("{MACROS}: no rows for {}", v.id))?;
        let k = self
            .kit
            .iter()
            .find(|k| k.name == name)
            .with_context(|| format!("{MACROS}: kit `{name}` is not in the data"))?;
        let profile = Profile::named(&k.profile)?;
        let lef_env = &kit.facts().lef_env;
        let kit_dir = PathBuf::from(
            std::env::var_os(lef_env).with_context(|| format!("{lef_env} is not set"))?,
        );
        let tlef = kit_dir.join(&k.tech_lef);
        let tech = Tech::from_lef(&tlef, &profile)?;
        let rc = kit_tech_rc(kit)?;
        let ex = exchange_of(&runner()?, job)?;
        std::fs::create_dir_all(dir)?;
        for row in rows
            .module
            .iter()
            .filter(|r| !skip.contains(&r.module.as_str()))
        {
            let mut sets: ParameterSets = BTreeMap::new();
            for m in ex
                .modules
                .iter()
                .filter(|m| rtl_bench::module_matches(&row.module, &m.def))
            {
                let params: Vec<(String, String)> = m
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), p.value.clone()))
                    .collect();
                row.add_set(&mut sets, &m.def, params, ports_of(&ex, m)?)?;
            }
            if sets.is_empty() {
                out.summaries.push(format!(
                    "{}: no instance in the design, no view",
                    row.module
                ));
                continue;
            }
            for ((def, params), ports) in sets {
                let cell = cell_name(&def, &params);
                let views = generate_stub(
                    &cell,
                    &row.stub,
                    &ports,
                    &params,
                    &profile,
                    &tech,
                    (&k.power, &k.ground),
                )
                .with_context(|| format!("{}: {def}", v.id))?;
                let lef = dir.join(format!("{cell}.lef"));
                let lib = dir.join(format!("{cell}.lib"));
                let sclib = dir.join(format!("{cell}.sclib"));
                std::fs::write(&lef, &views.lef)?;
                std::fs::write(&lib, &views.lib)?;
                if sclib.exists() {
                    std::fs::remove_file(&sclib)?;
                }
                sc_libbuild::build_files_multi(
                    std::slice::from_ref(&lib),
                    &tlef,
                    std::slice::from_ref(&lef),
                    &sclib,
                    &sc_libbuild::FitKnobs::default(),
                    &rc,
                    &[],
                    env!("CARGO_PKG_VERSION"),
                )
                .map_err(|d| {
                    anyhow!(
                        "{cell}: building the library: {}",
                        d.iter()
                            .map(|d| format!("{} {}", d.code().as_str(), d.message))
                            .collect::<Vec<_>>()
                            .join("; ")
                    )
                })?;
                out.summaries.push(views.summary);
                out.sclibs.push(sclib);
                out.black_boxes.push(serde_json::json!({
                    "module": def,
                    "parameters": params.iter().map(|(n, x)| format!("{n}={x}")).collect::<Vec<_>>(),
                    "ignore": row.ignore_parameters,
                    "cell": cell,
                }));
            }
        }
        Ok(out)
    }
}

/// The wire RC of the kit library (`kit::tech_rc`): a library that joins it has its layers, or
/// `lib.load` refuses the set (`DB0203`).
fn kit_tech_rc(kit: Kit) -> Result<sc_libbuild::TechRc> {
    let config =
        std::fs::read_to_string(crate::workspace_root().join(crate::pulp::kit_table::CONFIG))?;
    super::kit::tech_rc(&config, kit)
}

/// The directory of the I/O cell package of `kit`: the `SC_SKY130_IO` of the sky130 kit.
fn io_package(kit: Kit) -> Result<PathBuf> {
    let Some(var) = &kit.facts().io_package_env else {
        bail!("kit {} has no I/O cell package", kit.technology());
    };
    std::env::var_os(var)
        .map(PathBuf::from)
        .with_context(|| format!("{var} is not set (run inside `nix develop`)"))
}

/// Builds the library of the I/O cells that the adapter of `r` instantiates, from the files the
/// row names in the I/O cell package of `kit`, into `dir`: `<module>_io.sclib`, and the Liberty
/// file next to it as `<module>_io.lib` (the timer reads it). The technology LEF is the one of
/// the kit table of `data`. Returns the library.
///
/// # Errors
/// The kit has no I/O package or no table, a file of the row is not in the package, or the
/// library does not build.
pub(crate) fn io_library(
    data: &RtlMacroData,
    kit: Kit,
    r: &rtl_bench::Replace,
    dir: &Path,
) -> Result<PathBuf> {
    let liberty = r
        .liberty
        .as_deref()
        .with_context(|| format!("{}: the row has no Liberty file", r.modules.join(", ")))?;
    io_library_of(data, kit, &r.modules[0], liberty, &r.lef, dir)
}

/// [`io_library`] for the files `liberty` and `lef` of the I/O cell package, named `module`.
///
/// # Errors
/// As [`io_library`].
pub(crate) fn io_library_of(
    data: &RtlMacroData,
    kit: Kit,
    module: &str,
    liberty: &str,
    lef: &[String],
    dir: &Path,
) -> Result<PathBuf> {
    let name = kit.technology();
    let k = data
        .kit
        .iter()
        .find(|k| k.name == name)
        .with_context(|| format!("{MACROS}: kit `{name}` is not in the data"))?;
    // The package comes first: a kit without I/O cells has no package to name its LEF folder.
    let pkg = io_package(kit)?;
    let lef_env = &kit.facts().lef_env;
    let orfs =
        PathBuf::from(std::env::var_os(lef_env).with_context(|| format!("{lef_env} is not set"))?);
    let tlef = orfs.join(&k.tech_lef);
    let file = |n: &str| -> Result<PathBuf> {
        let p = pkg.join(n);
        if !p.is_file() {
            bail!("{module}: the I/O package of {name} has no file {n}");
        }
        Ok(p)
    };
    let liberty = file(liberty)?;
    let lefs = lef.iter().map(|n| file(n)).collect::<Result<Vec<_>>>()?;
    std::fs::create_dir_all(dir)?;
    let sclib = dir.join(format!("{module}_io.sclib"));
    // The copy of a file of the store is read only: replace it.
    let copy = sclib.with_extension("lib");
    if copy.exists() {
        std::fs::remove_file(&copy)?;
    }
    std::fs::copy(&liberty, &copy).with_context(|| format!("copying {}", liberty.display()))?;
    if sclib.exists() {
        std::fs::remove_file(&sclib)?;
    }
    sc_libbuild::build_files_multi(
        std::slice::from_ref(&liberty),
        &tlef,
        &lefs,
        &sclib,
        &sc_libbuild::FitKnobs::default(),
        &kit_tech_rc(kit)?,
        &[],
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|d| {
        anyhow!(
            "{}: building the I/O library: {}",
            module,
            d.iter()
                .map(|d| format!("{} {}", d.code().as_str(), d.message))
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    Ok(sclib)
}

/// The cell of a parameter set: the module and the first 8 hex digits of the SHA-256 of the
/// parameters, so the name is the same on every run.
pub(crate) fn cell_name(module: &str, params: &[(String, String)]) -> String {
    let mut h = Sha256::new();
    for (n, v) in params {
        h.update(format!("{n}={v}\n"));
    }
    let hex = h.finalize().iter().take(4).fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("{module}_{hex}")
}

/// The ports of one elaboration of a module, as packed vectors.
fn ports_of(
    ex: &craft_frontend::exchange::Exchange,
    m: &craft_frontend::exchange::model::Module,
) -> Result<Vec<StubPort>> {
    use craft_frontend::exchange::model::{PortDir as D, Type};
    m.ports
        .iter()
        .map(|p| {
            let var = m
                .vars
                .get(usize::try_from(p.var)?)
                .with_context(|| format!("{}: port `{}` has no variable", m.def, p.name))?;
            let ty = ex.types.get(usize::try_from(var.ty)?);
            let Some(Type::Bits { width, .. }) = ty else {
                bail!(
                    "{}: port `{}` is not a packed vector, which a black box cannot bind (RTL0271)",
                    m.def,
                    p.name
                );
            };
            Ok(StubPort {
                name: p.name.clone(),
                dir: match p.dir {
                    D::In => PortDir::In,
                    D::Out => PortDir::Out,
                    D::InOut => PortDir::InOut,
                },
                width: *width,
            })
        })
        .collect()
}

/// The exchange of the job: its RTL read and elaborated by the worker.
fn exchange_of(runner: &Runner, job: &Job) -> Result<craft_frontend::exchange::Exchange> {
    let run = runner.read(job)?;
    if let Some(d) = run
        .diags
        .iter()
        .find(|d| d.severity() == craft_api::diag::Severity::Error)
    {
        bail!("reading the RTL: {} {}", d.code().as_str(), d.message);
    }
    let rtl = run.rtl.context("read left no RTL")?;
    let params: Vec<(String, String)> = job
        .parameters
        .iter()
        .filter_map(|p| p.split_once('='))
        .map(|(n, v)| (n.to_owned(), v.to_owned()))
        .collect();
    // The same reading as the sweep: the defaults of a synthesis read plus the variant's knobs.
    let mut opts = craft_frontend::exchange::bundle::SlangOptions {
        translate_off: true,
        synthesis_define: true,
        ..Default::default()
    };
    for (k, v) in &job.knobs {
        match (k.as_str(), v) {
            ("frontend.compat", craft_api::knob::KnobValue::Str(s)) if s == "vcs" => {
                opts.compat = craft_frontend::exchange::bundle::Compat::Vcs;
            }
            ("frontend.allow_use_before_declare", craft_api::knob::KnobValue::Bool(b)) => {
                opts.allow_use_before_declare = *b;
            }
            ("frontend.translate_off", craft_api::knob::KnobValue::Bool(b)) => {
                opts.translate_off = *b;
            }
            ("frontend.synthesis_define", craft_api::knob::KnobValue::Bool(b)) => {
                opts.synthesis_define = *b;
            }
            _ => {}
        }
    }
    let bytes = Worker::from_env()?.elaborate(&craft_frontend::slang::request(
        &rtl, &job.top, &params, &opts,
    ))?;
    // Not `exchange::read`: its checks stop at an expression the lowering cannot take yet, and
    // the parameter sets and ports of the macros are there all the same.
    serde_json::from_slice(&bytes).context("the exchange of the worker does not parse")
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIT: &str = r#"
[[kit]]
name = "sky130"
profile = "sky130-openram-v1"
tech_lef = "t.tlef"
halo_um = 2.0
channel_um = [80.0, 80.0]
power = "VPWR"
ground = "VGND"
"#;

    const ROW: &str = r#"
[[variant]]
id = "a.v"
[[variant.module]]
module = "ram"
[variant.module.stub]
reason = "r"
fixed_um2 = 1.0
per_bit_um2 = 0.0
bits = []
leakage_mw = 0.0
"#;

    #[test]
    fn the_data_parses_and_a_missing_value_is_an_error() {
        let ok = format!("{KIT}{ROW}");
        assert!(RtlMacroData::parse(&ok).is_ok());
        let e = RtlMacroData::parse(&ok.replace("leakage_mw = 0.0\n", "")).unwrap_err();
        assert!(
            format!("{e:#}").contains("missing field `leakage_mw`"),
            "{e:#}"
        );
        let e = RtlMacroData::parse(&ok.replace("reason = \"r\"", "reason = \" \"")).unwrap_err();
        assert!(format!("{e:#}").contains("a stub has no reason"), "{e:#}");
        let twice = format!("{ok}{ROW}");
        let e = RtlMacroData::parse(&twice).unwrap_err().to_string();
        assert_eq!(e, format!("{MACROS}: variant `a.v` is given twice"));
        let e = RtlMacroData::parse(&format!("{KIT}{KIT}{ROW}"))
            .unwrap_err()
            .to_string();
        assert_eq!(e, format!("{MACROS}: kit `sky130` is given twice"));
    }

    #[test]
    fn the_cell_name_follows_the_parameters_and_not_the_run() {
        let p = vec![("N".to_owned(), "32'd4".to_owned())];
        assert_eq!(cell_name("ram", &p), cell_name("ram", &p));
        assert_ne!(
            cell_name("ram", &p),
            cell_name("ram", &[("N".to_owned(), "32'd8".to_owned())])
        );
        assert!(cell_name("ram", &p).starts_with("ram_"));
    }

    #[test]
    fn an_ignored_parameter_makes_no_cell_of_its_own() {
        let text = format!("{KIT}{ROW}").replace(
            "module = \"ram\"\n",
            "module = \"ram\"\nignore_parameters = [\"data_t\"]\n",
        );
        let data = RtlMacroData::parse(&text).unwrap();
        let row = &data.variant[0].module[0];
        let params = |n: &str, t: &str| {
            vec![
                ("N".to_owned(), n.to_owned()),
                ("data_t".to_owned(), t.to_owned()),
            ]
        };
        let ports = |width| {
            vec![StubPort {
                name: "d_i".to_owned(),
                dir: PortDir::In,
                width,
            }]
        };
        let mut sets = ParameterSets::new();
        for (n, t, width) in [("4", "logic[7:0]", 8), ("4", "byte_t", 8), ("8", "x_t", 16)] {
            row.add_set(&mut sets, "ram", params(n, t), ports(width))
                .unwrap();
        }
        let kept: Vec<_> = sets.keys().map(|(_, p)| p.clone()).collect();
        let n = |v: &str| vec![("N".to_owned(), v.to_owned())];
        assert_eq!(kept, [n("4"), n("8")]);
        let e = row
            .add_set(&mut sets, "ram", params("4", "word_t"), ports(32))
            .unwrap_err()
            .to_string();
        assert!(e.ends_with("but their ports differ"), "{e}");
        let e = row
            .add_set(&mut sets, "ram", n("4"), ports(8))
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            format!("{MACROS}: ram has no parameter `data_t` to ignore")
        );
    }

    fn earl_grey_row() -> rtl_bench::Replace {
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = rtl_bench::Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let v = m
            .variant
            .into_iter()
            .find(|v| v.id == "opentitan.earlgrey")
            .unwrap();
        v.replace
            .into_iter()
            .find(|r| r.kit == "sky130" && r.liberty.is_some())
            .unwrap()
    }

    #[test]
    fn a_kit_without_an_io_package_or_table_has_no_io_library() {
        let data = RtlMacroData::builtin().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let e = io_library(&data, Kit::ASAP7, &earl_grey_row(), dir.path())
            .unwrap_err()
            .to_string();
        assert_eq!(e, format!("{MACROS}: kit `asap7` is not in the data"));
        assert_eq!(
            io_package(Kit::ASAP7).unwrap_err().to_string(),
            "kit asap7 has no I/O cell package"
        );
    }

    #[test]
    fn the_io_library_has_the_pad_cells_and_the_liberty_next_to_it() {
        for var in ["SC_SKY130_IO", "SC_ORFS"] {
            if std::env::var_os(var).is_none() {
                eprintln!("skipped: {var} is not set (nix develop .#synth)");
                return;
            }
        }
        let data = RtlMacroData::builtin().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let row = earl_grey_row();
        // A second run replaces the read only copy of the first.
        io_library(&data, Kit::SKY130, &row, dir.path()).unwrap();
        let lib = io_library(&data, Kit::SKY130, &row, dir.path()).unwrap();
        assert_eq!(lib, dir.path().join("prim_pad_wrapper_io.sclib"));
        assert!(lib.is_file());
        let liberty = std::fs::read_to_string(lib.with_extension("lib")).unwrap();
        assert!(liberty.contains("cell (\"sky130_ef_io__gpiov2_pad_wrapped\")"));
        // The library holds the digital and the analog pad.
        let bytes = std::fs::read(&lib).unwrap();
        for cell in [
            "sky130_ef_io__gpiov2_pad_wrapped",
            "sky130_ef_io__analog_pad",
        ] {
            let n = cell.as_bytes();
            assert!(bytes.windows(n.len()).any(|w| w == n), "{cell}");
        }
        // A file that the package does not have is named.
        let mut bad = row;
        bad.lef.push("sky130_ef_io__nothing.lef".to_owned());
        let e = io_library(&data, Kit::SKY130, &bad, dir.path())
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "prim_pad_wrapper: the I/O package of sky130 has no file sky130_ef_io__nothing.lef"
        );
    }

    #[test]
    fn every_macro_of_the_manifest_has_exactly_one_row() {
        let data = RtlMacroData::builtin().unwrap();
        let path = crate::xtask_dir()
            .join("..")
            .join("bench/corpus/rtl-bench.toml");
        let m = rtl_bench::Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        data.check_against(&m).unwrap();
        // A module without a row, and a row without a module, are refused.
        let mut cut = m.clone();
        cut.variant[0].macros.push(rtl_bench::Macro {
            module: "extra_ram".into(),
            model: "m.sv".into(),
        });
        let e = data.check_against(&cut).unwrap_err().to_string();
        assert!(e.ends_with("has no row for the macro `extra_ram`"), "{e}");
        let mut fewer = m.clone();
        fewer.variant[0].macros.pop();
        let e = data.check_against(&fewer).unwrap_err().to_string();
        assert!(e.contains("which is no macro of the manifest"), "{e}");
    }

    #[test]
    #[ignore = "needs the slang worker (SC_WORKERS, nix develop .#synth), which the default shell of CI does not set"]
    fn the_ports_come_from_the_worker_for_each_parameter_set() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("m.sv");
        std::fs::write(
            &src,
            "module m #(parameter int W = 8) (input logic clk, input logic [W-1:0] d_i, \
             output logic [W-1:0] q_o, inout wire pad_io);\n assign q_o = d_i;\nendmodule\n\
             module top (input logic clk, input logic [7:0] a, input logic [11:0] b, \
             output logic [7:0] x, output logic [11:0] y, inout wire p, inout wire r);\n \
             m #(8) u0 (.clk(clk), .d_i(a), .q_o(x), .pad_io(p));\n \
             m #(12) u1 (.clk(clk), .d_i(b), .q_o(y), .pad_io(r));\nendmodule\n",
        )
        .unwrap();
        let job = Job {
            sources: vec![src],
            headers: Vec::new(),
            include_dirs: Vec::new(),
            defines: Vec::new(),
            roots: vec![format!("T={}", dir.path().display())],
            unit: "single".to_owned(),
            top: vec!["top".to_owned()],
            parameters: Vec::new(),
            knobs: Vec::new(),
            library: None,
            vhdl_library: None,
        };
        let ex = exchange_of(&Runner::new().unwrap(), &job).unwrap();
        let mut widths = Vec::new();
        for m in ex.modules.iter().filter(|m| m.def == "m") {
            let ports = ports_of(&ex, m).unwrap();
            let names: Vec<(&str, PortDir)> =
                ports.iter().map(|p| (p.name.as_str(), p.dir)).collect();
            assert_eq!(
                names,
                [
                    ("clk", PortDir::In),
                    ("d_i", PortDir::In),
                    ("q_o", PortDir::Out),
                    ("pad_io", PortDir::InOut)
                ]
            );
            widths.push(ports[1].width);
            assert_eq!(ports[1].width, ports[2].width);
        }
        widths.sort_unstable();
        assert_eq!(widths, [8, 12]);
    }
}
