//! A case folder for `bench timing-spice`: our SPEF and the path dump of one placed design.
//!
//! The flow is `lib.load`, `io.read_placed_def`, `io.read_sdc`, `io.write_spef` and
//! `timing.report` with the paths in JSON (every endpoint's worst path, with the slew at each
//! pin), run in this process with the wire estimate and unit RC of the kit, so the SPEF holds
//! the wires the timer uses and the dump the slews it computes on them.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use craft_cmd_base::BuildId;
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::prepare::{RunOptions, prepare};
use sc_app::session::Session;
use serde_json::json;

use crate::corpus::step_text;
use crate::pulp::kit_wire::{WireRc, step_knobs};

/// The inputs.
pub struct Options {
    /// The placed DEF.
    pub def: PathBuf,
    /// The constraints.
    pub sdc: PathBuf,
    /// The compiled libraries.
    pub sclibs: Vec<PathBuf>,
    /// The case folder to write.
    pub out: PathBuf,
    /// Time with propagated clocks (the SDC gets `set_propagated_clock [all_clocks]`).
    pub propagated: bool,
    /// The unit RC of the kit.
    pub wire: WireRc,
}

/// Writes `design.spef`, `paths.json` and the flow into `opts.out`.
///
/// # Errors
/// An input is missing or the flow fails.
pub fn write(opts: &Options) -> Result<()> {
    std::fs::create_dir_all(&opts.out)?;
    let out = opts.out.canonicalize()?;
    let mut sdc =
        std::fs::read_to_string(&opts.sdc).with_context(|| opts.sdc.display().to_string())?;
    if opts.propagated {
        let named = regex::Regex::new(r"create_clock[^\n]*?-name\s+\{?([^\s}]+)")?;
        let clocks: Vec<String> = named.captures_iter(&sdc).map(|c| c[1].to_owned()).collect();
        if clocks.is_empty() {
            bail!("--propagated: the constraints name no clock with `create_clock -name`");
        }
        for c in clocks {
            let _ = writeln!(sdc, "\nset_propagated_clock [get_clocks {{{c}}}]");
        }
    }
    let sdc_path = out.join("design.sdc");
    std::fs::write(&sdc_path, sdc)?;
    let def = opts.def.canonicalize()?;
    let knobs = step_knobs(&opts.wire)?;
    let libs: Vec<String> = opts
        .sclibs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut flow = String::new();
    flow += &step_text("load", "lib.load", &json!({"corner": "tt", "sclib": libs}))?;
    flow += "\n";
    flow += &step_text(
        "def",
        "io.read_placed_def",
        &json!({"def": def.to_string_lossy()}),
    )?;
    flow += "\n";
    flow += &step_text(
        "constraints",
        "io.read_sdc",
        &json!({"files": [sdc_path.to_string_lossy()]}),
    )?;
    flow += "\n";
    flow += &step_text(
        "spef",
        "io.write_spef",
        &json!({"path": out.join("design.spef").to_string_lossy()}),
    )?;
    flow += &knobs;
    flow += "\n";
    flow += &step_text(
        "report",
        "timing.report",
        &json!({"out_dir": out.join("report").to_string_lossy(), "paths": 100_000,
            "digits": 4, "fanout": false, "cap": false, "nets": false, "summary": true,
            "paths_txt": false, "paths_json": true, "points": true,
            "paths_per_endpoint": 1, "endpoint_slacks": "none", "slack_bins": []}),
    )?;
    flow += &knobs;
    std::fs::write(out.join("flow.toml"), &flow)?;
    let build = BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false);
    let reg = Arc::new(
        Registry::standard(&build).map_err(|d| anyhow::anyhow!("registry: {}", d.message))?,
    );
    let workers =
        craft_worker::Workers::from_env().map_err(|d| anyhow::anyhow!("workers: {}", d.message))?;
    let parsed = Flow::parse(&flow, "case.toml", &reg)
        .map_err(|d| anyhow::anyhow!("flow: {}", d.message))?;
    let run_opts = RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build: build.clone(),
        workers: workers.clone(),
    };
    let prepared =
        prepare(&reg, &parsed, &run_opts).map_err(|d| anyhow::anyhow!("prepare: {}", d.message))?;
    let mut session = Session::new(Arc::clone(&reg), build, &workers)
        .map_err(|d| anyhow::anyhow!("session: {}", d.message))?;
    let mut sinks: Vec<Box<dyn sc_app::sink::Sink>> = Vec::new();
    let report = session
        .run_prepared(&parsed, &prepared, &run_opts, None, &mut sinks)
        .map_err(|d| anyhow::anyhow!("run: {}", d.message))?;
    if !report.ok {
        bail!("the case flow failed");
    }
    let dump = out.join("report/paths.json");
    std::fs::copy(&dump, out.join("paths.json")).with_context(|| dump.display().to_string())?;
    println!(
        "wrote {} and {}",
        out.join("design.spef").display(),
        out.join("paths.json").display()
    );
    Ok(())
}
