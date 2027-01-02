//! The examples of the command help (`CommandMeta::examples`).
//!
//! `cargo xtask help-examples [--bless]` runs every example of every registry command and
//! compares its output with `crates/sc-app/help/examples.json`, the file that `siliconcraft help` and the
//! reference pages print. The output is never typed: `--bless` writes it. A recorded output
//! has the same filter as the guide examples (`examples::normalise`).
//!
//! Each example runs from a private working directory of the run (`examples::Work`, below
//! `target/xtask-work/`, with a link to `target/debug/siliconcraft`; `out/` in the text below is its own),
//! with the built `siliconcraft`, with
//! standard output and standard error merged:
//!
//! - A command example (`Example::command`) is `siliconcraft <args>`. The line `HD=$SC_SKY130_HD` comes
//!   first, so `$HD` is the sky130 directory.
//! - A script example (`Example::script`) is Tcl. It is written to `out/help/<id>-<n>.tcl` and run as
//!   `siliconcraft run FILE --print-output --run-dir out/help/<id>-<n> --set run.self_check=true`, with one
//!   more `--set` for each knob of the example (`Example::set`; all after `run`, because a
//!   `--set` after the subcommand replaces one before it): the examples run with the
//!   self-checks on, as the tests and the benchmarks do. The help prints the same script and
//!   the same `--set` options (`sc_app::help::script_text`).
//!
//! Before the examples, a setup makes the files they share in `out/help/`: the compiled sky130
//! library `hd.sclib`, the compiled IHP I/O library `io.sclib`, a stream `hd-cells.gds` with a stand-in structure for each of its cells, a copy of the sky130 Liberty file as `hd.lib`, the run directory `base/` of a flow that reads a netlist, a placement and
//! constraints (its checkpoints are inputs of `db.migrate`), and the folder `bks/`. An example
//! that needs the slang worker (`ExampleNeeds::Worker`) runs only where `SC_WORKERS` is set
//! (`nix develop .#synth`). Elsewhere the run fails and lists the examples it could not run;
//! `--allow-skip` makes the skip explicit: the recorded output is kept, not checked, and the
//! count and the keys are printed.
//!
//! The accident guard of `examples::guard` applies to every command line. A command that fails
//! (exit status other than 0) is an error, so an example cannot record a failure.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use craft_api::command::{ExampleKind, ExampleNeeds};
use craft_cmd_base::BuildId;
use sc_app::Registry;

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

/// The relative tolerance of the check for a number with a fraction or an exponent: floats
/// are not bit-identical across platforms, and the recorded value is rounded to [`DIGITS`]
/// digits (a relative error of up to 5e-6 alone), so the actual value matches within this.
const TOLERANCE: f64 = 1e-5;

/// The significant digits of a float in a recorded output.
const DIGITS: usize = 6;

/// A piece of an output: text, or a number (`float` if it has a fraction or an exponent).
#[derive(Debug, PartialEq)]
enum Piece<'a> {
    Text(&'a str),
    Num { raw: &'a str, float: bool },
}

/// Splits `text` into text and numbers. A number is not part of a word, a path, a hash or a
/// version: the character before it is not a letter, a digit, `_` or `.`, and the one after it
/// is not a letter, `_`, or a `.` and a digit.
fn pieces(text: &str) -> Vec<Piece<'_>> {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.';
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        let sign = usize::from(b[i] == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_digit));
        if (!b[i].is_ascii_digit() && sign == 0) || (i > 0 && word(b[i - 1])) {
            i += 1;
            continue;
        }
        let mut j = i + sign;
        while b.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        // A group of a number written with thin spaces (`171 014.5`, `1 000 000`): three
        // digits after `<digit><space>`, or a leading zero before another digit.
        let digits = j - i - sign;
        let mut before = text[..i].chars().rev();
        let grouped = sign == 0
            && digits == 3
            && before.next().is_some_and(char::is_whitespace)
            && before.next().is_some_and(|c| c.is_ascii_digit());
        let leading_zero = digits > 1 && b[i + sign] == b'0';
        let mut float = false;
        if b.get(j) == Some(&b'.') && b.get(j + 1).is_some_and(u8::is_ascii_digit) {
            float = true;
            j += 1;
            while b.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
        }
        if float && matches!(b.get(j), Some(b'e' | b'E')) {
            let mut k = j + 1;
            if matches!(b.get(k), Some(b'+' | b'-')) {
                k += 1;
            }
            if b.get(k).is_some_and(u8::is_ascii_digit) {
                while b.get(k).is_some_and(u8::is_ascii_digit) {
                    k += 1;
                }
                j = k;
            }
        }
        let after = b.get(j).copied();
        let bad = grouped
            || leading_zero
            || after.is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
            || (after == Some(b'.') && b.get(j + 1).is_some_and(u8::is_ascii_digit));
        if bad {
            i = j.max(i + 1);
            continue;
        }
        if start < i {
            out.push(Piece::Text(&text[start..i]));
        }
        out.push(Piece::Num {
            raw: &text[i..j],
            float,
        });
        start = j;
        i = j;
    }
    if start < text.len() {
        out.push(Piece::Text(&text[start..]));
    }
    out
}

/// `raw` with [`DIGITS`] significant digits, written as a float (`190060.0`, `0.0998049`).
fn round_float(raw: &str) -> String {
    let Ok(x) = raw.parse::<f64>() else {
        return raw.to_owned();
    };
    if !x.is_finite() {
        return raw.to_owned();
    }
    let rounded: f64 = format!("{x:.*e}", DIGITS - 1).parse().unwrap_or(x);
    let text = format!("{}", rounded + 0.0);
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// `text` with every float rounded to [`DIGITS`] significant digits. Integers stay.
fn round_floats(text: &str) -> String {
    pieces(text)
        .into_iter()
        .map(|p| match p {
            Piece::Text(t) => t.to_owned(),
            Piece::Num { raw, float: true } => round_float(raw),
            Piece::Num { raw, .. } => raw.to_owned(),
        })
        .collect()
}

/// Whether two pieces match: equal text, equal integers, or floats within [`TOLERANCE`]
/// (relative to the larger).
fn piece_matches(want: &Piece<'_>, got: &Piece<'_>) -> bool {
    let float = |piece: &Piece<'_>| match piece {
        Piece::Num { raw, float: true } => raw.parse::<f64>().ok(),
        _ => None,
    };
    match (float(want), float(got)) {
        (Some(x), Some(y)) => (x - y).abs() <= TOLERANCE * x.abs().max(y.abs()),
        _ => want == got,
    }
}

/// Whether `actual` equals `recorded`: the same text and integers, and floats within
/// [`TOLERANCE`].
fn same_output(recorded: &str, actual: &str) -> bool {
    let want = pieces(recorded);
    let got = pieces(actual);
    want.len() == got.len() && want.iter().zip(&got).all(|(w, g)| piece_matches(w, g))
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
fn script(
    id: &str,
    n: usize,
    kind: ExampleKind,
    set: &[&str],
) -> (String, Option<(String, String)>) {
    match kind {
        ExampleKind::Command(args) => (
            format!("HD=$SC_SKY130_HD\ntarget/debug/siliconcraft {args}"),
            None,
        ),
        ExampleKind::Script(body) => {
            let name = stem(id, n);
            let file = format!("{DIR}/{name}.tcl");
            let mut sets = String::new();
            for k in set {
                sets.push_str(" --set '");
                sets.push_str(k);
                sets.push('\'');
            }
            (
                format!(
                    "target/debug/siliconcraft run {file} --print-output --run-dir {DIR}/{name} --set run.self_check=true{sets}"
                ),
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
    if code.code() != Some(0) {
        bail!(
            "{what}: exit status is {code}, expected 0; output:\n{}",
            examples::shown(&out)
        );
    }
    Ok(out)
}

/// Makes the shared files of the examples.
fn setup(root: &Path, repo: &Path) -> Result<()> {
    let dir = root.join(DIR);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(dir.join("bks"))?;
    run_one(
        root,
        "setup: lib.build",
        "HD=$SC_SKY130_HD\ntarget/debug/siliconcraft lib build --liberty $HD/sky130_fd_sc_hd__tt_025C_1v80.lib \
         --tech-lef $HD/sky130_fd_sc_hd__nom.tlef --cell-lefs $HD/cells/*.lef \
         --out out/help/hd.sclib 2>out/help/setup-lib-build.log",
    )?;
    // The IHP I/O library (`lib.io_cells`): the typical corner, the I/O LEF and the bond pad LEF.
    run_one(
        root,
        "setup: lib.build of the I/O cells",
        "IO=$SC_IHP_IO\n\
         target/debug/siliconcraft lib build --liberty $IO/sg13g2_io_typ_1p2V_3p3V_25C.lib \
         --tech-lef $IO/sg13g2_tech.lef --cell-lefs $IO/sg13g2_io.lef $IO/bondpad_70x70.lef \
         --out out/help/io.sclib 2>out/help/setup-io-build.log",
    )?;
    // The Liberty file the netlist equivalence example reads (`equiv.netlist`).
    let hd = std::env::var_os("SC_SKY130_HD").context("SC_SKY130_HD is not set")?;
    std::fs::copy(
        Path::new(&hd).join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        dir.join("hd.lib"),
    )
    .context("copying the sky130 Liberty file to out/help/hd.lib")?;
    // The cell stream of the `io.write_gds` example: one stand-in structure for each master.
    let libs = craft_db::LibSet::load("tt", &[dir.join("hd.sclib").to_string_lossy().into_owned()])
        .map_err(|e| anyhow!("loading out/help/hd.sclib: {e:?}"))?;
    let cells: Vec<(String, i32, i32)> = (0..libs.cell_count())
        .map(|i| libs.master(craft_core::id::LibCellId::new(i)))
        .map(|m| (m.name.clone(), m.size.x, m.size.y))
        .collect();
    std::fs::write(
        dir.join("hd-cells.gds"),
        sc_gds::stand_in(libs.dbu_per_micron(), &cells),
    )
    .context("writing out/help/hd-cells.gds")?;
    std::fs::write(dir.join("base.toml"), BASE_FLOW)?;
    run_one(
        root,
        "setup: base flow",
        "target/debug/siliconcraft run out/help/base.toml --run-dir out/help/base",
    )?;
    offload_setup(root, &dir, &offload_engine(repo)?)?;
    blocks_setup(&dir)
}

/// The block constraint examples: in `out/help/blocks`, a netlist part of a small made-up design
/// (four cells of `top/a`, two of `top/b`, a macro of `top/a/mem`, one net), a base floorplan
/// part with the cells where they are, and a constraint file of two blocks.
fn blocks_setup(dir: &Path) -> Result<()> {
    use sc_bundle::{Cluster, FloorplanHeader, FloorplanWriter, NetlistWriter};
    let b = dir.join("blocks");
    let fail = |e: craft_api::diag::Diagnostic| anyhow!("{}: {}", e.code().as_str(), e.message);
    let w = NetlistWriter::create(&b.join("netlist"), 1000).map_err(fail)?;
    w.column_all("node_w", &[10, 10, 10, 10, 10, 10, 200])
        .map_err(fail)?;
    w.column_all("node_h", &[10, 10, 10, 10, 10, 10, 100])
        .map_err(fail)?;
    w.column_all("node_kind", &[0u8, 0, 0, 0, 0, 0, 1])
        .map_err(fail)?;
    w.column_all("node_cluster", &[0, 0, 0, 0, 1, 1, 2])
        .map_err(fail)?;
    w.column_all("net_start", &[0u64, 7]).map_err(fail)?;
    w.column_all("pin_node", &[0u32, 1, 2, 3, 4, 5, 6])
        .map_err(fail)?;
    w.column_all("pin_dx", &[5, 5, 5, 5, 5, 5, 20])
        .map_err(fail)?;
    w.column_all("pin_dy", &[5, 5, 5, 5, 5, 5, 10])
        .map_err(fail)?;
    let clusters = ["top/a", "top/b", "top/a/mem"]
        .iter()
        .enumerate()
        .map(|(i, p)| Cluster {
            name: format!("c{i}"),
            path: (*p).to_owned(),
        })
        .collect();
    let nh = w.finish(clusters).map_err(fail)?;
    let header = FloorplanHeader {
        die: [0, 0, 1000, 1000],
        rows: None,
        blocks: Vec::new(),
    };
    let f = FloorplanWriter::create(&b.join("floorplan"), nh, header).map_err(fail)?;
    f.column_all("node_x", &[50, 60, 70, 80, 600, 610, 100])
        .map_err(fail)?;
    f.column_all("node_y", &[50, 50, 50, 50, 50, 50, 200])
        .map_err(fail)?;
    f.column_all("node_fixed", &[0u8, 0, 0, 0, 0, 0, 1])
        .map_err(fail)?;
    f.column_all("node_orient", &[0u8; 7]).map_err(fail)?;
    f.column_all("node_box", &[0u32; 7]).map_err(fail)?;
    f.column_all("node_block", &[-1i32; 7]).map_err(fail)?;
    f.column_all("box", &[0, 0, 1000, 1000]).map_err(fail)?;
    f.finish().map_err(fail)?;
    std::fs::write(
        b.join("blocks.toml"),
        "format = \"sc.blocks\"\nversion = 1\nmax_utilisation = 0.8\n\n\
         [[block]]\npath = \"top/a\"\nkind = \"hard\"\nat_um = [0.0, 0.0]\nsize_um = [0.4, 0.4]\norient = \"FN\"\n\
         routing = { policy = \"over\", h = 1.0, v = 0.5 }\n\n\
         [[block]]\npath = \"top/b\"\nkind = \"soft\"\nat_um = [0.5, 0.0]\nsize_um = [0.4, 0.4]\norient = \"N\"\n\
         density_cap = 0.7\n\n\
         [[macro_rule]]\npath = \"top/a/mem\"\nanchor = \"die\"\n",
    )?;
    Ok(())
}

/// Builds the test engine of the offload examples in the repository `repo`; its path.
fn offload_engine(repo: &Path) -> Result<std::path::PathBuf> {
    let args = [
        "build",
        "-p",
        "craft-worker",
        "--bin",
        "sc-test-engine",
        "--locked",
    ];
    cmd::run("cargo", &args)?;
    Ok(examples::built_binary(repo).with_file_name("sc-test-engine"))
}

/// The offload examples: a host `here` on this machine (the local transport) with its root in
/// `out/help/offload/root`, the test engine `sc-test-engine` as engine `test`, an input file, and two
/// done jobs: `copy` (the input copied to the output `copy`) and `count` (one step, for
/// `offload.clean`). Their job ids are the hashes of their requests, so the examples name them.
fn offload_setup(root: &Path, dir: &Path, engine: &Path) -> Result<()> {
    let off = dir.join("offload");
    std::fs::create_dir_all(&off)?;
    // The engine is a copy in the folder of the run, so its path in the outputs is under
    // `<root>`.
    std::fs::copy(engine, off.join("sc-test-engine"))
        .with_context(|| format!("copying {} into the offload example", engine.display()))?;
    std::fs::write(off.join("data.txt"), "an offload example\n")?;
    let abs = std::fs::canonicalize(&off)?;
    std::fs::write(
        off.join("offload.toml"),
        format!(
            "[host.here]\nroot = \"{}/root\"\ncommand_timeout_s = 60\ncopy_timeout_s = 60\nengines.test = \"test.toml\"\n",
            abs.display()
        ),
    )?;
    std::fs::write(
        off.join("test.toml"),
        format!(
            "name = \"test\"\nversion = \"test-1\"\nentry = [\"{}/sc-test-engine\"]\n",
            abs.display()
        ),
    )?;
    for (what, params) in [
        ("copy", r#"{"copy":"data","steps":1,"step_ms":0}"#),
        ("count", r#"{"steps":1,"step_ms":0}"#),
    ] {
        run_one(
            root,
            &format!("setup: offload job {what}"),
            &format!(
                "target/debug/siliconcraft offload submit --config out/help/offload/offload.toml --host here --engine test \
                 --inputs '[{{\"name\":\"data\",\"path\":\"out/help/offload/data.txt\"}}]' --params '{params}' \
                 >out/help/offload/setup-{what}.json"
            ),
        )?;
    }
    Ok(())
}

/// Checks the examples against the recorded outputs, or with `bless` records them.
pub fn run(root: &Path, bless: bool, allow_skip: bool) -> Result<()> {
    if std::env::var_os("SC_SKY130_HD").is_none() {
        bail!("SC_SKY130_HD is not set: run inside `nix develop`");
    }
    if std::env::var_os("SC_IHP_IO").is_none() {
        bail!("SC_IHP_IO is not set: run inside `nix develop`");
    }
    cmd::run("cargo", &["build", "-p", "siliconcraft", "--locked"])?;
    examples::link_binary(root)?;
    let reg = Registry::standard(&build())
        .map_err(|d| anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let worker = std::env::var_os("SC_WORKERS").is_some();
    let equiv_tools = worker && std::env::var_os("SC_EQUIV_TOOLS").is_some();
    let old = read_recorded(root)?;
    let work = examples::Work::new(root, "help-examples")?;
    let w = work.dir();
    setup(w, root)?;
    let mut new: BTreeMap<String, String> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut ran = 0;
    let mut skipped: Vec<String> = Vec::new();
    for c in reg.commands() {
        let meta = c.meta();
        for (n, e) in meta.examples.iter().enumerate() {
            let key = sc_app::help::example_key(meta.id, n);
            let missing = match e.needs {
                ExampleNeeds::Nothing => false,
                ExampleNeeds::Worker => !worker,
                ExampleNeeds::EquivTools => !equiv_tools,
            };
            if missing {
                skipped.push(key.clone());
                if let Some(v) = old.get(&key) {
                    new.insert(key, v.clone());
                }
                continue;
            }
            let (sh, flow) = script(meta.id, n, e.kind, e.set);
            if let Some((file, text)) = flow {
                std::fs::write(w.join(file), text)?;
            }
            ran += 1;
            let out = match run_one(w, &format!("{key} ({})", e.title), &sh) {
                Ok(out) => out,
                Err(err) if !bless => {
                    failures.push(format!("{err:#}"));
                    if let Some(v) = old.get(&key) {
                        new.insert(key, v.clone());
                    }
                    continue;
                }
                Err(err) => return Err(err),
            };
            match old.get(&key) {
                Some(want) if same_output(want, &out) => {}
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
            new.insert(key, round_floats(&out));
        }
    }
    for key in old.keys().filter(|k| !new.contains_key(*k)) {
        if !bless {
            failures.push(format!("{key}: recorded, but no such example"));
        }
    }
    if bless {
        skip_verdict(&skipped, allow_skip)?;
        let text = serde_json::to_string_pretty(&new)? + "\n";
        std::fs::write(root.join(RECORDED), text)?;
        eprintln!("blessed {RECORDED}: {} outputs", new.len());
        work.finish()?;
        return Ok(());
    }
    if !failures.is_empty() {
        bail!(
            "{} help example(s) differ from their recorded output. Run `cargo xtask \
             help-examples --bless` if the change is intended (files of the run: {}).\n\n{}",
            failures.len(),
            w.display(),
            failures.join("\n")
        );
    }
    work.finish()?;
    eprintln!("help-examples: {ran} examples ran, outputs match");
    skip_verdict(&skipped, allow_skip)
}

/// A skipped example (its tool is missing) is an error unless `allow_skip`; an allowed skip is
/// reported with its count and keys, so a stale recorded output cannot pass unseen.
fn skip_verdict(skipped: &[String], allow_skip: bool) -> Result<()> {
    if skipped.is_empty() {
        return Ok(());
    }
    if !allow_skip {
        bail!(
            "{} help example(s) could not run, they need the slang worker (SC_WORKERS) or the \
             equivalence tools (SC_EQUIV_TOOLS): run inside `nix develop .#synth`, or pass \
             `--allow-skip` to keep their recorded output unchecked: {}",
            skipped.len(),
            skipped.join(", ")
        );
    }
    eprintln!(
        "help-examples: {} skipped by --allow-skip, their recorded output is not checked: {}",
        skipped.len(),
        skipped.join(", ")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_are_rounded_to_six_digits_and_integers_stay() {
        assert_eq!(
            round_floats("a 0.09980490435456159 b 190060.0 c 1298.5352368932256 d 20 e -0.5"),
            "a 0.0998049 b 190060.0 c 1298.54 d 20 e -0.5"
        );
        // Not numbers: a hash, a version, a path, a code.
        let keep = "blake3:4e5a12.3 0.0.0+x out/help/a1.5 PLC0601 d[3]";
        assert_eq!(round_floats(keep), keep);
        assert_eq!(round_floats("-0.0"), "0.0");
    }

    #[test]
    fn grouped_numbers_are_not_rewritten() {
        for keep in [
            "hpwl 171 014.5 overflow",
            "hpwl 171\u{202f}014.5 overflow",
            "n 1 000 000 x",
            "n 1\u{202f}000\u{202f}000.25 x",
        ] {
            assert_eq!(round_floats(keep), keep);
        }
        // A float after a word is still rounded.
        assert_eq!(round_floats("x 0.09980490435456159"), "x 0.0998049");
    }

    #[test]
    fn a_relative_difference_of_1e_9_passes_and_1e_3_fails() {
        let rec = "slack 7828.29 and 12 steps";
        assert!(same_output(rec, "slack 7828.290000007828 and 12 steps"));
        assert!(!same_output(rec, "slack 7836.1 and 12 steps"));
        // The recorded value is rounded: an actual value just across a rounding boundary
        // (4.9e-6 away) still matches, and a value 5e-5 away does not.
        assert!(same_output("x 1.00001", "x 1.0000051"));
        assert!(!same_output("x 1.00001", "x 1.00006"));
        // An integer must match exactly, and so must the text.
        assert!(!same_output(rec, "slack 7828.29 and 13 steps"));
        assert!(!same_output(rec, "slack 7828.29 and 12 stops"));
        assert!(same_output("x 0.0", "x 0.0"));
    }

    #[test]
    fn a_skipped_example_fails_unless_allowed() {
        let skipped = vec!["a-0".to_string(), "b-1".to_string()];
        let err = skip_verdict(&skipped, false).unwrap_err().to_string();
        assert!(err.contains("2 help example(s) could not run"), "{err}");
        assert!(err.contains("a-0, b-1"), "{err}");
        assert!(err.contains("--allow-skip"), "{err}");
        skip_verdict(&skipped, true).unwrap();
        skip_verdict(&[], false).unwrap();
    }

    #[test]
    fn command_example_sets_hd_and_passes_the_guard() {
        let (s, flow) = script(
            "lib.build",
            0,
            ExampleKind::Command("lib build --out out/x"),
            &[],
        );
        assert!(flow.is_none());
        assert!(s.starts_with("HD=$SC_SKY130_HD\ntarget/debug/siliconcraft lib build"));
        examples::guard(&s).unwrap();
    }

    #[test]
    fn script_example_runs_the_tcl_file_with_print_output_and_its_knobs() {
        let (s, flow) = script(
            "place.legalize",
            1,
            ExampleKind::Script("place.legalize -scope all -label legalize\n"),
            &["diag.policy={TIM0304=\"allow\"}", "cts.max_slew_ps=400.0"],
        );
        let (file, text) = flow.unwrap();
        assert_eq!(file, "out/help/place.legalize-2.tcl");
        assert_eq!(text, "place.legalize -scope all -label legalize\n");
        assert_eq!(
            s,
            "target/debug/siliconcraft run out/help/place.legalize-2.tcl \
             --print-output --run-dir out/help/place.legalize-2 --set run.self_check=true \
             --set 'diag.policy={TIM0304=\"allow\"}' --set 'cts.max_slew_ps=400.0'"
        );
        examples::guard(&s).unwrap();
    }

    #[test]
    fn a_command_outside_the_guard_is_refused() {
        let (s, _) = script("x.y", 0, ExampleKind::Command("db stats; rm -rf out"), &[]);
        assert!(examples::guard(&s).is_err());
    }

    /// The command of each call of a Tcl script: the first word of each logical line (a line
    /// that ends in a backslash goes on), without blank lines and comments.
    fn calls(tcl: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut continued = false;
        for line in tcl.lines() {
            let t = line.trim();
            if !continued && !t.is_empty() && !t.starts_with('#') {
                out.push(t.split_whitespace().next().unwrap_or("").to_owned());
            }
            continued = t.ends_with('\\');
        }
        out
    }

    #[test]
    fn the_calls_of_a_script_are_its_logical_lines() {
        let tcl = "# a comment\nlib.load -corner tt \\\n    -sclib x -label load\n\nplace.global -init center\n";
        assert_eq!(calls(tcl), ["lib.load", "place.global"]);
    }

    #[test]
    fn every_registered_example_runs_a_registered_command() {
        // Every script example names only commands of the registry, of flow scripts (`knob`,
        // `glob` and the like) or supported commands of the interpreter, and ends with the
        // command it shows.
        let reg = Registry::standard(&build()).unwrap();
        for c in reg.commands() {
            let meta = c.meta();
            for e in meta.examples {
                let ExampleKind::Script(body) = e.kind else {
                    continue;
                };
                let calls = calls(body);
                assert!(!calls.is_empty(), "{}: {}", meta.id, e.title);
                for id in &calls {
                    let known = reg.command(id).is_some()
                        || craft_tcl::SCRIPT_COMMANDS.contains(&id.as_str())
                        || craft_tcl::row(id)
                            .is_some_and(|r| r.support == craft_api::coverage::Support::Supported);
                    assert!(known, "{}: unknown `{id}`", meta.id);
                }
                assert_eq!(
                    calls.last().map(String::as_str),
                    Some(meta.id),
                    "{}: {} must end with the command it shows",
                    meta.id,
                    e.title
                );
            }
        }
    }
}
