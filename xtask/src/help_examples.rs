//! The examples of the command help (`CommandMeta::examples`).
//!
//! `cargo xtask help-examples [--bless]` runs every example of every registry command and
//! compares its output with `crates/sc-app/help/examples.json`, the file that `sc help` and the
//! reference pages print. The output is never typed: `--bless` writes it. A recorded output
//! has the same filter as the guide examples (`examples::normalise`).
//!
//! Each example runs from the repository root with the built `sc` (`target/debug/sc`), with
//! standard output and standard error merged:
//!
//! - A command example (`Example::command`) is `sc <args>`. The line `HD=$SC_SKY130_HD` comes
//!   first, so `$HD` is the sky130 directory.
//! - A flow example (`Example::flow`) is written to `out/help/<id>-<n>.toml` and run as
//!   `sc flow run FILE --print-output --run-dir out/help/<id>-<n>`.
//!
//! Before the examples, a setup makes the files they share in `out/help/`: the compiled sky130
//! library `hd.sclib`, the run directory `base/` of a flow that reads a netlist, a placement and
//! constraints (its checkpoints are inputs of `db.migrate`), and the folder `bks/`. An example
//! that needs the slang worker (`ExampleNeeds::Worker`) runs only where `SC_WORKERS` is set;
//! elsewhere its recorded output is kept and not checked.
//!
//! The accident guard of `examples::guard` applies to every command line. A command that fails
//! (exit status other than 0) is an error, so an example cannot record a failure.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use sc_api::command::{ExampleKind, ExampleNeeds};
use sc_app::{BuildId, Registry};

use crate::{cmd, examples};

/// The recorded outputs, relative to the repository root.
const RECORDED: &str = "crates/sc-app/help/examples.json";

/// The folder of the examples, relative to the repository root.
const DIR: &str = "out/help";

/// The flow of the setup: it leaves checkpoints in `out/help/base/checkpoints`.
const BASE_FLOW: &str = r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }
"#;

/// The build id of the registry that lists the examples. It has no commit: only the
/// examples are read from it.
fn build() -> BuildId {
    BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false)
}

/// The recorded outputs on disk.
fn read_recorded(root: &Path) -> Result<BTreeMap<String, String>> {
    let path = root.join(RECORDED);
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {RECORDED}"))?;
    serde_json::from_str(&text).with_context(|| format!("{RECORDED} is not a JSON object of text"))
}

/// The file name part of a command id and example number, such as `place.legalize-1`.
fn stem(id: &str, n: usize) -> String {
    format!("{id}-{}", n + 1)
}

/// The shell script of one example, and the flow file to write first, if any.
fn script(id: &str, n: usize, kind: ExampleKind) -> (String, Option<(String, String)>) {
    match kind {
        ExampleKind::Command(args) => (format!("HD=$SC_SKY130_HD\ntarget/debug/sc {args}"), None),
        ExampleKind::Flow(body) => {
            let name = stem(id, n);
            let file = format!("{DIR}/{name}.toml");
            (
                format!("target/debug/sc flow run {file} --print-output --run-dir {DIR}/{name}"),
                Some((file, format!("{}\n", body.trim_end()))),
            )
        }
    }
}

/// Runs `script` and returns its normalised output; a status other than 0 is an error.
fn run_one(root: &Path, what: &str, script: &str) -> Result<String> {
    examples::guard(script).with_context(|| what.to_owned())?;
    let (raw, code) = examples::run_script(root, script)?;
    if raw.contains("note[APP0302]") {
        bail!(
            "{what}: sc reports an unknown build id (`note[APP0302]`); build it with \
             `cargo xtask help-examples`, which sets SC_GIT_COMMIT"
        );
    }
    let out = examples::normalise(&raw, &root.to_string_lossy());
    if code != Some(0) {
        let got = code.map_or("none (killed or timed out)".to_owned(), |c| c.to_string());
        bail!("{what}: exit status is {got}, expected 0; output:\n{out}");
    }
    Ok(out)
}

/// Makes the shared files of the examples.
fn setup(root: &Path) -> Result<()> {
    let dir = root.join(DIR);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(dir.join("bks"))?;
    run_one(
        root,
        "setup: lib.build",
        "HD=$SC_SKY130_HD\ntarget/debug/sc lib build --liberty $HD/sky130_fd_sc_hd__tt_025C_1v80.lib \
         --tech-lef $HD/sky130_fd_sc_hd__nom.tlef --cell-lefs $HD/cells/*.lef \
         --out out/help/hd.sclib 2>out/help/setup-lib-build.log",
    )?;
    std::fs::write(dir.join("base.toml"), BASE_FLOW)?;
    run_one(
        root,
        "setup: base flow",
        "target/debug/sc flow run out/help/base.toml --run-dir out/help/base",
    )?;
    Ok(())
}

/// Checks the examples against the recorded outputs, or with `bless` records them.
pub fn run(root: &Path, bless: bool) -> Result<()> {
    if std::env::var_os("SC_SKY130_HD").is_none() {
        bail!("SC_SKY130_HD is not set: run inside `nix develop`");
    }
    cmd::run("cargo", &["build", "-p", "sc-cli", "--locked"])?;
    examples::link_binary(root)?;
    let reg = Registry::standard(&build())
        .map_err(|d| anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let worker = std::env::var_os("SC_WORKERS").is_some();
    let old = read_recorded(root)?;
    setup(root)?;
    let mut new: BTreeMap<String, String> = BTreeMap::new();
    let mut failures = Vec::new();
    let (mut ran, mut skipped) = (0, 0);
    for c in reg.commands() {
        let meta = c.meta();
        for (n, e) in meta.examples.iter().enumerate() {
            let key = sc_app::help::example_key(meta.id, n);
            if e.needs == ExampleNeeds::Worker && !worker {
                skipped += 1;
                if let Some(v) = old.get(&key) {
                    new.insert(key, v.clone());
                }
                continue;
            }
            let (sh, flow) = script(meta.id, n, e.kind);
            if let Some((file, text)) = flow {
                std::fs::write(root.join(file), text)?;
            }
            ran += 1;
            let out = run_one(root, &format!("{key} ({})", e.title), &sh)?;
            match old.get(&key) {
                Some(want) if *want == out => {}
                Some(want) if !bless => failures.push(format!(
                    "{key} ({}): output differs (- recorded, + actual):\n{}",
                    e.title,
                    examples::diff(want, &out)
                )),
                None if !bless => failures.push(format!(
                    "{key} ({}): no recorded output; run `cargo xtask help-examples --bless`",
                    e.title
                )),
                _ => {}
            }
            new.insert(key, out);
        }
    }
    for key in old.keys().filter(|k| !new.contains_key(*k)) {
        if !bless {
            failures.push(format!("{key}: recorded, but no such example"));
        }
    }
    if bless {
        let text = serde_json::to_string_pretty(&new)? + "\n";
        std::fs::write(root.join(RECORDED), text)?;
        eprintln!("blessed {RECORDED}: {} outputs", new.len());
        return Ok(());
    }
    if !failures.is_empty() {
        bail!(
            "{} help example(s) differ from their recorded output. Run `cargo xtask \
             help-examples --bless` if the change is intended.\n\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
    eprintln!("help-examples: {ran} examples ran ({skipped} need the slang worker), outputs match");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_example_sets_hd_and_passes_the_guard() {
        let (s, flow) = script(
            "lib.build",
            0,
            ExampleKind::Command("lib build --out out/x"),
        );
        assert!(flow.is_none());
        assert!(s.starts_with("HD=$SC_SKY130_HD\ntarget/debug/sc lib build"));
        examples::guard(&s).unwrap();
    }

    #[test]
    fn flow_example_runs_the_file_with_print_output() {
        let (s, flow) = script("place.legalize", 1, ExampleKind::Flow("[[step]]\n"));
        let (file, text) = flow.unwrap();
        assert_eq!(file, "out/help/place.legalize-2.toml");
        assert_eq!(text, "[[step]]\n");
        assert_eq!(
            s,
            "target/debug/sc flow run out/help/place.legalize-2.toml --print-output --run-dir \
             out/help/place.legalize-2"
        );
        examples::guard(&s).unwrap();
    }

    #[test]
    fn a_command_outside_the_guard_is_refused() {
        let (s, _) = script("x.y", 0, ExampleKind::Command("db stats; rm -rf out"));
        assert!(examples::guard(&s).is_err());
    }

    #[test]
    fn every_registered_example_runs_a_registered_command() {
        // The setup flow and every flow example name only commands of the registry.
        let reg = Registry::standard(&build()).unwrap();
        for c in reg.commands() {
            let meta = c.meta();
            for e in meta.examples {
                let ExampleKind::Flow(body) = e.kind else {
                    continue;
                };
                let t: toml::Table = toml::from_str(body).unwrap_or_else(|err| {
                    panic!("{}: {} is not TOML: {err}", meta.id, e.title);
                });
                let steps = t["step"].as_array().unwrap();
                assert!(!steps.is_empty(), "{}: {}", meta.id, e.title);
                for s in steps {
                    let id = s["command"].as_str().unwrap();
                    assert!(reg.command(id).is_some(), "{}: unknown `{id}`", meta.id);
                }
                assert_eq!(
                    steps.last().unwrap()["command"].as_str(),
                    Some(meta.id),
                    "{}: {} must end with the command it shows",
                    meta.id,
                    e.title
                );
            }
        }
    }
}
