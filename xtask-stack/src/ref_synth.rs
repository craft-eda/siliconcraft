//! `cargo xtask bench ref-synth`: runs the reference synthesis script on a sky130 design and
//! reports area and cell count.
//!
//! The script is `bench/reference/synth.ys`, its inputs are in `bench/reference/synth.toml`.
//! Yosys (ISC, `SC_YOSYS`) runs as a separate process from `nix develop .#ref`, never linked.
//! The smoke design is synthesised twice; the two netlists must be byte-identical and the
//! area and the cell count must be the expected ones. kepler-formal (`SC_KEPLER`) then checks
//! the two netlists against each other, which proves that the pinned binary runs. Last, the
//! golden form of the RTL (`bench/reference/golden.ys`) is checked against the netlist with the
//! sequential check (`-v sec`), with a negative control.
//!
//! The pinned gate-level designs (`--design`, module `ref_designs`) use the same script, inputs
//! and helpers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The script, relative to the workspace root.
pub(crate) const SCRIPT: &str = "bench/reference/synth.ys";
/// The script of the golden form of the RTL and its gate map, relative to the workspace root.
pub(crate) const GOLDEN: &str = "bench/reference/golden.ys";
const GOLDEN_MAP: &str = "bench/reference/golden_map.v";
/// The library and design entries, relative to the workspace root.
pub(crate) const CONFIG: &str = "bench/reference/synth.toml";
/// The design of the smoke test.
const SMOKE: &str = "mac4";
/// Cell count and area (um^2) of the smoke design as the pinned Yosys 0.70 maps it with the
/// pinned sky130 Liberty file. They change only with the pinned tools, library or script.
const EXPECTED_CELLS: u64 = 123;
const EXPECTED_AREA: &str = "1182.384000";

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
    pub route_reserve: Option<crate::place_eval::ReserveKit>,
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
    /// A variant of the PULP corpus (`bench/corpus/pulp.toml`, the package `SC_PULP_BENCH`): its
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
    /// The headers the sources reach by `include` (only a PULP corpus list has them found).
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

/// The sources and options of the PULP corpus variant `id`: the files of its list (a source the
/// corpus reads from a copy, `bench/corpus/pulp-replace.toml`, is the copy), then the options that
/// the package passes to `read_slang` for every variant (`slang_args::PACKAGE_ARGS`), those of the
/// variant, and `-I` and `-D` of the list.
fn pulp_inputs(root: &Path, id: &str) -> Result<Inputs> {
    use crate::pulp::{filelist, manifest, slang_args};
    let pkg = crate::pulp::package()?;
    let text = std::fs::read_to_string(root.join(manifest::MANIFEST))
        .with_context(|| format!("cannot read {}", manifest::MANIFEST))?;
    let m = manifest::Manifest::parse(&text)?;
    let v = m
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{}: no variant `{id}`", manifest::MANIFEST))?;
    let dir = v.package_dir(&pkg)?;
    let file = dir.join("filelist.f");
    let mut list = filelist::parse(
        &std::fs::read_to_string(&file)
            .with_context(|| format!("cannot read {}", file.display()))?,
        &dir,
    )?;
    filelist::replace_sources(
        &mut list,
        &filelist::replacements()?,
        &pkg,
        &root.join(filelist::CORPUS_DIR),
        &v.id,
    )?;
    let mut options: Vec<String> = slang_args::PACKAGE_ARGS
        .iter()
        .map(|a| (*a).to_owned())
        .chain(v.slang_args.iter().cloned())
        .collect();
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

/// The cell count and the chip area as printed by `stat -liberty` for the top module.
pub fn parse_stat(report: &str) -> Option<(u64, String)> {
    let mut cells = None;
    let mut area = None;
    for l in report.lines() {
        let t = l.trim();
        // `123 1.18E+03 cells`: the count, the area in scientific form, `cells`.
        if t.ends_with(" cells")
            && let Some(first) = t.split_whitespace().next()
            && let Ok(n) = first.parse::<u64>()
        {
            cells = Some(n);
        }
        if let Some(rest) = t.strip_prefix("Chip area for module")
            && let Some((_, a)) = rest.rsplit_once(':')
            && a.trim().parse::<f64>().is_ok()
        {
            area = Some(a.trim().to_owned());
        }
    }
    Some((cells?, area?))
}

/// Runs `yosys -q -p <script>` and returns the standard output.
pub(crate) fn yosys(bin: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        bail!(
            "yosys exited with {}:\n{text}{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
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

/// The commands of the ABC script that Yosys 0.70 writes to `abc.script` for
/// `abc -D <ps> -constr <file> -liberty <lib>` (read with `abc -nocleanup -showtmp` on the smoke
/// design; `{D}` is `-D <ps>`). The lines before `strash` read the netlist, the library
/// and the constraint file.
const ABC_FULL: [&str; 17] = [
    "strash",
    "&get -n",
    "&fraig -x",
    "&put",
    "scorr",
    "dc2",
    "dretime",
    "retime -o {D}",
    "strash",
    "&get -n",
    "&dch -f",
    "&nf {D}",
    "&put",
    "buffer",
    "upsize {D}",
    "dnsize {D}",
    "stime -p",
];

/// The commands of [`ABC_FULL`] up to and including the `&put` that follows `&nf`: the mapping,
/// before buffering and sizing.
fn abc_cut_len() -> usize {
    let nf = ABC_FULL
        .iter()
        .position(|c| c.starts_with("&nf"))
        .unwrap_or(0);
    nf + 1
        + ABC_FULL[nf..]
            .iter()
            .position(|c| *c == "&put")
            .unwrap_or(0)
}

/// The text of the ABC commands for `-script +`: commas for blanks, `;` between commands, the
/// first `n` of [`ABC_FULL`] with `{D}` as `-D <ps>`.
fn abc_script_text(n: usize, ps: &str) -> String {
    ABC_FULL[..n]
        .iter()
        .map(|c| c.replace("{D}", &format!("-D {ps}")).replace(' ', ","))
        .collect::<Vec<_>>()
        .join(";")
}

/// The script `script` (the filled reference script) with its `abc` call cut after the mapping:
/// the same `-D`, `-constr` and `-liberty`, and the script of ABC that Yosys runs for them
/// ([`ABC_FULL`]) cut after the `&put` of the mapping, so without `buffer`, `upsize` and
/// `dnsize`. The rest of the script
/// stays, so the netlist is the mapped netlist before buffering and sizing.
///
/// # Errors
/// The script has not exactly one `abc` call, or the call has `-script` or lacks `-constr`.
pub(crate) fn before_buffering(script: &str) -> Result<String> {
    let mut found = 0;
    let mut text = String::new();
    for line in script.lines() {
        let mut words = line.split_whitespace();
        if words.next() == Some("abc") {
            found += 1;
            let args: Vec<&str> = words.collect();
            if args.contains(&"-script") || !args.contains(&"-constr") {
                bail!("the abc call has -script or no -constr: `{line}`");
            }
            let d = args
                .iter()
                .position(|a| *a == "-D")
                .and_then(|i| args.get(i + 1))
                .with_context(|| format!("the abc call has no -D: `{line}`"))?;
            text.push_str(line.trim_end());
            text.push_str(" -script +");
            text.push_str(&abc_script_text(abc_cut_len(), d));
        } else {
            text.push_str(line);
        }
        text.push('\n');
    }
    if found != 1 {
        bail!("the script has {found} abc calls, expected one");
    }
    Ok(text)
}

/// Runs the reference script for design `name` a second time, with its `abc` call cut after the
/// mapping ([`before_buffering`]), writing the netlist to `out`. The files go to `dir`, which
/// must not be the folder of the full run.
pub(crate) fn run_before_buffering(
    root: &Path,
    bin: &Path,
    cfg: &Config,
    name: &str,
    lib_root: &Path,
    dir: &Path,
    out: &Path,
) -> Result<()> {
    let p = prepare_script(root, cfg, name, SCRIPT, lib_root, dir, out)?;
    std::fs::write(&p.script_file, before_buffering(&p.script)?)?;
    yosys(bin, &["-q", "-s", &p.script_file.display().to_string()])?;
    Ok(())
}

/// The ABC script of the ORFS synthesis stage, relative to the flow scripts (`SC_ORFS`).
pub(crate) const ORFS_ABC_SCRIPT: &str = "flow/scripts/abc_speed.script";

/// The ABC commands of `abc_speed.script` that take a delay target, with the flag that gives it
/// (`&nf -h`, `upsize -h`, `dnsize -h` of the pinned `yosys-abc`: `-D <num>`, picoseconds). The
/// command is matched as the whole first word of a line.
const SPEED_D: [&str; 3] = ["&nf", "upsize", "dnsize"];

/// The script file of `abc -script` for the ABC speed reference: the text of `abc_speed.script`
/// of the ORFS flow scripts with `-D <period_ps>` added to every `&nf`, `upsize` and `dnsize`
/// command, and a header that names the source and the edit. Yosys replaces `{D}` only in its own
/// default scripts, not in a script file, so the number is written in. Everything else stays.
///
/// # Errors
/// The text has no `&nf`, `upsize` or `dnsize` command, or one has a `-D` already.
pub(crate) fn abc_speed_script(orfs_text: &str, period_ps: u64) -> Result<String> {
    let mut out = format!(
        "# abc_speed.script of the OpenROAD-flow-scripts pinned by SC_ORFS ({ORFS_ABC_SCRIPT}),\n\
         # with the delay target of the run added: `-D {period_ps}` (picoseconds) on every &nf,\n\
         # upsize and dnsize command. No other line is changed.\n"
    );
    let mut seen = [0usize; 3];
    for line in orfs_text.lines() {
        let mut words = line.split_whitespace();
        let first = words.next();
        match first.and_then(|w| SPEED_D.iter().position(|c| *c == w)) {
            Some(i) => {
                if line.split_whitespace().any(|w| w == "-D") {
                    bail!("{ORFS_ABC_SCRIPT}: `{line}` has a -D already");
                }
                seen[i] += 1;
                out.push_str(SPEED_D[i]);
                out.push_str(" -D ");
                out.push_str(&period_ps.to_string());
                for w in words {
                    out.push(' ');
                    out.push_str(w);
                }
            }
            None => out.push_str(line),
        }
        out.push('\n');
    }
    for (c, n) in SPEED_D.iter().zip(seen) {
        if n == 0 {
            bail!("{ORFS_ABC_SCRIPT}: no `{c}` command to give a delay target");
        }
    }
    Ok(out)
}

/// The script `script` (the filled reference script) with `-script <file>` on its one `abc` call.
///
/// # Errors
/// The script has not exactly one `abc` call, or the call has `-script`.
pub(crate) fn with_abc_script_file(script: &str, file: &Path) -> Result<String> {
    let mut found = 0;
    let mut text = String::new();
    for line in script.lines() {
        if line.split_whitespace().next() == Some("abc") {
            found += 1;
            if line.split_whitespace().any(|w| w == "-script") {
                bail!("the abc call has -script already: `{line}`");
            }
            text.push_str(line.trim_end());
            text.push_str(" -script ");
            text.push_str(&file.display().to_string());
        } else {
            text.push_str(line);
        }
        text.push('\n');
    }
    if found != 1 {
        bail!("the script has {found} abc calls, expected one");
    }
    Ok(text)
}

/// Runs the reference script for design `name` with `abc -script` set to `abc_script` (written to
/// `dir/abc_speed.script`), writing the netlist to `out`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_with_abc_script(
    root: &Path,
    bin: &Path,
    cfg: &Config,
    name: &str,
    lib_root: &Path,
    dir: &Path,
    out: &Path,
    abc_script: &str,
) -> Result<()> {
    let p = prepare_script(root, cfg, name, SCRIPT, lib_root, dir, out)?;
    let file = dir.join("abc_speed.script");
    std::fs::write(&file, abc_script)?;
    std::fs::write(&p.script_file, with_abc_script_file(&p.script, &file)?)?;
    yosys(bin, &["-q", "-s", &p.script_file.display().to_string()])?;
    Ok(())
}

/// Synthesises `design` into `out` and returns the cell count and the area of the netlist.
pub(crate) fn synthesise(
    root: &Path,
    bin: &Path,
    cfg: &Config,
    name: &str,
    lib_root: &Path,
    dir: &Path,
    out: &Path,
) -> Result<(u64, String)> {
    let (design, lib_file) = run_script(root, bin, cfg, name, SCRIPT, lib_root, dir, out)?;
    let stat = format!(
        "read_liberty -lib {lib}; read_verilog {out}; hierarchy -top {top}; stat -liberty {lib}",
        lib = lib_file.display(),
        out = out.display(),
        top = design.top
    );
    let report = yosys(bin, &["-p", &stat])?;
    parse_stat(&report).with_context(|| format!("no area in the stat report:\n{report}"))
}

/// Runs kepler-formal (combinational check, `-v lec`) of netlist `a` against netlist `b` with
/// the Liberty file as cell library and returns its combined output.
fn kepler(bin: &Path, dir: &Path, a: &Path, b: &Path, lib: &Path) -> Result<String> {
    // The tool writes miter logs into its working folder.
    let out = Command::new(bin)
        .current_dir(dir)
        .args(["-verilog", "-v", "lec"])
        .args([a, b, lib])
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("kepler-formal exited with {}:\n{text}", out.status);
    }
    Ok(text)
}

/// Runs kepler-formal sequential equivalence (`-v sec`) of the golden netlist `a` against the
/// netlist `b`, with one reset cycle on `rst_n`, and returns its combined output.
fn kepler_sec(
    bin: &Path,
    dir: &Path,
    reset: &[String],
    a: &Path,
    b: &Path,
    lib: &Path,
) -> Result<String> {
    let out = Command::new(bin)
        .current_dir(dir)
        .args(["-verilog", "-v", "sec", "--sec-reset-cycles", "1"])
        .args(sec_reset_args(reset))
        .args([a, b, lib])
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // Unlike `-v lec`, the sequential check exits with 3 when it finds a difference, so the
    // verdict is matched in the text only.
    Ok(text)
}

/// The `--sec-reset-port` options of the reset ports `port=level`.
pub(crate) fn sec_reset_args(reset: &[String]) -> Vec<String> {
    reset
        .iter()
        .flat_map(|r| ["--sec-reset-port".to_owned(), r.clone()])
        .collect()
}

/// The netlist with its first `xor2_1` cell replaced by an `or2_1`, which has the same pins.
pub fn perturb(netlist: &str) -> Result<String> {
    const XOR: &str = "sky130_fd_sc_hd__xor2_1 ";
    if !netlist.contains(XOR) {
        bail!("the netlist has no {XOR}cell to swap");
    }
    Ok(netlist.replacen(XOR, "sky130_fd_sc_hd__or2_1 ", 1))
}

/// Runs the reference script twice on the smoke design, prints area and cell count, and
/// checks that both netlists are identical and match the expected result.
pub fn run(root: &Path, designs: &[String], sec_limit: u64) -> Result<()> {
    if !designs.is_empty() {
        return crate::ref_designs::run(root, designs, sec_limit);
    }
    let hd = std::env::var_os("SC_SKY130_HD")
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let yroot = std::env::var_os("SC_YOSYS")
        .context("SC_YOSYS is not set (run inside `nix develop .#ref`)")?;
    let bin = Path::new(&yroot).join("bin/yosys");
    if !bin.is_file() {
        bail!("{} does not exist", bin.display());
    }
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let version = yosys(&bin, &["-V"])?;
    println!("{}", version.trim());
    let tmp = tempfile::tempdir().context("cannot create a temporary folder")?;
    let mut netlists = Vec::new();
    let mut netlist_files = Vec::new();
    let mut result = None;
    for run in 0..2 {
        let dir = tmp.path().join(run.to_string());
        std::fs::create_dir(&dir)?;
        let out = dir.join("netlist.v");
        let stat = synthesise(root, &bin, &cfg, SMOKE, Path::new(&hd), &dir, &out)?;
        netlists.push(std::fs::read(&out)?);
        netlist_files.push(out);
        result = Some(stat);
    }
    if netlists[0] != netlists[1] {
        bail!("two runs of the reference script wrote different netlists");
    }
    let (cells, area) = result.context("no run")?;
    println!("{SMOKE} (sky130_hd, 2 runs identical): {cells} cells, area {area} um^2");
    // The netlist stays for `bench sec --design mac4`.
    let keep = root.join("out/designs").join(SMOKE);
    std::fs::create_dir_all(&keep)?;
    std::fs::write(keep.join("netlist.v"), &netlists[0])?;
    if cells != EXPECTED_CELLS || area != EXPECTED_AREA {
        bail!(
            "{SMOKE}: {cells} cells, area {area}, expected {EXPECTED_CELLS} cells, area \
             {EXPECTED_AREA}\n{}\nA nixpkgs bump (a new Yosys or ABC) is the likely cause; \
             check the pinned revision on the design page",
            version.trim()
        );
    }
    let kroot = std::env::var_os("SC_KEPLER")
        .context("SC_KEPLER is not set (run inside `nix develop .#ref`)")?;
    let kbin = Path::new(&kroot).join("bin/kepler-formal");
    if !kbin.is_file() {
        bail!("{} does not exist", kbin.display());
    }
    let lib = Path::new(&hd).join(&cfg.library[&cfg.design[SMOKE].library].liberty);
    let text = kepler(
        &kbin,
        tmp.path(),
        &netlist_files[0],
        &netlist_files[1],
        &lib,
    )?;
    // The tool prints "No difference was found." for equivalent designs.
    let verdict = text
        .lines()
        .find(|l| l.contains("No difference was found"))
        .with_context(|| format!("kepler-formal found no equivalence verdict:\n{text}"))?;
    // Negative control: one `xor2_1` replaced by an `or2_1` (same pins) must be found.
    // The tool exits with 0 either way, so the verdict is matched in its text.
    let good = std::fs::read_to_string(&netlist_files[0])?;
    let bad = perturb(&good)?;
    let bad_file = tmp.path().join("perturbed.v");
    std::fs::write(&bad_file, bad)?;
    let bad_text = kepler(&kbin, tmp.path(), &netlist_files[0], &bad_file, &lib)?;
    if !bad_text.contains("] Difference was found") {
        bail!("kepler-formal did not find the swapped cell:\n{bad_text}");
    }
    println!(
        "kepler-formal (negative control, one xor2_1 swapped for or2_1): Difference was found."
    );
    println!(
        "kepler-formal (netlist of run 1 against run 2): {}",
        verdict.rsplit("] ").next().unwrap_or(verdict)
    );
    let tools = Tools {
        root,
        yosys: &bin,
        kepler: &kbin,
        cfg: &cfg,
        lib_root: Path::new(&hd),
        lib: &lib,
    };
    golden_sec(&tools, tmp.path(), &netlist_files[0], &bad_file)
}

/// The tools and inputs of the sequential check.
struct Tools<'a> {
    root: &'a Path,
    yosys: &'a Path,
    kepler: &'a Path,
    cfg: &'a Config,
    lib_root: &'a Path,
    lib: &'a Path,
}

/// Sequential equivalence of the golden form of the RTL against `netlist` and, as the
/// negative control, against `bad`, the netlist with one swapped cell.
fn golden_sec(t: &Tools, tmp: &Path, netlist: &Path, bad: &Path) -> Result<()> {
    let gdir = tmp.join("golden");
    std::fs::create_dir(&gdir)?;
    let golden = gdir.join("golden.v");
    let (root, bin, cfg, lib_root) = (t.root, t.yosys, t.cfg, t.lib_root);
    run_script(root, bin, cfg, SMOKE, GOLDEN, lib_root, &gdir, &golden)?;
    let (kbin, lib) = (t.kepler, t.lib);
    let reset = &cfg.design[SMOKE].reset;
    let sec = kepler_sec(kbin, tmp, reset, &golden, netlist, lib)?;
    let proof = sec
        .lines()
        .find(|l| l.contains("No binary-defined difference was found"))
        .with_context(|| format!("kepler-formal did not prove the golden form:\n{sec}"))?;
    let bad_sec = kepler_sec(kbin, tmp, reset, &golden, bad, lib)?;
    if !bad_sec.contains("] Difference was found") {
        bail!("kepler-formal sec did not find the swapped cell:\n{bad_sec}");
    }
    println!(
        "kepler-formal sec (golden RTL against netlist, negative control with one xor2_1 \
         swapped for or2_1): Difference was found."
    );
    println!(
        "kepler-formal sec (golden RTL against netlist): {}",
        proof.rsplit("] ").next().unwrap_or(proof)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        toml::from_str(include_str!("../../bench/reference/synth.toml")).unwrap()
    }

    fn filled(template: &str) -> Result<String> {
        let cfg = config();
        let d = &cfg.design[SMOKE];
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

    /// The shape of `abc_speed.script` of the pinned flow scripts, shortened.
    const SPEED: &str = "&get -n\n&st\n&dch\n&nf\n&st\n&syn2\n&if -g -K 6\n&nf\n&put\nbuffer -c\ntopo\nstime -c\nupsize -c\ndnsize -c\n";

    #[test]
    fn the_speed_script_has_the_period_on_nf_upsize_and_dnsize_only() {
        let t = abc_speed_script(SPEED, 4321).unwrap();
        let body: Vec<&str> = t.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            body,
            [
                "&get -n",
                "&st",
                "&dch",
                "&nf -D 4321",
                "&st",
                "&syn2",
                "&if -g -K 6",
                "&nf -D 4321",
                "&put",
                "buffer -c",
                "topo",
                "stime -c",
                "upsize -D 4321 -c",
                "dnsize -D 4321 -c",
            ]
        );
        // The header names the source and the edit.
        let head = t.lines().next().unwrap();
        assert!(
            head.starts_with("# abc_speed.script of the OpenROAD-flow-scripts"),
            "{head}"
        );
        assert!(t.contains("-D 4321"), "{t}");
        assert_ne!(t, abc_speed_script(SPEED, 4000).unwrap());
    }

    #[test]
    fn the_speed_script_refuses_a_missing_command_and_a_delay_target_already_there() {
        let e = abc_speed_script("&nf\nupsize -c\n", 1000)
            .unwrap_err()
            .to_string();
        assert!(e.contains("no `dnsize` command"), "{e}");
        let e = abc_speed_script("&nf -D 5\nupsize\ndnsize\n", 1000)
            .unwrap_err()
            .to_string();
        assert!(e.contains("has a -D already"), "{e}");
    }

    #[test]
    fn the_script_file_goes_on_the_one_abc_call() {
        let full = filled(include_str!("../../bench/reference/synth.ys")).unwrap();
        let t = with_abc_script_file(&full, Path::new("/d/abc_speed.script")).unwrap();
        let abc = t.lines().find(|l| l.starts_with("abc ")).unwrap();
        assert!(abc.contains(" -D "), "{abc}");
        assert!(abc.ends_with(" -script /d/abc_speed.script"), "{abc}");
        let lines = |t: &str| t.lines().filter(|l| !l.starts_with("abc ")).count();
        assert_eq!(lines(&t), lines(&full));
        assert!(with_abc_script_file("read_liberty x\n", Path::new("/f")).is_err());
        assert!(with_abc_script_file(&t, Path::new("/f")).is_err());
    }

    #[test]
    fn the_script_before_buffering_has_the_mapping_and_no_buffering() {
        let full = filled(include_str!("../../bench/reference/synth.ys")).unwrap();
        let cut = before_buffering(&full).unwrap();
        let abc = cut.lines().find(|l| l.starts_with("abc ")).unwrap();
        assert!(abc.contains("-constr /c.txt"), "{abc}");
        let d = config().design[SMOKE].target_ps;
        // What is kept is a prefix of the script that Yosys runs, with the delay target in the
        // form of Yosys (`-D <ps>`), the `retime` it adds and the mapping.
        let yosys_abc = abc_script_text(ABC_FULL.len(), &d.to_string());
        let kept = abc.split_once(" -script +").unwrap().1;
        assert!(
            yosys_abc.starts_with(kept),
            "{kept} is not a prefix of {yosys_abc}"
        );
        assert!(
            kept.contains(&format!("dretime;retime,-o,-D,{d};strash")),
            "{kept}"
        );
        assert!(
            kept.ends_with(&format!("&dch,-f;&nf,-D,{d};&put")),
            "{kept}"
        );
        for word in ["buffer", "upsize", "dnsize"] {
            assert!(!cut.contains(word), "{word} in\n{cut}");
        }
        // The rest of the script is unchanged.
        for l in [
            "setundef -zero",
            "opt_clean -purge",
            "write_verilog -noattr /o.v",
        ] {
            assert!(cut.contains(l), "{l}");
        }
        let lines = |t: &str| t.lines().filter(|l| !l.starts_with("abc ")).count();
        assert_eq!(lines(&cut), lines(&full));
        // A script without exactly one abc call is refused.
        assert!(before_buffering("read_liberty x\n").is_err());
    }

    #[test]
    fn checked_in_script_fills_completely() {
        let text = filled(include_str!("../../bench/reference/synth.ys")).unwrap();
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

    #[test]
    fn golden_script_fills_completely() {
        let text = filled(include_str!("../../bench/reference/golden.ys")).unwrap();
        assert!(
            text.contains("abc -g AND,NAND,OR,NOR,XOR,XNOR,ANDNOT,ORNOT,MUX\n"),
            "{text}"
        );
        assert!(text.contains("techmap -map /m.v\n"), "{text}");
        assert!(!text.contains("-booth"), "{text}");
        assert!(text.ends_with("write_verilog -noattr /o.v\n"), "{text}");
    }

    #[test]
    fn golden_map_covers_every_generic_gate_of_the_script() {
        let map = include_str!("../../bench/reference/golden_map.v");
        for g in [
            "NOT", "AND", "NAND", "OR", "NOR", "XOR", "XNOR", "ANDNOT", "ORNOT", "MUX",
        ] {
            assert!(map.contains(&format!("module \\$_{g}_ ")), "{g}");
        }
    }

    #[test]
    fn perturbation_swaps_only_the_first_xor() {
        let n = "a sky130_fd_sc_hd__xor2_1 u1 (); sky130_fd_sc_hd__xor2_1 u2 ();";
        assert_eq!(
            perturb(n).unwrap(),
            "a sky130_fd_sc_hd__or2_1 u1 (); sky130_fd_sc_hd__xor2_1 u2 ();"
        );
        assert!(perturb("none").is_err());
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
    fn unknown_field_is_an_error() {
        let e = filled("read {nope}\n").unwrap_err().to_string();
        assert!(e.contains("unfilled field") && e.contains("{nope}"), "{e}");
    }

    #[test]
    fn constraint_file_has_the_two_lines() {
        let cfg = config();
        assert_eq!(
            constr_text(&cfg.library["sky130_hd"]),
            "set_driving_cell sky130_fd_sc_hd__buf_2\nset_load 10\n"
        );
    }

    #[test]
    fn stat_is_read_from_a_report() {
        let r = "      106        - wires\n      123 1.18E+03 cells\n   Chip area for module '\\mac4': 1182.384000\n";
        assert_eq!(parse_stat(r), Some((123, "1182.384000".to_owned())));
        assert_eq!(parse_stat("no stat\n"), None);
    }

    #[test]
    fn missing_variable_is_named() {
        // SC_YOSYS is not set in the unit test environment of CI.
        if std::env::var_os("SC_YOSYS").is_none() {
            let e = run(Path::new("."), &[], 0).unwrap_err().to_string();
            assert!(e.contains("is not set"), "{e}");
        }
    }
}
