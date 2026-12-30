//! The tables of the reference synthesis: the libraries and designs of
//! `bench/reference/synth.toml` (`Config`), the sources and options of a design (`inputs`) and
//! the filled script of a design (`prepare_script`, `run_script`). Shared by the reference
//! commands, the corpus tools and the kit loaders.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::proc::yosys;

/// The script, relative to the workspace root.
pub(crate) const SCRIPT: &str = "bench/reference/synth.ys";
const GOLDEN_MAP: &str = "bench/reference/golden_map.v";
/// The library and design entries, relative to the workspace root.
pub(crate) const CONFIG: &str = "bench/reference/synth.toml";

#[derive(Debug, Clone, Deserialize)]
pub struct Cell {
    pub cell: String,
    pub pin: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Library {
    pub liberty: String,
    /// The Liberty file of each further corner of the library, by corner name (`ss`, `ff`),
    /// next to `liberty` in the kit folder.
    #[serde(default)]
    pub corners: BTreeMap<String, String>,
    pub dont_use: Vec<String>,
    pub tiehi: Cell,
    pub tielo: Cell,
    pub driving_cell: String,
    pub load_ff: f64,
    /// The buffers of the stage `buffer` (`opt.buffers`) in the corpus flow.
    #[serde(default)]
    pub buffers: Vec<String>,
    /// The row site of the trial placement of the stage `buffer` (`synth.wire.site`).
    #[serde(default)]
    pub site: Option<String>,
    /// The I/O pin layers of the left and right edges of that trial placement
    /// (`synth.wire.io_layers_horizontal`); the kit data says how they were chosen.
    #[serde(default)]
    pub io_layers_horizontal: Vec<String>,
    /// The I/O pin layers of the bottom and top edges (`synth.wire.io_layers_vertical`).
    #[serde(default)]
    pub io_layers_vertical: Vec<String>,
    /// The well tap cell of `floorplan.tapcells` in `bench corpus pnr`.
    #[serde(default)]
    pub tap_master: Option<String>,
    /// The tap distance of `floorplan.tapcells` in microns.
    #[serde(default)]
    pub tap_distance_um: Option<f64>,
    /// The end cap cell of `floorplan.tapcells`; none: no end caps.
    #[serde(default)]
    pub tap_endcap_master: Option<String>,
    /// The filler cells of `finish.fillers` in `bench corpus pnr`; none: no row is filled.
    #[serde(default)]
    pub fill_masters: Vec<String>,
    /// The decap cells of `finish.fillers`; none: no decap cells.
    #[serde(default)]
    pub decap_masters: Vec<String>,
    /// The layer map of `io.write_gds` in `bench corpus pnr`, relative to `flow/platforms` of
    /// `SC_ORFS`; none: no stream is written.
    #[serde(default)]
    pub gds_layer_map: Option<String>,
    /// The cell stream files of `io.write_gds`, relative to `flow/platforms` of `SC_ORFS`.
    #[serde(default)]
    pub gds_cells: Vec<String>,
    /// The power grid of `bench corpus pnr`; none: the flow builds no grid.
    #[serde(default)]
    pub pdn: Option<crate::pulp::kit::PdnKit>,
    /// The buffers of `cts.build` in `bench corpus pnr` (`cts.cells`); none: the kit has no
    /// clock tree data and the flow stops after placement.
    #[serde(default)]
    pub cts_cells: Vec<String>,
    /// The slew limit of the clock nets in ps (`cts.max_slew_ps`); none: the knob stays unset.
    #[serde(default)]
    pub cts_max_slew_ps: Option<f64>,
    /// The `GCell` side of `route.global` in `bench corpus pnr` in microns; none: no routing.
    #[serde(default)]
    pub route_tile_um: Option<f64>,
    /// The lowest routing layer of `route.global`.
    #[serde(default)]
    pub route_min_layer: Option<String>,
    /// The highest routing layer of `route.global`.
    #[serde(default)]
    pub route_max_layer: Option<String>,
    /// The capacity reserve of `route.global` (`route.estimate.reserve_*`).
    #[serde(default)]
    pub route_reserve: Option<crate::pulp::kit_wire::ReserveKit>,
    /// The target density of the global placements of `bench corpus pnr`
    /// (`place.global.target_density`).
    #[serde(default)]
    pub place_density: Option<f64>,
    /// The error of the first timer at the role nets of the arithmetic regions on this kit, in ps
    /// (`datapath.timer_error`; design page `timer-error`).
    #[serde(default)]
    pub datapath_timer_error_ps: Option<f64>,
    /// The cells that stand in for the driver and the load of a corpus constraint file.
    #[serde(default)]
    pub reference: Option<ReferenceCells>,
    /// The signal estimate of a timing flow with a wire model (`wire.signal_*` knobs).
    #[serde(default)]
    pub wire_signal: Option<crate::pulp::kit::WireRcRow>,
    /// The clock estimate of a timing flow with a wire model (`wire.clock_*` knobs).
    #[serde(default)]
    pub wire_clock: Option<crate::pulp::kit::WireRcRow>,
    /// The signal estimate that the corpus flow takes in place of `wire_signal`: the platform
    /// resistance, and no capacitance, so that the table of the kit by net length gives it.
    /// None: the flow takes `wire_signal`.
    #[serde(default)]
    pub flow_wire_signal: Option<crate::pulp::kit::FlowSignalRow>,
    /// The clock estimate of the corpus flow; see `flow_wire_signal`.
    #[serde(default)]
    pub flow_wire_clock: Option<crate::pulp::kit::WireRcRow>,
    /// The via resistance of the cut layers (`lib.build` `via_rc`), for a technology LEF
    /// without `RESISTANCE` on its cut layers (the sky130 one).
    #[serde(default)]
    pub via_rc: Vec<crate::pulp::kit::ViaRcRow>,
    /// The ORFS settings of the reference flow for this kit (`[library.<name>.orfs.<VARIABLE>]`).
    #[serde(default)]
    pub orfs: BTreeMap<String, crate::pulp::kit::OrfsRow>,
}

/// The reference inverter of a library: the driving cell of the input ports and, with
/// `fanout`, the load of the output ports (`fanout` times its input capacitance).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceCells {
    pub cell: String,
    pub input_pin: String,
    pub output_pin: String,
    pub fanout: u32,
}

/// The source of a design in a frontend corpus manifest (`bench/frontend/*.toml`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestRef {
    /// The manifest, relative to the workspace root.
    pub file: String,
    /// The `id` of the design in it. Its sources, include directories, defines, compilation
    /// unit and parameters are the ones of the frontend corpus.
    pub id: String,
}

/// A source replaced by another file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replace {
    pub from: String,
    pub to: String,
}

/// A text replacement in one source of a design. The file is copied with the replacement into the
/// output folder and read from there; the original stays as fetched.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    /// The source, as listed (before `BENCH/` and root resolution).
    pub file: String,
    /// Text that occurs exactly once in the file.
    pub from: String,
    pub to: String,
}

/// A design of `synth.toml`. A design either names a corpus manifest entry (`manifest`) or lists
/// its own sources; a path starts with `BENCH/` for a file under `bench/frontend`, else it is
/// relative to the root.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Design {
    pub library: String,
    pub top: String,
    pub target_ps: u64,
    /// The environment variable of the nix input that holds the sources; the workspace root
    /// when absent. A `manifest` design takes the root of its manifest.
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub manifest: Option<ManifestRef>,
    /// A variant of the corpus (`bench/corpus/rtl-bench.toml`, the package `SC_RTL_BENCH`): its
    /// file list, include directories, defines and the Slang options of the package and of the
    /// variant are the sources and options of the design. `top` and `target_ps` stay here (a test
    /// checks them against the variant).
    #[serde(default)]
    pub pulp: Option<String>,
    /// The modules the script keeps as black boxes (memory macros), as Yosys selection names
    /// (`blackbox N:<pattern>`), the `macros` of the corpus variant.
    #[serde(default)]
    pub blackbox: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub include_dirs: Vec<String>,
    /// Macro definitions, `NAME` or `NAME=VALUE`.
    #[serde(default)]
    pub defines: Vec<String>,
    /// Parameter overrides of the top module, `NAME=VALUE` (`-G`).
    #[serde(default)]
    pub parameters: Vec<String>,
    #[serde(default)]
    pub single_unit: bool,
    /// Sources replaced by a file of the repository (`from` as listed, `to` relative to the
    /// workspace root).
    #[serde(default)]
    pub replace: Vec<Replace>,
    /// Replacements in sources, for constructs the Yosys frontend does not read.
    #[serde(default)]
    pub patches: Vec<Patch>,
    /// Further `read_slang` options, verbatim.
    #[serde(default)]
    pub slang_options: Vec<String>,
    /// The reset ports of the sequential equivalence check, `port=level`.
    #[serde(default)]
    pub reset: Vec<String>,
    /// The clock ports of the sequential equivalence check of a design that `bench/designs.toml`
    /// does not list (the smoke design). A listed design takes its clocks from there, and a
    /// design with both is an error.
    #[serde(default)]
    pub clocks: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub library: BTreeMap<String, Library>,
    pub design: BTreeMap<String, Design>,
}

/// The files and paths that fill the fields of the script.
pub struct Paths<'a> {
    pub sources: &'a [PathBuf],
    /// The `read_slang` options after `--top`: include directories, defines, parameters.
    pub options: &'a [String],
    pub lib: &'a Path,
    pub constr_file: &'a Path,
    pub out: &'a Path,
    pub golden_map: &'a Path,
}

/// The text of the constraint file of `abc -constr`.
pub fn constr_text(lib: &Library) -> String {
    format!(
        "set_driving_cell {}\nset_load {}\n",
        lib.driving_cell, lib.load_ff
    )
}

/// The sources and `read_slang` options of a design.
#[derive(Debug)]
pub struct Inputs {
    pub sources: Vec<PathBuf>,
    pub options: Vec<String>,
    /// The headers the sources reach by `include` (found for a corpus list).
    pub headers: Vec<PathBuf>,
}

/// The directory of the nix input named by environment variable `var`.
pub(crate) fn env_dir(var: &str) -> Result<PathBuf> {
    let v = std::env::var_os(var)
        .with_context(|| format!("{var} is not set (run inside `nix develop .#ref`)"))?;
    let p = PathBuf::from(v);
    if !p.is_dir() {
        bail!("{var} = {} is not a directory", p.display());
    }
    Ok(p)
}

/// The host paths and the `read_slang` options of `design`. `env` gives the directory of a
/// nix input by its variable.
pub fn inputs(
    root: &Path,
    design: &Design,
    env: &dyn Fn(&str) -> Result<PathBuf>,
    scratch: &Path,
) -> Result<Inputs> {
    if let Some(id) = &design.pulp {
        return pulp_inputs(root, id);
    }
    let bench = root.join("bench/frontend");
    let (base, entries, include_dirs, defines, parameters, single_unit) = match &design.manifest {
        Some(r) => {
            let text = std::fs::read_to_string(root.join(&r.file))
                .with_context(|| format!("cannot read {}", r.file))?;
            let m = crate::corpus::Manifest::parse(&text)?;
            let d = m
                .design
                .iter()
                .find(|d| d.id == r.id)
                .with_context(|| format!("{}: no design `{}`", r.file, r.id))?;
            let entries: Vec<String> = m.rtl.sources.iter().chain(&d.sources).cloned().collect();
            let parameters: Vec<String> = m
                .rtl
                .parameters
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            (
                env(&m.root)?,
                entries,
                m.rtl.include_dirs.clone(),
                m.rtl.defines.clone(),
                parameters,
                m.rtl.compilation_unit == "single",
            )
        }
        None => (
            match &design.root {
                Some(v) => env(v)?,
                None => root.to_path_buf(),
            },
            design.sources.clone(),
            design.include_dirs.clone(),
            design.defines.clone(),
            design.parameters.clone(),
            design.single_unit,
        ),
    };
    let host = |e: &String| crate::corpus::host_path(&base, &bench, e);
    let mut options = Vec::new();
    if single_unit {
        options.push("--single-unit".to_owned());
    }
    for d in &include_dirs {
        options.push(format!("-I {}", host(d).display()));
    }
    for d in &defines {
        options.push(format!("-D {d}"));
    }
    for p in &parameters {
        options.push(format!("-G {p}"));
    }
    options.extend(design.slang_options.iter().cloned());
    let mut sources = Vec::new();
    for e in &entries {
        let path = match design.replace.iter().find(|r| r.from == *e) {
            Some(r) => root.join(&r.to),
            None => host(e),
        };
        let patches: Vec<&Patch> = design.patches.iter().filter(|p| p.file == *e).collect();
        if patches.is_empty() {
            sources.push(path);
            continue;
        }
        let mut text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        for p in patches {
            if text.matches(&p.from).count() != 1 {
                bail!("{e}: the patch text `{}` is not found exactly once", p.from);
            }
            text = text.replacen(&p.from, &p.to, 1);
        }
        let dir = scratch.join("patched");
        std::fs::create_dir_all(&dir)?;
        let copy = dir.join(e.replace('/', "_"));
        std::fs::write(&copy, text)?;
        sources.push(copy);
    }
    Ok(Inputs {
        sources,
        options,
        headers: Vec::new(),
    })
}

/// The sources and options of the corpus variant `id`: the files of its list (a source the corpus
/// reads from a copy, a `[[source]]` row of `bench/corpus/rtl-bench-overlay.toml`, is the copy),
/// then the options that `read_slang` gets for every variant (`rtl_bench::Variant::read_slang_args`)
/// and `-I` and `-D` of the list.
fn pulp_inputs(root: &Path, id: &str) -> Result<Inputs> {
    use crate::pulp::{filelist, rtl_bench};
    let pkg = crate::pulp::set::package()?;
    let v = rtl_bench::variant_of(root, id)?;
    let mut list = v.file_list(&pkg)?;
    filelist::replace_sources_of(
        rtl_bench::OVERLAY,
        &mut list,
        &v.source_copy_replaces(),
        &pkg,
        &root.join(filelist::CORPUS_DIR),
        &v.id,
    )?;
    let mut options = v.read_slang_args();
    options.extend(
        list.include_dirs
            .iter()
            .map(|d| format!("-I {}", d.display())),
    );
    options.extend(list.defines.iter().map(|d| format!("-D {d}")));
    let headers = filelist::headers(&list)?;
    Ok(Inputs {
        sources: list.sources,
        options,
        headers,
    })
}

/// The script with every `{field}` replaced. A field left over is an error.
pub fn fill(template: &str, design: &Design, lib: &Library, paths: &Paths) -> Result<String> {
    let join = |v: &[String]| v.join(" ");
    let sources: Vec<String> = paths
        .sources
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let dont_use: Vec<String> = lib
        .dont_use
        .iter()
        .map(|c| format!("-dont_use {c}"))
        .collect();
    let fields = [
        ("sources", join(&sources)),
        ("top", design.top.clone()),
        ("options", join(paths.options)),
        ("lib", paths.lib.display().to_string()),
        ("dont_use_flags", join(&dont_use)),
        ("target_ps", design.target_ps.to_string()),
        ("constr_file", paths.constr_file.display().to_string()),
        ("tiehi_cell", lib.tiehi.cell.clone()),
        ("tiehi_pin", lib.tiehi.pin.clone()),
        ("tielo_cell", lib.tielo.cell.clone()),
        ("tielo_pin", lib.tielo.pin.clone()),
        ("out", paths.out.display().to_string()),
        ("golden_map", paths.golden_map.display().to_string()),
        (
            "blackbox_cmds",
            design
                .blackbox
                .iter()
                .map(|b| format!("blackbox N:{b}"))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    ];
    // Comment lines document the script and may name fields; only commands are filled.
    let mut text = String::new();
    for line in template.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let mut l = line.to_owned();
        for (name, value) in &fields {
            l = l.replace(&format!("{{{name}}}"), value);
        }
        if let Some(i) = l.find('{') {
            bail!("unfilled field in the script near `{}`", &l[i..]);
        }
        text.push_str(&l);
        text.push('\n');
    }
    Ok(text)
}

/// A script filled for one design, written to `dir/synth.ys` but not run.
pub(crate) struct Prepared<'a> {
    pub design: &'a Design,
    pub lib_file: PathBuf,
    /// The filled script text.
    pub script: String,
    pub script_file: PathBuf,
    /// The source files the script reads.
    pub sources: Vec<PathBuf>,
    /// The headers the sources reach.
    pub headers: Vec<PathBuf>,
    /// The text of the constraint file of `abc -constr` (written to `dir/constr.txt`).
    pub constr: String,
    /// The golden map file the script reads.
    pub golden_map: PathBuf,
}

/// Runs the script `script_rel` for design `name` into `out` and returns the design and the
/// path of its Liberty file.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_script<'a>(
    root: &Path,
    bin: &Path,
    cfg: &'a Config,
    name: &str,
    script_rel: &str,
    lib_root: &Path,
    dir: &Path,
    out: &Path,
) -> Result<(&'a Design, PathBuf)> {
    let p = prepare_script(root, cfg, name, script_rel, lib_root, dir, out)?;
    yosys(bin, &["-q", "-s", &p.script_file.display().to_string()])?;
    Ok((p.design, p.lib_file))
}

/// Fills the script `script_rel` for design `name` (netlist to `out`) and writes it, and the
/// constraint file, into `dir`.
pub(crate) fn prepare_script<'a>(
    root: &Path,
    cfg: &'a Config,
    name: &str,
    script_rel: &str,
    lib_root: &Path,
    dir: &Path,
    out: &Path,
) -> Result<Prepared<'a>> {
    let design = cfg
        .design
        .get(name)
        .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
    let lib = cfg
        .library
        .get(&design.library)
        .with_context(|| format!("{CONFIG}: no library `{}`", design.library))?;
    let lib_file = lib_root.join(&lib.liberty);
    if !lib_file.is_file() {
        bail!("{} does not exist", lib_file.display());
    }
    let constr_file = dir.join("constr.txt");
    let constr = constr_text(lib);
    std::fs::write(&constr_file, &constr)?;
    let Inputs {
        sources,
        options,
        headers,
    } = inputs(root, design, &env_dir, dir)?;
    let template = std::fs::read_to_string(root.join(script_rel))
        .with_context(|| format!("cannot read {script_rel}"))?;
    let golden_map = root.join(GOLDEN_MAP);
    let script = fill(
        &template,
        design,
        lib,
        &Paths {
            sources: &sources,
            options: &options,
            lib: &lib_file,
            constr_file: &constr_file,
            out,
            golden_map: &golden_map,
        },
    )?;
    let script_file = dir.join("synth.ys");
    std::fs::write(&script_file, &script)?;
    Ok(Prepared {
        design,
        lib_file,
        script,
        script_file,
        sources,
        headers,
        constr,
        golden_map,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        toml::from_str(include_str!("../../../bench/reference/synth.toml")).unwrap()
    }

    fn workspace() -> PathBuf {
        crate::xtask_dir().join("..")
    }

    #[test]
    fn ibex_inputs_come_from_the_manifest_with_the_clock_gate_and_the_patch() {
        let cfg = config();
        let nix = tempfile::tempdir().unwrap();
        let rtl = nix.path().join("rtl");
        std::fs::create_dir_all(&rtl).unwrap();
        std::fs::write(
            rtl.join("ibex_top.sv"),
            "a\nlogic unused_scramble_inputs = x;\nb\n",
        )
        .unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let env = |v: &str| {
            assert_eq!(v, "SC_IBEX");
            Ok(nix.path().to_path_buf())
        };
        let got = inputs(
            &workspace(),
            &cfg.design["ibex-small"],
            &env,
            scratch.path(),
        )
        .unwrap();
        let patched = scratch.path().join("patched/rtl_ibex_top.sv");
        assert_eq!(
            std::fs::read_to_string(&patched).unwrap(),
            "a\nlogic unused_scramble_inputs; assign unused_scramble_inputs = x;\nb\n"
        );
        assert!(got.sources.contains(&patched), "{:?}", got.sources);
        assert!(!got.sources.contains(&nix.path().join("rtl/ibex_top.sv")));
        let gate = workspace().join("bench/reference/ibex/prim_clock_gating.sv");
        assert!(got.sources.contains(&gate), "{:?}", got.sources);
        assert!(
            got.sources
                .iter()
                .all(|p| !p.ends_with("bench/frontend/ibex/prim_clock_gating.sv"))
        );
        let prim = nix.path().join("vendor/lowrisc_ip/ip/prim/rtl");
        for want in [
            "--single-unit".to_owned(),
            "-D SYNTHESIS".to_owned(),
            "-G RV32M=ibex_pkg::RV32MFast".to_owned(),
            "-G MHPMCounterNum=0".to_owned(),
            format!("-I {}", prim.display()),
        ] {
            assert!(got.options.contains(&want), "{want}: {:?}", got.options);
        }
    }

    #[test]
    fn a_patch_that_does_not_match_once_is_an_error() {
        let cfg = config();
        let nix = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(nix.path().join("rtl")).unwrap();
        std::fs::write(nix.path().join("rtl/ibex_top.sv"), "no such text\n").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let env = |_: &str| Ok(nix.path().to_path_buf());
        let e = inputs(
            &workspace(),
            &cfg.design["ibex-small"],
            &env,
            scratch.path(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("rtl/ibex_top.sv") && e.contains("not found exactly once"),
            "{e}"
        );
    }

    #[test]
    fn fifo_inputs_have_the_parameters_defines_and_include_directory() {
        let cfg = config();
        let nix = tempfile::tempdir().unwrap();
        let env = |v: &str| {
            assert_eq!(v, "SC_COMMON_CELLS");
            Ok(nix.path().to_path_buf())
        };
        let scratch = tempfile::tempdir().unwrap();
        let got = inputs(
            &workspace(),
            &cfg.design["cdc-fifo-gray"],
            &env,
            scratch.path(),
        )
        .unwrap();
        assert_eq!(
            got.sources.last(),
            Some(&nix.path().join("src/cdc_fifo_gray.sv"))
        );
        assert_eq!(
            got.options,
            [
                format!("-I {}", nix.path().join("include").display()),
                "-D COMMON_CELLS_ASSERTS_OFF".to_owned(),
                "-G WIDTH=8".to_owned(),
                "-G LOG_DEPTH=3".to_owned(),
            ]
        );
    }

    #[test]
    fn constraint_file_has_the_two_lines() {
        let cfg = config();
        assert_eq!(
            constr_text(&cfg.library["sky130_hd"]),
            "set_driving_cell sky130_fd_sc_hd__buf_2\nset_load 10\n"
        );
    }

    fn filled(template: &str) -> Result<String> {
        let cfg = config();
        let d = &cfg.design["mac4"];
        let l = &cfg.library[&d.library];
        fill(
            template,
            d,
            l,
            &Paths {
                sources: &[PathBuf::from("/s/a.sv")],
                options: &["-G N=3".to_owned()],
                lib: Path::new("/l/x.lib"),
                constr_file: Path::new("/c.txt"),
                out: Path::new("/o.v"),
                golden_map: Path::new("/m.v"),
            },
        )
    }

    #[test]
    fn unknown_field_is_an_error() {
        let e = filled("read {nope}\n").unwrap_err().to_string();
        assert!(e.contains("unfilled field") && e.contains("{nope}"), "{e}");
    }

    #[test]
    fn checked_in_script_fills_completely() {
        let text = filled(include_str!("../../../bench/reference/synth.ys")).unwrap();
        assert!(
            text.contains("read_slang /s/a.sv --top mac4 -G N=3\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "abc -D 2000 -constr /c.txt -liberty /l/x.lib -dont_use sky130_fd_sc_hd__probe_p_8"
            ),
            "{text}"
        );
        assert!(
            text.contains("-dont_use sky130_fd_sc_hd__lpflow_bleeder_1 "),
            "{text}"
        );
        assert!(text.contains("hilomap -singleton -hicell sky130_fd_sc_hd__conb_1 HI -locell sky130_fd_sc_hd__conb_1 LO\n"), "{text}");
        assert!(text.ends_with("write_verilog -noattr /o.v\n"), "{text}");
        assert!(!text.contains('#'));
    }
}
