//! `bench stage-timing`: the same `OpenSTA` script on placed DEFs of both flows, one table per DEF
//! (`stage_timing.tcl`): setup WNS, TNS and violators, HPWL, the clock latency figures when the
//! clocks are propagated, and the worst paths split into cell delay, wire delay and buffers,
//! with the length of the nets they cross and their launch and capture clock latency. Our DEFs
//! come from the kept checkpoints of `bench flow-compare --keep-steps` (`--ours-dir`,
//! `--ours-steps`); the DEFs of ORFS are written by `bench flow-compare` (`judge/stage-*.def`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::pulp::kit::Kit;

/// The command line of `bench stage-timing`.
pub(crate) struct Options {
    pub defs: Vec<(String, PathBuf)>,
    pub sdc: PathBuf,
    pub kit: Kit,
    /// Propagated clocks, with the median latency folded into the I/O delays; else ideal clocks.
    pub propagated: bool,
    pub paths: u32,
    pub out: PathBuf,
    pub ours_dir: Option<PathBuf>,
    pub ours_steps: Vec<String>,
    /// The `t<threads>` folder of the kept checkpoints and `run.threads` of the dump; none: the
    /// only folder that holds the checkpoint.
    pub threads: Option<u32>,
}

/// The flow text up to and including the step `step` (a line `path = "<step>"` of a block).
fn truncate_flow(flow: &str, step: &str) -> Result<String> {
    let mut text = String::new();
    let want = format!("path = \"{step}\"");
    for (i, block) in flow.split("[[step]]").enumerate() {
        if i > 0 {
            text.push_str("[[step]]");
        }
        text.push_str(block);
        if i > 0 && block.lines().any(|l| l.trim() == want) {
            return Ok(text);
        }
    }
    bail!("no step `{step}` in the flow file")
}

/// The kept checkpoint `run-<step>` of the variant folder `dir`, and the thread count of its
/// folder `t<threads>`. With `threads` only that folder is looked at; else exactly one folder
/// may hold the checkpoint.
fn find_checkpoint(dir: &Path, step: &str, threads: Option<u32>) -> Result<(PathBuf, u32)> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(dir)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(n) = name.strip_prefix('t').and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let p = e.path().join(format!("run-{step}"));
        if p.is_dir() && threads.is_none_or(|t| t == n) {
            found.push((p, n));
        }
    }
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!(
            "no kept checkpoint run-{step} under {}{} (run `bench flow-compare --keep-steps {step}`)",
            dir.display(),
            threads.map_or(String::new(), |t| format!(" in t{t}"))
        ),
        _ => bail!(
            "several checkpoints run-{step} under {}: {}; name one with --threads",
            dir.display(),
            found
                .iter()
                .map(|(p, _)| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Writes the DEF of the checkpoint of `step` from the variant folder `dir` of our flow: the
/// flow file up to that step and one `io.write_def`, resumed from `run-<step>` with the knobs the
/// flow ran with.
fn dump_ours(
    sc: &Path,
    dir: &Path,
    step: &str,
    out: &Path,
    threads: Option<u32>,
) -> Result<PathBuf> {
    let flow = std::fs::read_to_string(dir.join("flow.toml"))
        .with_context(|| format!("no flow.toml in {}", dir.display()))?;
    let mut text = truncate_flow(&flow, step)
        .with_context(|| format!("{}", dir.join("flow.toml").display()))?;
    let (run, threads) = find_checkpoint(dir, step, threads)?;
    let def = out.join(format!("ours-{step}.def"));
    let _ = writeln!(
        text,
        "\n[[step]]\npath = \"dump\"\ncommand = \"io.write_def\"\nparams = {{ out = \"{}\", def_version = \"5.8\", special_via_form = \"path\" }}",
        def.display()
    );
    let flow_file = out.join(format!("dump-{step}.toml"));
    std::fs::write(&flow_file, text)?;
    let sets = std::fs::read_to_string(dir.join("sets.txt"))?;
    let run_dir = out.join(format!("run-dump-{step}"));
    let _ = std::fs::remove_dir_all(&run_dir);
    let mut cmd = Command::new(sc);
    cmd.current_dir(dir)
        .arg("run")
        .arg(&flow_file)
        .args(["--color", "never", "--run-dir"])
        .arg(&run_dir)
        .args(["--from", "dump", "--to", "dump", "--input-run"])
        .arg(&run);
    for l in sets.lines() {
        cmd.arg(l);
    }
    cmd.args(["--set", &format!("run.threads={threads}")]);
    let st = cmd.status().context("cannot start sc")?;
    if !st.success() {
        bail!("sc run of the dump of `{step}` failed ({st})");
    }
    let _ = std::fs::remove_dir_all(&run_dir);
    Ok(def)
}

/// One `--def NAME=FILE`.
pub(crate) fn parse_def_arg(d: &str) -> Result<(String, PathBuf)> {
    match d.split_once('=') {
        Some((n, f)) if !n.is_empty() && !f.is_empty() => Ok((n.to_owned(), PathBuf::from(f))),
        _ => bail!("--def wants NAME=FILE, not `{d}`"),
    }
}

/// A name of a DEF from before the clock tree: the clock latency and the I/O latency do not
/// exist there, so `--propagated` is refused.
fn before_cts(name: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| matches!(w, "gp" | "dp" | "global" | "detailed" | "legalize"))
}

/// The script of one DEF.
fn script(files: &crate::cts_compare::OrFiles, def: &Path, o: &Options, work: &Path) -> String {
    let mut t = crate::cts_compare::or_read_io(files, def, &o.sdc, o.propagated);
    t.push_str("set sta_recovery_removal_checks_enabled 0\n");
    if o.propagated {
        t.push_str(crate::cts_compare::IO_PROPAGATE_TCL);
    } else {
        t.push_str("unset_propagated_clock [all_clocks]\n");
    }
    t.push_str("estimate_parasitics -placement\n");
    if o.propagated {
        t.push_str(crate::cts_compare::IO_LATENCY_TCL);
    }
    let _ = writeln!(
        t,
        "set st_unit_ps {}\nset st_propagated {}\nset st_dir {{{}}}\nset st_paths {}",
        files.time_unit_ns * 1000.0,
        i32::from(o.propagated),
        work.display(),
        o.paths
    );
    t.push_str(include_str!("stage_paths.tcl"));
    t.push_str(include_str!("stage_timing.tcl"));
    t
}

pub(crate) fn run(root: &Path, o: &Options) -> Result<()> {
    if o.propagated {
        for name in o
            .defs
            .iter()
            .map(|(n, _)| n.clone())
            .chain(o.ours_steps.iter().map(|s| format!("ours-{s}")))
        {
            if before_cts(&name) {
                bail!(
                    "--propagated is refused for `{name}`: a DEF before the clock tree has no clock latency to time (use ideal clocks)"
                );
            }
        }
    }
    std::fs::create_dir_all(&o.out)?;
    let out = std::path::absolute(&o.out)?;
    let openroad = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let (platform, lefs) = crate::place_eval::platform_files(o.kit);
    let pdir = orfs.join("flow/platforms").join(platform);
    let files = crate::cts_compare::OrFiles {
        lefs: lefs.iter().map(|l| pdir.join(l)).collect(),
        libertys: kit.libertys.clone(),
        set_rc: pdir.join("setRC.tcl"),
        time_unit_ns: o.kit.time_unit_ns(),
    };
    let mut o = Options {
        sdc: std::path::absolute(&o.sdc)?,
        defs: o.defs.clone(),
        ours_dir: o.ours_dir.clone(),
        ours_steps: o.ours_steps.clone(),
        out: out.clone(),
        ..*o
    };
    let mut defs = std::mem::take(&mut o.defs);
    let o = &o;
    if let Some(dir) = &o.ours_dir {
        for step in &o.ours_steps {
            defs.push((
                format!("ours-{step}"),
                dump_ours(&sc, &std::path::absolute(dir)?, step, &out, o.threads)?,
            ));
        }
    }
    for (name, def) in defs {
        let work = out.join(&name);
        std::fs::create_dir_all(&work)?;
        let def = std::path::absolute(def)?;
        let (_, text) = crate::route_detailed::openroad(
            &openroad,
            &work,
            "stage-timing",
            &script(&files, &def, o, &work),
        )?;
        println!("== {name} ({})", def.display());
        for l in text.lines() {
            if l.starts_with("ST_")
                || l.starts_with("Clock ")
                || l.contains("skew")
                || l.contains("latency")
            {
                println!("{l}");
            }
        }
        std::fs::write(work.join("stage-timing.txt"), &text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `report_checks -format full_clock_expanded -fields {input_pins slew cap fanout}` text of
    /// three paths: from an input port, from a falling edge flop with a clock buffer, and to an
    /// output port. Hand-written in the column layout of the timer.
    const PATHS: &str = "\
Startpoint: in1 (input port clocked by clk)
Endpoint: r1 (rising edge-triggered flip-flop clocked by clk)
Path Group: clk
Path Type: max

Fanout     Cap    Slew   Delay    Time   Description
-----------------------------------------------------------------
                  0.0000    0.0000   clock clk (rise edge)
                            0.0000    0.0000   clock network delay (ideal)
                            2.0000    2.0000 v input external delay
     2    0.0225    0.1000    0.5000    2.5000 v in1 (in)
                  0.1000    0.0000    2.5000 v u1/A (sky130_fd_sc_hd__buf_1)
     2    0.0100    0.2000    0.3000    2.8000 v u1/X (sky130_fd_sc_hd__buf_1)
                  0.2000    0.1000    2.9000 v u2/A (sky130_fd_sc_hd__nand2_1)
     1    0.0050    0.1000    0.2000    3.1000 ^ u2/Y (sky130_fd_sc_hd__nand2_1)
                  0.1000    0.0500    3.1500 ^ r1/D (sky130_fd_sc_hd__dfxtp_1)
                                      3.1500   data arrival time

                 10.0000   10.0000   clock clk (rise edge)
                  0.0000   10.0000   clock source latency
                  0.1000    0.0000   10.0000 ^ clk (in)
                  0.1000    0.0000   10.0000 ^ cb/A (sky130_fd_sc_hd__clkbuf_4)
     1    0.0100    0.1000    0.2000   10.2000 ^ cb/X (sky130_fd_sc_hd__clkbuf_4)
                  0.1000    0.0000   10.2000 ^ r1/CLK (sky130_fd_sc_hd__dfxtp_1)
                                     10.2000   data required time
                                      7.0500   slack (MET)


Startpoint: r2 (falling edge-triggered flip-flop clocked by clk)
Endpoint: r3 (rising edge-triggered flip-flop clocked by clk)
Path Group: clk
Path Type: max

Fanout     Cap    Slew   Delay    Time   Description
-----------------------------------------------------------------
                  5.0000    5.0000   clock clk (fall edge)
                  0.0000    5.0000   clock source latency
                  0.1000    0.0000    5.0000 v clk (in)
                  0.1000    0.0000    5.0000 v cb/A (sky130_fd_sc_hd__clkbuf_4)
     1    0.0100    0.1000    0.2000    5.2000 v cb/X (sky130_fd_sc_hd__clkbuf_4)
                  0.1000    0.0000    5.2000 v r2/CLK (sky130_fd_sc_hd__dfxtp_1)
     1    0.0050    0.1000    0.4000    5.6000 v r2/Q (sky130_fd_sc_hd__dfxtp_1)
                  0.1000    0.0300    5.6300 v u3/A (sky130_fd_sc_hd__clkinv_1)
     1    0.0050    0.1000    0.1000    5.7300 ^ u3/Y (sky130_fd_sc_hd__clkinv_1)
                  0.1000    0.0200    5.7500 ^ r3/D (sky130_fd_sc_hd__dfxtp_1)
                                      5.7500   data arrival time

                 10.0000   10.0000   clock clk (rise edge)
                  0.0000   10.0000   clock source latency
                  0.1000    0.0000   10.0000 ^ clk (in)
                  0.1000    0.0000   10.0000 ^ cb/A (sky130_fd_sc_hd__clkbuf_4)
     1    0.0100    0.1000    0.3000   10.3000 ^ cb/X (sky130_fd_sc_hd__clkbuf_4)
                  0.1000    0.0000   10.3000 ^ r3/CLK (sky130_fd_sc_hd__dfxtp_1)
                                     10.3000   data required time
                                      4.5500   slack (MET)


Startpoint: r1 (rising edge-triggered flip-flop clocked by clk)
Endpoint: out1 (output port clocked by clk)
Path Group: clk
Path Type: max

Fanout     Cap    Slew   Delay    Time   Description
-----------------------------------------------------------------
                  0.0000    0.0000   clock clk (rise edge)
                  0.0000    0.0000   clock source latency
                  0.1000    0.0000    0.0000 ^ clk (in)
                  0.1000    0.0000    0.0000 ^ cb/A (sky130_fd_sc_hd__clkbuf_4)
     1    0.0100    0.1000    0.2500    0.2500 ^ cb/X (sky130_fd_sc_hd__clkbuf_4)
                  0.1000    0.0000    0.2500 ^ r1/CLK (sky130_fd_sc_hd__dfxtp_1)
     1    0.0050    0.1000    0.4000    0.6500 ^ r1/Q (sky130_fd_sc_hd__dfxtp_1)
                  0.1000    0.0400    0.6900 ^ out1 (out)
                                      0.6900   data arrival time

                 10.0000   10.0000   clock clk (rise edge)
                  0.3000   10.3000   clock network delay (propagated)
                 -2.0000    8.3000   output external delay
                                      8.3000   data required time
                                      7.6100   slack (MET)
";

    /// The split of the recorded text by `stage_paths.tcl` in the Tcl of `OpenSTA`, with a length
    /// of 120 um and buffers by name as stand-ins for the design database and the library.
    fn split_rows() -> Option<Vec<Vec<String>>> {
        let root = std::env::var_os("SC_OPENSTA")?;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("paths.txt"), PATHS).unwrap();
        let script = format!(
            "{}\nproc st_pin_len {{pin}} {{ return 120.0 }}\n\
             proc st_is_buf {{cell}} {{ return [regexp {{__buf_}} $cell] }}\n\
             set fh [open {}/paths.txt r]\nset text [read $fh]\nclose $fh\n\
             foreach r [st_split $text] {{\n\
               lassign $r sp ep slack launch capture stages port\n\
               puts \"ROW $sp $ep $slack [expr {{$launch eq {{}} ? {{-}} : $launch}}] \
             [expr {{$capture eq {{}} ? {{-}} : $capture}}] $port [llength $stages]\"\n\
               foreach s $stages {{ puts \"STG [join $s {{ }}]\" }}\n}}\n",
            include_str!("stage_paths.tcl"),
            dir.path().display()
        );
        let file = dir.path().join("t.tcl");
        std::fs::write(&file, script).unwrap();
        let bin = Path::new(&root).join("bin/sta");
        let out = crate::reference::run_script("OpenSTA", &bin, &file).unwrap();
        Some(
            out.lines()
                .filter(|l| l.starts_with("ROW ") || l.starts_with("STG "))
                .map(|l| l.split_whitespace().map(str::to_owned).collect())
                .collect(),
        )
    }

    fn close(a: &str, b: f64) {
        let a: f64 = a.parse().unwrap_or_else(|_| panic!("not a number: {a}"));
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    /// A path from an input port keeps its stages (the port wire joins the first stage), a
    /// falling edge launch is taken relative to its own edge, and a path to an output port has
    /// the `clock network delay` as capture latency and the port wire on its last stage.
    #[test]
    fn the_path_split_handles_ports_and_falling_edges() {
        let Some(rows) = split_rows() else {
            eprintln!("SC_OPENSTA is not set: the OpenSTA run is left out");
            return;
        };
        // Three ROW lines and 2, 2 and 1 STG lines, in the order of the text.
        assert_eq!(rows.len(), 8, "{rows:?}");
        // ROW sp ep slack launch capture port stages.
        let r = &rows[0];
        assert_eq!(r[1..3], ["in1", "r1"]);
        close(&r[3], 7.05);
        close(&r[4], 0.0);
        close(&r[5], 0.2);
        assert_eq!(r[6..], ["1", "2"]);
        // STG cell wire length buffer cell fanout instance. u1: cell 0.3, wire 0.1 (u1 to u2)
        // plus the port wire 0.5; u2: cell 0.2, wire 0.05.
        let s = &rows[1];
        close(&s[1], 0.3);
        close(&s[2], 0.6);
        close(&s[3], 120.0);
        assert_eq!(s[4], "1", "u1 is a buffer");
        let s = &rows[2];
        close(&s[1], 0.2);
        close(&s[2], 0.05);
        assert_eq!(s[4], "0");
        // Falling edge launch: 5.2 is 0.2 after its edge at 5.0; capture 10.3 less 10.0.
        let r = &rows[3];
        assert_eq!(r[1..3], ["r2", "r3"]);
        close(&r[4], 0.2);
        close(&r[5], 0.3);
        assert_eq!(r[6..], ["0", "2"]);
        // Output port end: the capture is the network delay; the last wire is the port's.
        let r = &rows[6];
        assert_eq!(r[1..3], ["r1", "out1"]);
        close(&r[4], 0.25);
        close(&r[5], 0.3);
        assert_eq!(r[6..], ["0", "1"]);
        let s = &rows[7];
        close(&s[1], 0.4);
        close(&s[2], 0.04);
    }

    #[test]
    fn a_def_argument_wants_name_and_file() {
        assert_eq!(
            parse_def_arg("orfs-gp=a/b.def").unwrap(),
            ("orfs-gp".to_owned(), PathBuf::from("a/b.def"))
        );
        // Only the first `=` splits.
        assert_eq!(
            parse_def_arg("n=a=b.def").unwrap().1,
            PathBuf::from("a=b.def")
        );
        for bad in ["a.def", "=a.def", "name=", ""] {
            let e = parse_def_arg(bad).unwrap_err().to_string();
            assert!(e.contains("NAME=FILE") && e.contains(bad), "{e}");
        }
    }

    const FLOW: &str = "title = \"x\"\n\n[[step]]\npath = \"global\"\ncommand = \"place.global\"\n\n[[step]]\npath = \"legalize\"\ncommand = \"place.legalize\"\nparams = { note = \"path = detailed\" }\n\n[[step]]\npath = \"detailed\"\ncommand = \"place.detailed\"\n\n[[step]]\npath = \"cts\"\ncommand = \"cts.build\"\n";

    #[test]
    fn the_flow_is_cut_after_the_named_step() {
        let t = truncate_flow(FLOW, "legalize").unwrap();
        assert!(t.starts_with("title = \"x\""), "{t}");
        assert!(
            t.contains("path = \"global\"") && t.contains("place.legalize"),
            "{t}"
        );
        assert!(
            !t.contains("place.detailed") && !t.contains("cts.build"),
            "{t}"
        );
        let t = truncate_flow(FLOW, "detailed").unwrap();
        assert!(
            t.contains("place.detailed") && !t.contains("cts.build"),
            "{t}"
        );
        let t = truncate_flow(FLOW, "cts").unwrap();
        assert!(t.ends_with("cts.build\"\n"), "{t}");
        let e = truncate_flow(FLOW, "glob").unwrap_err().to_string();
        assert!(e.contains("no step `glob`"), "{e}");
    }

    #[test]
    fn the_checkpoint_folder_is_named_or_unique() {
        let d = tempfile::tempdir().unwrap();
        for t in ["t1", "t4"] {
            std::fs::create_dir_all(d.path().join(t).join("run-cts")).unwrap();
        }
        std::fs::create_dir_all(d.path().join("t1").join("run-global")).unwrap();
        std::fs::create_dir_all(d.path().join("other").join("run-global")).unwrap();
        let (p, n) = find_checkpoint(d.path(), "global", None).unwrap();
        assert_eq!(n, 1);
        assert!(p.ends_with("t1/run-global"), "{p:?}");
        let (p, n) = find_checkpoint(d.path(), "cts", Some(4)).unwrap();
        assert_eq!(n, 4);
        assert!(p.ends_with("t4/run-cts"), "{p:?}");
        let e = find_checkpoint(d.path(), "cts", None)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("several checkpoints run-cts") && e.contains("t1") && e.contains("t4"),
            "{e}"
        );
        let e = find_checkpoint(d.path(), "cts", Some(2))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("no kept checkpoint run-cts") && e.contains("in t2"),
            "{e}"
        );
    }

    #[test]
    fn propagated_clocks_are_refused_before_the_clock_tree() {
        for n in [
            "orfs-gp",
            "stage-dp",
            "ours-global",
            "ours-detailed",
            "x_gp_y",
        ] {
            assert!(before_cts(n), "{n}");
        }
        for n in ["orfs-cts", "ours-cts", "ours-route", "gpu"] {
            assert!(!before_cts(n), "{n}");
        }
    }
}
