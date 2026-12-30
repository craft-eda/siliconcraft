//! `sram demo`: a small sky130 design with one generated SRAM, placed and timed by `siliconcraft`.
//!
//! The design registers an address, data and two controls, feeds them to a 128 x 32 SRAM and
//! registers its output (76 flip-flops and the SRAM). The command
//!
//! 1. generates the views of the SRAM (`sram gen`) and builds a compiled library from them,
//! 2. runs `siliconcraft`: `lib.load`, `io.read_verilog`, `io.read_sdc`, `floorplan.init` with the SRAM as
//!    a movable macro, mixed-size `place.global`, `place.legalize`, `place.detailed`,
//!    `place.check`, `timing.report` and `io.write_def`,
//! 3. checks the result: the SRAM is placed on the row and site grid inside the core, the
//!    report marks the estimated view, and the clock-to-q and setup arcs of the SRAM are in the
//!    worst paths,
//! 4. with `OpenSTA` (`SC_OPENSTA`): reads the generated Liberty next to the sky130 one and times
//!    the same netlist, and compares the worst slacks with `siliconcraft` without wires; with `OpenROAD`
//!    (`SC_OPENROAD`): reads the generated LEF, so that both external tools have read the
//!    same bytes.
//!
//! Not part of CI (the `OpenSTA` and `OpenROAD` parts need `nix develop .#ref`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::Profile;
use super::views::{MacroSpec, Ports, Tech, generate};
use crate::sc_tools::{build_sclib, sc, sc_binary};
use crate::sta_text::{parse_summary, run_sta};

const WORDS: u32 = 128;
const BITS: u32 = 32;
const NAME: &str = "sc_sram_128x32_1rw";

/// The spec of the SRAM of the demo.
fn spec() -> MacroSpec {
    MacroSpec {
        name: NAME.to_owned(),
        words: WORDS,
        bits: BITS,
        mux: None,
        ports: Ports::OneRw,
        write_mask: 0,
        pin_names: None,
    }
}

/// The netlist: registered inputs, the SRAM, registered outputs.
fn netlist() -> String {
    let abits = WORDS.ilog2();
    let mut s = String::new();
    let _ = writeln!(
        s,
        "// The demo design of `cargo xtask sram demo`: a {WORDS} x {BITS} SRAM between registers."
    );
    let _ = writeln!(
        s,
        "module sram_demo (clk, en, we, a, d, q);\n  input clk;\n  input en;\n  input we;\n  \
         input [{}:0] a;\n  input [{}:0] d;\n  output [{}:0] q;",
        abits - 1,
        BITS - 1,
        BITS - 1
    );
    let _ = writeln!(
        s,
        "  wire en_q, we_q;\n  wire [{}:0] a_q;\n  wire [{}:0] d_q;\n  wire [{}:0] ram_q;",
        abits - 1,
        BITS - 1,
        BITS - 1
    );
    let ff = |s: &mut String, name: &str, d: &str, q: &str| {
        let _ = writeln!(
            s,
            "  sky130_fd_sc_hd__dfxtp_1 {name} (.CLK(clk), .D({d}), .Q({q}));"
        );
    };
    ff(&mut s, "u_en", "en", "en_q");
    ff(&mut s, "u_we", "we", "we_q");
    for i in 0..abits {
        ff(
            &mut s,
            &format!("u_a{i}"),
            &format!("a[{i}]"),
            &format!("a_q[{i}]"),
        );
    }
    for i in 0..BITS {
        ff(
            &mut s,
            &format!("u_d{i}"),
            &format!("d[{i}]"),
            &format!("d_q[{i}]"),
        );
        ff(
            &mut s,
            &format!("u_q{i}"),
            &format!("ram_q[{i}]"),
            &format!("q[{i}]"),
        );
    }
    let _ = writeln!(
        s,
        "  {NAME} u_ram (.clk0(clk), .csb0(en_q), .web0(we_q), .addr0(a_q), .din0(d_q), \
         .dout0(ram_q));\nendmodule"
    );
    s
}

const SDC: &str = "# The constraints of the demo design: one 4 ns clock, 0.5 ns input and output delays.\n\
create_clock -name clk -period 4 [get_ports clk]\n\
set_input_delay -clock clk 0.5 [get_ports {en we a[*] d[*]}]\n\
set_output_delay -clock clk 0.5 [get_ports {q[*]}]\n\
set_load 0.01 [all_outputs]\n";

fn flow(hd: &Path, sram: &Path, netlist: &Path, sdc: &Path, out: &Path) -> String {
    let steps: [(&str, &str, String); 10] = [
        (
            "load",
            "lib.load",
            format!(
                "corner = \"tt\", sclib = [\"{}\", \"{}\"]",
                hd.display(),
                sram.display()
            ),
        ),
        (
            "netlist",
            "io.read_verilog",
            format!("files = [\"{}\"]", netlist.display()),
        ),
        (
            "constraints",
            "io.read_sdc",
            format!("files = [\"{}\"]", sdc.display()),
        ),
        (
            "floorplan",
            "floorplan.init",
            "utilisation = 0.4, aspect_ratio = 1.0, core_margin_um = 5.0, site = \"unithd\", \
             io_layers_horizontal = [\"met3\"], io_layers_vertical = [\"met2\"], macros = \"movable\""
                .to_owned(),
        ),
        ("global", "place.global", "init = \"center\"".to_owned()),
        ("legalize", "place.legalize", "scope = \"all\"".to_owned()),
        ("detailed", "place.detailed", String::new()),
        ("check", "place.check", "require = \"legal\"".to_owned()),
        (
            "report",
            "timing.report",
            format!(
                "out_dir = \"{}\", paths = 3, digits = 3, fanout = false, cap = false, nets = false, \
                 summary = true, paths_txt = true, paths_json = true, points = true, paths_per_endpoint = 1, endpoint_slacks = \"none\", slack_bins = []",
                out.join("report").display()
            ),
        ),
        (
            "def",
            "io.write_def",
            format!(
                "out = \"{}\", def_version = \"5.8\"",
                out.join("placed.def").display()
            ),
        ),
    ];
    let mut s = String::from("# Written by `cargo xtask sram demo`.\n");
    for (path, command, params) in steps {
        let _ = write!(
            s,
            "\n[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {{ {params} }}\n"
        );
    }
    s
}

/// The placement of the instance `inst` in a DEF: `(x, y)` in DBU.
fn def_location(def: &str, inst: &str) -> Option<(i64, i64)> {
    let line = def
        .lines()
        .find(|l| l.trim_start().starts_with(&format!("- {inst} ")))?;
    let at = line.split("( ").nth(1)?;
    let mut n = at.split_whitespace();
    Some((n.next()?.parse().ok()?, n.next()?.parse().ok()?))
}

/// The first `ROW` origin and the die area of a DEF.
fn def_core(def: &str) -> Option<(i64, i64, i64, i64)> {
    let die = def.lines().find(|l| l.starts_with("DIEAREA"))?;
    let nums: Vec<i64> = die
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    let [x0, y0, x1, y1] = nums[..] else {
        return None;
    };
    Some((x0, y0, x1, y1))
}

/// The origin of the first `ROW` of a DEF.
fn def_row0(def: &str) -> Option<(i64, i64)> {
    let line = def.lines().find(|l| l.starts_with("ROW "))?;
    let f: Vec<&str> = line.split_whitespace().collect();
    Some((f.get(3)?.parse().ok()?, f.get(4)?.parse().ok()?))
}

fn run_tool(bin: &Path, args: &[&str], script: &Path, log: &Path) -> Result<String> {
    let out = Command::new(bin)
        .args(args)
        .arg(script)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(log, &text)?;
    if !out.status.success() {
        bail!("{} exited with {}:\n{text}", bin.display(), out.status);
    }
    Ok(text)
}

/// Runs the demo.
///
/// # Errors
/// A step fails or a check on the result does not hold.
#[allow(clippy::too_many_lines, reason = "one block per step of the demo")]
#[allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    reason = "x, y, w, h and microns for printing"
)]
pub fn run(root: &Path, out: &Path, opensta: bool) -> Result<()> {
    let hd = PathBuf::from(
        std::env::var_os("SC_SKY130_HD").context("SC_SKY130_HD is not set; use `nix develop`")?,
    );
    let tlef = hd.join("sky130_fd_sc_hd__nom.tlef");
    if out.exists() {
        std::fs::remove_dir_all(out)?;
    }
    std::fs::create_dir_all(out.join("views"))?;

    // 1. The views and their library.
    let profile = Profile::builtin();
    let views = generate(&spec(), &profile, &Tech::from_lef(&tlef, &profile)?, false)?;
    let lef = out.join("views").join(format!("{NAME}.lef"));
    let lib = out.join("views").join(format!("{NAME}.lib"));
    std::fs::write(&lef, &views.lef)?;
    std::fs::write(&lib, &views.lib)?;
    println!("{}", views.summary);
    let bin = sc_binary(root)?;
    let hd_sclib = build_sclib(root, &hd, &bin)?;
    let sram_sclib = out.join("sram.sclib");
    sc(
        &bin,
        &[
            "lib".into(),
            "build".into(),
            "--liberty".into(),
            lib.display().to_string(),
            "--tech-lef".into(),
            tlef.display().to_string(),
            "--cell-lefs".into(),
            lef.display().to_string(),
            "--out".into(),
            sram_sclib.display().to_string(),
        ],
    )?;

    // 2. The flow.
    let nl = out.join("sram_demo.v");
    let sdc = out.join("sram_demo.sdc");
    std::fs::write(&nl, netlist())?;
    std::fs::write(&sdc, SDC)?;
    let flow_file = out.join("flow.toml");
    std::fs::write(&flow_file, flow(&hd_sclib, &sram_sclib, &nl, &sdc, out))?;
    let log = sc(
        &bin,
        &[
            "run".into(),
            flow_file.display().to_string(),
            "--run-dir".into(),
            out.join("run").display().to_string(),
        ],
    )?;
    std::fs::write(out.join("sc.log"), &log)?;
    for l in log.lines().filter(|l| {
        l.starts_with("note[FLP") || l.starts_with("note[TIM0707") || l.starts_with("warning")
    }) {
        println!("sc: {l}");
    }

    // 3. Checks on the result.
    let def = std::fs::read_to_string(out.join("placed.def"))?;
    let (x, y) = def_location(&def, "u_ram").context("u_ram is not placed in the DEF")?;
    let (w, h) = {
        let (mw, mh) = sizes(&views.lef)?;
        (mw, mh)
    };
    let (x0, y0, x1, y1) = def_core(&def).context("no DIEAREA")?;
    if x < x0 || y < y0 || x + w > x1 || y + h > y1 {
        bail!("u_ram at ({x}, {y}) of {w} by {h} is outside the die ({x0}, {y0}) ({x1}, {y1})");
    }
    let (rx, ry) = def_row0(&def).context("no ROW in the DEF")?;
    if (x - rx) % 460 != 0 || (y - ry) % 2720 != 0 {
        bail!("u_ram at ({x}, {y}) is not on the site grid of the rows from ({rx}, {ry})");
    }
    let summary = std::fs::read_to_string(out.join("report/summary.txt"))?;
    let paths = std::fs::read_to_string(out.join("report/paths.txt"))?;
    if !summary.contains(&format!("Estimated macro views: {NAME} x 1")) {
        bail!("summary.txt does not mark the estimated view:\n{summary}");
    }
    if !paths.contains("clk0") || !paths.contains("Estimated macro views") {
        bail!("paths.txt shows no path through the SRAM:\n{paths}");
    }
    if !log.contains("TIM0707") || !log.contains("FLP0017") {
        bail!("the estimated-view notes are missing from the run:\n{log}");
    }
    let ours = parse_summary(&summary).context("no (total) rows in summary.txt")?;
    println!(
        "placed: u_ram at ({}, {}) um, size {} by {} um; sc setup worst {:.4} ns, hold worst {:.4} ns, {} endpoints",
        x as f64 / 1000.0,
        y as f64 / 1000.0,
        w as f64 / 1000.0,
        h as f64 / 1000.0,
        ours.setup_worst,
        ours.hold_worst,
        ours.counts.endpoints
    );

    // 4. The external tools read the same files.
    if !opensta {
        return Ok(());
    }
    let sta = crate::reference::binary("OpenSTA", "SC_OPENSTA", "bin/sta")?;
    let script = out.join("sta.tcl");
    std::fs::write(
        &script,
        format!(
            "read_liberty {hdlib}\nread_liberty {lib}\nread_verilog {nl}\nlink_design sram_demo\n\
             read_sdc {sdc}\nreport_worst_slack -max -digits 4\nreport_worst_slack -min -digits 4\n\
             report_wns -digits 4\nreport_tns -digits 4\n\
             puts \"ENDPOINTS [llength [sta::endpoints]]\"\n\
             report_checks -path_delay max -through {{u_ram/dout0[0]}} -format full -digits 3\n\
             report_checks -path_delay max -to {{u_ram/addr0[0]}} -format full -digits 3\n",
            hdlib = hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib").display(),
            lib = lib.display(),
            nl = nl.display(),
            sdc = sdc.display(),
        ),
    )?;
    let sta_text = run_sta(&sta, &script, &out.join("sta.log"))?;
    let theirs = crate::sta_text::parse_sta(&sta_text).context("no numbers in OpenSTA output")?;
    println!(
        "OpenSTA: setup worst {:.4} ns, hold worst {:.4} ns, {} endpoints",
        theirs.setup_worst, theirs.hold_worst, theirs.counts.endpoints
    );
    if theirs.counts.endpoints != ours.counts.endpoints {
        bail!(
            "endpoints differ: sc {}, OpenSTA {}",
            ours.counts.endpoints,
            theirs.counts.endpoints
        );
    }
    if !sta_text.contains("u_ram/clk0") || !sta_text.contains("u_ram/dout0[0]") {
        bail!("OpenSTA reports no path through the SRAM:\n{sta_text}");
    }
    let or = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let tcl = out.join("openroad.tcl");
    std::fs::write(
        &tcl,
        format!(
            "read_lef {}\nread_lef {}\nforeach lib [[ord::get_db] getLibs] {{ foreach m [$lib getMasters] {{ \
             if {{[$m getName] == \"{NAME}\"}} {{ puts \"MASTER [$m getName] [$m getType] [$m getWidth] [$m getHeight] \
             [llength [$m getMTerms]]\" }} }} }}\n",
            tlef.display(),
            lef.display()
        ),
    )?;
    let or_text = run_tool(
        &or,
        &["-no_init", "-no_splash", "-exit"],
        &tcl,
        &out.join("openroad.log"),
    )?;
    let want = format!("MASTER {NAME} BLOCK {w} {h} ");
    if !or_text.contains(&want) || or_text.contains("ERROR") {
        bail!("OpenROAD did not read the LEF as expected (wanted `{want}`):\n{or_text}");
    }
    println!("OpenROAD: read the LEF, master {NAME} BLOCK {w} by {h} DBU");
    let d = (ours.setup_worst - theirs.setup_worst).abs();
    println!(
        "setup worst slack, sc against OpenSTA (no wires, delay mode of the knob): difference {d:.4} ns"
    );
    Ok(())
}

/// The `SIZE` of the macro of a generated LEF in DBU.
fn sizes(lef: &str) -> Result<(i64, i64)> {
    let line = lef
        .lines()
        .find(|l| l.trim_start().starts_with("SIZE "))
        .context("no SIZE")?;
    let v: Vec<f64> = line
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    let [w, h] = v[..] else {
        bail!("bad SIZE line {line}")
    };
    #[allow(clippy::cast_possible_truncation, reason = "microns times 1000, small")]
    Ok(((w * 1000.0).round() as i64, (h * 1000.0).round() as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_netlist_has_one_sram_and_the_flops() {
        let n = netlist();
        assert_eq!(
            n.matches("sky130_fd_sc_hd__dfxtp_1 ").count(),
            2 + 7 + 32 + 32
        );
        assert_eq!(n.matches(&format!("{NAME} u_ram")).count(), 1);
    }

    #[test]
    fn locations_are_read_from_a_def() {
        let def = "COMPONENTS 2 ;\n   - u_a sky130 + PLACED ( 1000 2720 ) N ;\n   - u_ram m + FIXED ( 5 6 ) FS ;\nEND COMPONENTS\n";
        assert_eq!(def_location(def, "u_ram"), Some((5, 6)));
        assert_eq!(def_location(def, "u_a"), Some((1000, 2720)));
        assert_eq!(def_location(def, "nope"), None);
    }

    #[test]
    fn the_size_is_read_from_the_lef() {
        assert_eq!(
            sizes("  SIZE 464.6 BY 397.12 ;\n").unwrap(),
            (464_600, 397_120)
        );
    }
}
