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

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::pulp::kit_table::{CONFIG, Config, SCRIPT, prepare_script, run_script};
use crate::pulp::proc::yosys;

/// The script of the golden form of the RTL, relative to the workspace root.
pub(crate) const GOLDEN: &str = "bench/reference/golden.ys";
/// The design of the smoke test.
const SMOKE: &str = "mac4";
/// Cell count and area (um^2) of the smoke design as the pinned Yosys 0.70 maps it with the
/// pinned sky130 Liberty file. They change only with the pinned tools, library or script.
const EXPECTED_CELLS: u64 = 123;
const EXPECTED_AREA: &str = "1182.384000";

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
    use crate::pulp::kit_table::{Paths, fill};
    use std::path::PathBuf;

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
