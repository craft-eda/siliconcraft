//! `cargo xtask bench spice`: a stage of a design against ngspice, with our wire model and
//! `OpenSTA` beside it.
//!
//! A stage is a driver cell with a linear input ramp and a load: one capacitor, a pi, or the RC
//! network of one net of a SPEF file (ours or `OpenROAD`'s), with the Liberty capacitance of the
//! receiver pins at its sinks. The list is a TOML file (`bench/reference/spice/stages.toml`).
//!
//! For each stage ngspice (`SC_NGSPICE`) runs the transistor netlist of the cell and the models of
//! `SC_SKY130_SPICE`, once on the load and once on one capacitor of the total load. The netlists
//! have no layout parasitics, so the gate is stronger than the Liberty tables say; the measure of
//! a load is therefore the ratio to the same side's value on the total capacitor, as on the
//! "Delay calculation" page. Our side is `sc_timing::wire` on the same network (not the Steiner
//! tree of the design), `OpenSTA` (`SC_OPENSTA`) reads a design of the driver and its receivers
//! with the net as SPEF. Each result is one row per stage: the driver slew, and the delay and slew
//! at the sink with the largest slew in SPICE. Not part of CI; needs `nix develop .#ref`.

#![allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "a measurement: a command line tool that runs external processes"
)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use sc_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::Rf;
use sc_timing::delay::{ArcRec, DelayMode, PackedLib, PinThr, calc, out_edges};
use sc_timing::wire::ceff::{arc_resistance, ceff};
use sc_timing::wire::elmore::{RcTree, elmore};
use sc_timing::wire::pi::pi_model;
use sc_timing::wire::sink::{Drive, SinkOut, sink_ceff};
use serde::{Deserialize, Serialize};

use crate::timing::extract;

/// The supply of the `tt_025C_1v80` corner of the tables.
const VDD: f64 = 1.8;
/// The time before the input ramp starts, in ps.
const START_PS: f64 = 200.0;

/// The command line.
pub struct Options {
    /// The stage list.
    pub stages: PathBuf,
    /// Only the stages whose name contains this text.
    pub only: Option<String>,
    /// The folder of decks and results.
    pub out: Option<PathBuf>,
    /// Leave out `OpenSTA`.
    pub no_opensta: bool,
}

/// The file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stages {
    stage: Vec<Stage>,
}

/// One stage of the list.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    /// The name in the report.
    name: String,
    /// Where the numbers come from.
    source: String,
    /// The full name of the Liberty cell.
    cell: String,
    /// The input pin that switches.
    from: String,
    /// The output pin.
    to: String,
    /// The other inputs, 0 or 1 for the rail.
    #[serde(default)]
    side: BTreeMap<String, u8>,
    /// The edge at the input pin, `rise` or `fall`.
    in_edge: String,
    /// The slew of the input ramp between the slew thresholds, in ps.
    in_slew_ps: f64,
    /// A load of one capacitor, in fF.
    cap_ff: Option<f64>,
    /// A load of a pi, `C2` in fF, `R` in kOhm, `C1` in fF.
    pi: Option<[f64; 3]>,
    /// A load from a SPEF file (relative to the stage list).
    spef: Option<String>,
    /// The net of `spef`.
    net: Option<String>,
}

/// A receiver pin.
#[derive(Clone, Debug)]
struct Sink {
    node: usize,
    cell: String,
    pin: String,
}

/// An RC network from the driver pin (node 0).
#[derive(Clone, Debug, Default)]
struct Network {
    node_count: usize,
    /// Resistors in kOhm.
    res: Vec<(usize, usize, f64)>,
    /// The wire capacitance in fF at each node.
    wire_c: Vec<f64>,
    sinks: Vec<Sink>,
}

impl Network {
    fn wire_total(&self) -> f64 {
        self.wire_c.iter().sum()
    }

    /// The network of a capacitor.
    fn capacitor(c: f64) -> Network {
        Network {
            node_count: 1,
            res: Vec::new(),
            wire_c: vec![c],
            sinks: Vec::new(),
        }
    }

    /// The network of a pi; `C1` is the far node and the measured sink, without a pin.
    fn pi(c2: f64, r: f64, c1: f64) -> Network {
        Network {
            node_count: 2,
            res: vec![(0, 1, r)],
            wire_c: vec![c2, c1],
            sinks: vec![Sink {
                node: 1,
                cell: String::new(),
                pin: String::new(),
            }],
        }
    }

    /// The network of a net of a SPEF file. Resistors of a node to itself are dropped.
    fn from_spef(net: &extract::Net, cells: &BTreeMap<String, String>) -> Result<Network> {
        let driver = net.driver.clone().context("the net has no driver")?;
        let mut ids: BTreeMap<String, usize> = BTreeMap::new();
        ids.insert(driver, 0);
        let mut id = |n: &str| -> usize {
            let fresh = ids.len();
            *ids.entry(n.to_owned()).or_insert(fresh)
        };
        let mut res = Vec::new();
        for (a, b, r) in &net.res {
            if a != b {
                res.push((id(a), id(b), *r));
            }
        }
        let caps: Vec<(usize, f64)> = net.caps.iter().map(|(n, c)| (id(n), *c)).collect();
        let sinks: Vec<(usize, String)> = net.sinks.iter().map(|s| (id(s), s.clone())).collect();
        let mut wire_c = vec![0.0; ids.len()];
        for (n, c) in caps {
            wire_c[n] += c;
        }
        let mut out = Vec::new();
        for (node, name) in sinks {
            let (_, pin) = name
                .rsplit_once('/')
                .with_context(|| format!("sink {name} is a port"))?;
            let cell = cells
                .get(&name)
                .with_context(|| format!("no cell for sink {name}"))?;
            out.push(Sink {
                node,
                cell: cell.clone(),
                pin: pin.to_owned(),
            });
        }
        Ok(Network {
            node_count: ids.len(),
            res,
            wire_c,
            sinks: out,
        })
    }

    /// The RC tree from node 0, with the lumped capacitance of each node, and the tree node of
    /// each network node. Fails when the resistors do not form a tree over the nodes.
    fn tree(&self, pin_c: &[f64]) -> Result<(RcTree, Vec<u32>)> {
        let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); self.node_count];
        for &(a, b, r) in &self.res {
            adj[a].push((b, r));
            adj[b].push((a, r));
        }
        let mut of = vec![u32::MAX; self.node_count];
        let mut t = RcTree {
            parent: vec![0],
            r: vec![0.0],
            c: vec![self.wire_c[0] + pin_c[0]],
            edge_c: vec![0.0],
            pin_c: vec![self.wire_c[0] + pin_c[0]],
            node: Vec::new(),
        };
        of[0] = 0;
        let mut q = VecDeque::from([0_usize]);
        let mut edges = 0;
        while let Some(n) = q.pop_front() {
            for &(m, r) in &adj[n] {
                if of[m] != u32::MAX {
                    continue;
                }
                edges += 1;
                of[m] = u32::try_from(t.parent.len())?;
                t.parent.push(of[n]);
                t.r.push(r);
                let c = self.wire_c[m] + pin_c[m];
                t.c.push(c);
                t.edge_c.push(0.0);
                t.pin_c.push(c);
                q.push_back(m);
            }
        }
        if edges != self.res.len() || edges + 1 != self.node_count {
            bail!(
                "the resistors do not form a tree: {} resistors, {} nodes, {edges} reached",
                self.res.len(),
                self.node_count
            );
        }
        t.node.clone_from(&of);
        Ok((t, of))
    }
}

/// The result of one side at one point: delay from the input threshold crossing and slew, in ps.
#[derive(Clone, Copy, Debug, Default, Serialize)]
struct Point {
    delay: f64,
    slew: f64,
}

/// How the netlist is brought to the tables on a capacitor.
#[derive(Clone, Copy, Debug, Serialize)]
enum Cal {
    /// As it is.
    None,
    /// A series resistance at the output, in kOhm.
    Rs(f64),
    /// Every transistor this many times in parallel, the same as its width times it.
    Width(f64),
}

/// One SPICE reference of a row, and the two sink rules fed its driver slew.
#[derive(Clone, Debug, Serialize)]
struct Reference {
    cal: Cal,
    /// On the total capacitor.
    cap: Point,
    /// At the driver pin on the load.
    driver: Point,
    /// At the compared sink.
    sink: Option<Point>,
    /// The timer's rule fed this reference's driver delay and slew.
    sink_new: Option<Point>,
    /// The ramp through the pole fed the same.
    sink_ramp: Option<Point>,
}

/// One row: delays from the input threshold crossing, slews in ps.
#[derive(Clone, Debug, Serialize)]
struct Row {
    name: String,
    source: String,
    cell: String,
    in_edge: String,
    out_edge: String,
    in_slew_ps: f64,
    c_total_ff: f64,
    pi: [f64; 3],
    rd_kohm: f64,
    max_elmore_ps: f64,
    /// The pin name of the sink all sides are compared at (the largest slew of the width
    /// reference); none for a load without a sink.
    sink: Option<String>,
    sink_elmore_ps: Option<f64>,
    table_cap: Point,
    references: Vec<Reference>,
    ours_driver: Point,
    ours_sink: Option<Point>,
    /// Our driver with the ramp of the driver slew through the pole.
    ours_sink_ramp: Option<Point>,
    /// Our rule with the driver resistance times 0.7 and 1.3.
    ours_sink_rd: [Option<Point>; 2],
    sta_driver: Option<Point>,
    sta_sink: Option<Point>,
}

/// The sky130 Liberty set of `SC_SKY130_HD`.
fn libset() -> Result<(LibSet, PathBuf)> {
    let dir = PathBuf::from(std::env::var_os("SC_SKY130_HD").context("SC_SKY130_HD is not set")?);
    let read = |p: &Path| -> Result<SourceFile> {
        Ok(SourceFile {
            bytes: std::fs::read(p).with_context(|| p.display().to_string())?,
            path: p.display().to_string(),
        })
    };
    let liberty = dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let mut cells: Vec<PathBuf> = std::fs::read_dir(dir.join("cells"))?
        .map(|e| Ok(e?.path()))
        .collect::<Result<_>>()?;
    cells.retain(|p| p.extension().is_some_and(|e| e == "lef"));
    cells.sort();
    let inputs = LibInputs {
        liberty: read(&liberty)?,
        tech_lef: read(&dir.join("sky130_fd_sc_hd__nom.tlef"))?,
        cell_lefs: cells.iter().map(|p| read(p)).collect::<Result<_>>()?,
    };
    let built = build(&inputs, "bench spice").map_err(|d| {
        anyhow::anyhow!("library: {}", d.first().map_or("", |x| x.message.as_str()))
    })?;
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    Ok((
        LibSet::from_libraries("tt", vec![lib])
            .map_err(|e| anyhow::anyhow!("library set: {e:?}"))?,
        liberty,
    ))
}

/// The model file every deck includes.
fn write_models(out: &Path, pdk: &Path) -> Result<PathBuf> {
    let pr = pdk.join("pr");
    let mut s = String::from("* the typical models of the two transistors of the cells\n");
    s.push_str(".option scale=1.0u\n.param mc_mm_switch=0\n.param mc_pr_switch=0\n");
    writeln!(
        s,
        ".include \"{}/models/parameters/lod.spice\"",
        pr.display()
    )?;
    s.push_str(".param sky130_fd_pr__nfet_01v8__dlc_rotweak=0\n");
    s.push_str(".param sky130_fd_pr__pfet_01v8_hvt__dlc_rotweak=0\n");
    for f in [
        "nfet_01v8/sky130_fd_pr__nfet_01v8__tt.pm3.spice",
        "nfet_01v8/sky130_fd_pr__nfet_01v8__mismatch.corner.spice",
        "pfet_01v8_hvt/sky130_fd_pr__pfet_01v8_hvt__tt.pm3.spice",
        "pfet_01v8_hvt/sky130_fd_pr__pfet_01v8_hvt__mismatch.corner.spice",
    ] {
        writeln!(s, ".include \"{}/cells/{f}\"", pr.display())?;
    }
    let path = out.join("models.spice");
    std::fs::write(&path, s)?;
    Ok(path)
}

/// The file of the transistor netlist of `cell` and the pins of its subcircuit, in order.
fn subckt(pdk: &Path, cell: &str) -> Result<(PathBuf, Vec<String>)> {
    let short = cell
        .strip_prefix("sky130_fd_sc_hd__")
        .with_context(|| format!("{cell} is no sky130_fd_sc_hd cell"))?;
    let (kind, _) = short
        .rsplit_once('_')
        .with_context(|| format!("{cell} has no drive suffix"))?;
    let path = pdk
        .join("sc_hd/cells")
        .join(kind)
        .join(format!("{cell}.spice"));
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let pins = text
        .lines()
        .find_map(|l| l.strip_prefix(".subckt "))
        .with_context(|| format!("no subcircuit in {}", path.display()))?;
    Ok((
        path,
        pins.split_whitespace().skip(1).map(str::to_owned).collect(),
    ))
}

/// The thresholds of a pin in volts, by the fraction of the rail, for `meas`.
fn volts(pct: f64) -> f64 {
    VDD * pct / 100.0
}

/// What `run_deck` measures at one node: the crossing of the input threshold, and the slew.
#[derive(Clone, Copy, Debug)]
struct Crossing {
    t: f64,
    slew: f64,
}

/// Runs the deck of `stage` on `net` with the pin capacitances `pin_c` by node.
#[allow(clippy::too_many_arguments, reason = "the parts of a deck")]
fn run_deck(
    tag: &str,
    out: &Path,
    tools: &Tools,
    stage: &Stage,
    net: &Network,
    pin_c: &[f64],
    probes: &[usize],
    thr: &PinThr,
    out_edge: Rf,
    span_ps: f64,
    cal: Cal,
) -> Result<Vec<Crossing>> {
    let (mut file, pins) = subckt(&tools.pdk, &stage.cell)?;
    if let Cal::Width(k) = cal {
        // The same netlist with every transistor `k` times in parallel (`m`): the models are
        // binned by width, so the widths themselves stay.
        let text = std::fs::read_to_string(&file)?;
        let mut scaled = String::with_capacity(text.len());
        for line in text.lines() {
            scaled.push_str(line);
            if line.starts_with('X') && line.contains(" sky130_fd_pr__") {
                write!(scaled, " m={k}")?;
            }
            scaled.push('\n');
        }
        file = out.join(format!("{tag}.cell.spice"));
        std::fs::write(&file, scaled)?;
    }
    // The input ramp and the measures take the 20, 50 and 80 percent of the sky130 pins.
    let in_full = stage.in_slew_ps * thr.derate / (0.8 - 0.2);
    let (v0, v1) = if stage.in_edge == "rise" {
        (0.0, VDD)
    } else {
        (VDD, 0.0)
    };
    let mut s = format!("* {} ({tag})\n", stage.name);
    writeln!(s, ".include \"{}\"", tools.models.display())?;
    writeln!(s, ".include \"{}\"", file.display())?;
    s.push_str(".temp 25\n");
    writeln!(s, "VDD VPWR 0 {VDD}\nVSS VGND 0 0")?;
    writeln!(
        s,
        "VIN drv_in 0 PWL(0 {v0} {START_PS}p {v0} {}p {v1})",
        START_PS + in_full
    )?;
    let mut inst = String::from("X0");
    for p in &pins {
        let node: String = if *p == stage.from {
            "drv_in".to_owned()
        } else if *p == stage.to {
            "drv_o".to_owned()
        } else if p == "VGND" || p == "VNB" {
            "VGND".to_owned()
        } else if p == "VPWR" || p == "VPB" {
            "VPWR".to_owned()
        } else if let Some(v) = stage.side.get(p) {
            if *v == 0 {
                "VGND".to_owned()
            } else {
                "VPWR".to_owned()
            }
        } else {
            bail!("{}: pin {p} of {} has no value", stage.name, stage.cell);
        };
        write!(inst, " {node}")?;
    }
    writeln!(s, "{inst} {}", stage.cell)?;
    // The series resistance of the calibration, or a negligible one.
    let rs = if let Cal::Rs(r) = cal { r } else { 0.0 };
    writeln!(s, "RS drv_o n0 {}k", rs.max(1e-6))?;
    for (i, (a, b, r)) in net.res.iter().enumerate() {
        writeln!(s, "R{i} n{a} n{b} {r}k")?;
    }
    for (n, (w, p)) in net.wire_c.iter().zip(pin_c).enumerate() {
        let c = w + p;
        if c > 0.0 {
            writeln!(s, "C{n} n{n} 0 {c}f")?;
        }
    }
    let stop = 4.0 * in_full + 40.0 * span_ps + START_PS;
    let dt = (stop / 20000.0).max(0.1);
    writeln!(s, ".tran {dt}p {stop}p 0 {dt}p")?;
    s.push_str(".control\nrun\n");
    let i_rf = if stage.in_edge == "rise" {
        "rise"
    } else {
        "fall"
    };
    let o_rf = if out_edge == Rf::Rise { "rise" } else { "fall" };
    writeln!(s, "meas tran tin when v(drv_in)={} {i_rf}=1", VDD / 2.0)?;
    let (lo, hi) = (
        thr.slew_lower[out_edge.idx()],
        thr.slew_upper[out_edge.idx()],
    );
    let oth = thr.output[out_edge.idx()];
    for &p in probes {
        writeln!(s, "meas tran t{p}_th when v(n{p})={} {o_rf}=1", volts(oth))?;
        writeln!(s, "meas tran t{p}_lo when v(n{p})={} {o_rf}=1", volts(lo))?;
        writeln!(s, "meas tran t{p}_hi when v(n{p})={} {o_rf}=1", volts(hi))?;
    }
    s.push_str(".endc\n.end\n");
    let deck = out.join(format!("{tag}.sp"));
    std::fs::write(&deck, s)?;
    let output = Command::new(&tools.ngspice)
        .arg("-b")
        .arg(&deck)
        .current_dir(out)
        .output()
        .context("ngspice")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::write(out.join(format!("{tag}.log")), &text)?;
    let mut vals: BTreeMap<String, f64> = BTreeMap::new();
    for line in text.lines() {
        let mut w = line.split_whitespace();
        if let (Some(k), Some("="), Some(v)) = (w.next(), w.next(), w.next())
            && let Ok(v) = v.parse::<f64>()
        {
            vals.insert(k.to_ascii_lowercase(), v * 1e12);
        }
    }
    let get = |k: &str| -> Result<f64> {
        vals.get(k)
            .copied()
            .with_context(|| format!("{}: ngspice gave no {k}, see {tag}.log", stage.name))
    };
    let tin = get("tin")?;
    let mut res = Vec::new();
    for &p in probes {
        res.push(Crossing {
            t: get(&format!("t{p}_th"))? - tin,
            slew: (get(&format!("t{p}_hi"))? - get(&format!("t{p}_lo"))?).abs() / thr.derate,
        });
    }
    Ok(res)
}

/// The design of the stage for `OpenSTA`, its SPEF and script; returns per sink and at the driver
/// the delay and slew it gives.
#[allow(clippy::too_many_arguments, reason = "the parts of the run")]
fn run_opensta(
    tag: &str,
    out: &Path,
    sta: &Path,
    liberty: &Path,
    stage: &Stage,
    net: &Network,
    out_edge: Rf,
) -> Result<(Point, Vec<Point>)> {
    let mut v = String::from("module top (input a);\n  wire n;\n");
    write!(
        v,
        "  {} u0 (.{}(a), .{}(n)",
        stage.cell, stage.from, stage.to
    )?;
    for (p, val) in &stage.side {
        write!(v, ", .{p}(1'b{val})")?;
    }
    v.push_str(");\n");
    // A load without pins (a capacitor, a pi) has a receiver of its own: the smallest buffer pin
    // takes its capacitance out of the node in the SPEF, so the total stays.
    let extra = net.sinks.iter().any(|s| s.cell.is_empty());
    let mut wire_c = net.wire_c.clone();
    let mut sinks = net.sinks.clone();
    if extra {
        for s in &mut sinks {
            if s.cell.is_empty() {
                "sky130_fd_sc_hd__buf_1".clone_into(&mut s.cell);
                "A".clone_into(&mut s.pin);
                wire_c[s.node] = (wire_c[s.node] - 2.1).max(0.0);
            }
        }
    }
    for (i, s) in sinks.iter().enumerate() {
        writeln!(v, "  {} u{} (.{}(n));", s.cell, i + 1, s.pin)?;
    }
    v.push_str("endmodule\n");
    let verilog = out.join(format!("{tag}.v"));
    std::fs::write(&verilog, v)?;
    let name = |n: usize| -> String {
        if n == 0 {
            format!("u0:{}", stage.to)
        } else if let Some(i) = sinks.iter().position(|s| s.node == n) {
            format!("u{}:{}", i + 1, sinks[i].pin)
        } else {
            format!("n:{n}")
        }
    };
    let total: f64 = wire_c.iter().sum();
    let mut spef = String::from(
        "*SPEF \"ieee 1481-1999\"\n*DESIGN \"top\"\n*DATE \"\"\n*VENDOR \"\"\n*PROGRAM \"\"\n\
         *VERSION \"\"\n*DESIGN_FLOW \"\"\n*DIVIDER /\n*DELIMITER :\n*BUS_DELIMITER []\n\
         *T_UNIT 1 NS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n*L_UNIT 1 HENRY\n\n",
    );
    // The input port gets a net of its own with no wire, so no wire load model stands in.
    spef.push_str("*PORTS\na I\n\n*D_NET a 0\n*CONN\n*P a I\n");
    writeln!(spef, "*I u0:{} I *D {}\n*END\n", stage.from, stage.cell)?;
    writeln!(spef, "*D_NET n {total}\n*CONN")?;
    writeln!(spef, "*I u0:{} O *D {}", stage.to, stage.cell)?;
    for (i, s) in sinks.iter().enumerate() {
        writeln!(spef, "*I u{}:{} I *D {}", i + 1, s.pin, s.cell)?;
    }
    spef.push_str("*CAP\n");
    let mut k = 1;
    for (n, c) in wire_c.iter().enumerate() {
        if *c > 0.0 {
            writeln!(spef, "{k} {} {c}", name(n))?;
            k += 1;
        }
    }
    spef.push_str("*RES\n");
    for (i, (a, b, r)) in net.res.iter().enumerate() {
        writeln!(spef, "{} {} {} {r}", i + 1, name(*a), name(*b))?;
    }
    spef.push_str("*END\n");
    let spef_path = out.join(format!("{tag}.spef"));
    std::fs::write(&spef_path, spef)?;
    let o = if out_edge == Rf::Rise { "rise" } else { "fall" };
    let mut tcl = format!(
        "read_liberty {}\nread_verilog {}\nlink_design top\nread_spef {}\n\
         create_clock -name v -period 1000000\nset_input_delay 0 -clock v [get_ports a]\n\
         set_input_transition {} [get_ports a]\n\
         sta::find_timing_cmd 1\n\
         proc point {{pin}} {{\n\
           set v [lindex [[get_pins $pin] vertices] end]\n\
           set p [sta::vertex_worst_arrival_path_rf $v {o} max]\n\
           puts \"POINT $pin [sta::time_sta_ui [$p arrival]] [sta::time_sta_ui [$v slew {o} max]]\"\n\
         }}\n",
        liberty.display(),
        verilog.display(),
        spef_path.display(),
        stage.in_slew_ps / 1000.0,
    );
    writeln!(tcl, "point u0/{}", stage.to)?;
    for (i, s) in sinks.iter().enumerate() {
        writeln!(tcl, "point u{}/{}", i + 1, s.pin)?;
    }
    let script = out.join(format!("{tag}.tcl"));
    std::fs::write(&script, tcl)?;
    let output = Command::new(sta)
        .args(["-no_init", "-exit"])
        .arg(&script)
        .current_dir(out)
        .output()
        .context("OpenSTA")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::write(out.join(format!("{tag}.sta.log")), &text)?;
    if let Some(l) = text
        .lines()
        .find(|l| l.starts_with("Warning") || l.starts_with("Error"))
    {
        bail!("{}: OpenSTA: {l}, see {tag}.sta.log", stage.name);
    }
    let mut pts: BTreeMap<String, Point> = BTreeMap::new();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if let ["POINT", pin, a, s] = w.as_slice() {
            pts.insert(
                (*pin).to_owned(),
                Point {
                    delay: a.parse::<f64>()? * 1000.0,
                    slew: s.parse::<f64>()? * 1000.0,
                },
            );
        }
    }
    let get = |p: String| -> Result<Point> {
        pts.get(&p)
            .copied()
            .with_context(|| format!("{}: OpenSTA gave no {p}, see {tag}.sta.log", stage.name))
    };
    let d = get(format!("u0/{}", stage.to))?;
    let mut per = Vec::new();
    for (i, s) in sinks.iter().enumerate() {
        per.push(get(format!("u{}/{}", i + 1, s.pin))?);
    }
    Ok((d, per))
}

/// One stage on all three sides.
fn run_stage(
    tag: &str,
    out: &Path,
    tools: &Tools,
    lib_files: (&LibSet, &PackedLib),
    stage: &Stage,
    list_dir: &Path,
    no_opensta: bool,
) -> Result<Row> {
    let (set, lib) = lib_files;
    let id = set
        .cell(&stage.cell)
        .with_context(|| format!("no cell {}", stage.cell))?;
    let pins = lib.pins_of(id);
    let index = |n: &str| -> Result<u16> {
        let i = pins
            .iter()
            .position(|p| p.name == n)
            .with_context(|| format!("{} has no pin {n}", stage.cell))?;
        Ok(u16::try_from(i)?)
    };
    let (from, to) = (index(&stage.from)?, index(&stage.to)?);
    let arc: &ArcRec = lib
        .arcs_of(id)
        .iter()
        .find(|a| a.from_pin == from && a.to_pin == to)
        .with_context(|| format!("{} has no arc {} to {}", stage.cell, stage.from, stage.to))?;
    let in_rf = if stage.in_edge == "rise" {
        Rf::Rise
    } else {
        Rf::Fall
    };
    let out_edge = *out_edges(arc.sense, in_rf)
        .first()
        .context("the arc has no output edge")?;
    let thr = pins[usize::from(to)].thresholds;
    let net = match (&stage.cap_ff, &stage.pi, &stage.spef, &stage.net) {
        (Some(c), None, None, None) => Network::capacitor(*c),
        (None, Some(p), None, None) => Network::pi(p[0], p[1], p[2]),
        (None, None, Some(f), Some(n)) => {
            let path = list_dir.join(f);
            let text =
                std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
            let spef = extract::read_spef(&text, &path.display().to_string())?;
            let cells = extract::sink_cells(&spef);
            let nets = extract::nets_of(&spef).with_context(|| path.display().to_string())?;
            let e = nets
                .iter()
                .find(|x| x.name == *n)
                .with_context(|| format!("no net {n} in {}", path.display()))?;
            Network::from_spef(e, &cells).with_context(|| n.clone())?
        }
        _ => bail!("{}: give one of cap_ff, pi, or spef with net", stage.name),
    };
    // The pin capacitance by node, for the edge at the sinks.
    let mut pin_c = vec![0.0; net.node_count];
    let mut sink_thr = Vec::new();
    for s in &net.sinks {
        if s.cell.is_empty() {
            sink_thr.push(thr);
            continue;
        }
        let sid = set
            .cell(&s.cell)
            .with_context(|| format!("no cell {}", s.cell))?;
        let sp = lib.pins_of(sid);
        let i = sp
            .iter()
            .position(|p| p.name == s.pin)
            .with_context(|| format!("{} has no pin {}", s.cell, s.pin))?;
        pin_c[s.node] += sp[i].cap_ff[out_edge.idx()];
        sink_thr.push(sp[i].thresholds);
    }
    let (tree, of) = net.tree(&pin_c)?;
    let total: f64 = net.wire_total() + pin_c.iter().sum::<f64>();
    let (pi, fb) = pi_model(&tree);
    if let Some(f) = fb {
        bail!("{}: pi model: {f:?}", stage.name);
    }
    let correlate = calc(DelayMode::Correlate);
    let o = ceff(lib, arc, &thr, out_edge, stage.in_slew_ps, pi, correlate, 8)
        .with_context(|| format!("{}: no model", stage.name))?;
    let table = correlate
        .arc(lib, arc, stage.in_slew_ps, total, out_edge)
        .context("no table at the total load")?;
    let el = elmore(&tree);
    let max_elmore = el.iter().copied().fold(0.0, f64::max);
    // The driver resistance the timer works out: eq. 22 at the total load, the driver slew as
    // the input slew of the query. Only the arc of the stage: the timer takes the largest over
    // the arcs into the pin, which differs for a gate with several inputs.
    let rd_of = |slew: f64| {
        arc_resistance(lib, arc, &thr, out_edge, slew, total, correlate)
            .filter(|x| x.is_finite() && *x > 0.0)
            .unwrap_or(0.0)
    };
    // A sink rule fed a driver slew: the timer's (`rd` from the slew) or the ramp of today
    // (`rd` 0).
    let rule = |i: usize, drv_slew: f64, ramp: bool| -> SinkOut {
        let rd = if ramp { 0.0 } else { rd_of(drv_slew) };
        sink_ceff(
            el[of[net.sinks[i].node] as usize],
            drv_slew,
            || Ok(Drive { rd, pi }),
            &thr,
            &sink_thr[i],
            out_edge,
        )
    };
    let span = table.slew + max_elmore;
    let mut probes = vec![0];
    probes.extend(net.sinks.iter().map(|s| s.node));
    let cap_net = Network::capacitor(total);
    let deck = |tag: String, n: &Network, pc: &[f64], pr: &[usize], cal: Cal| {
        run_deck(
            &tag, out, tools, stage, n, pc, pr, &thr, out_edge, span, cal,
        )
    };
    // Three references: the netlist as it is, with a series resistance at the output, and with
    // every transistor width scaled; each calibration brings the slew on the total capacitor
    // to the table.
    let raw_cap = deck(format!("{tag}_cap"), &cap_net, &[0.0], &[0], Cal::None)?[0];
    let rs = calibrate(
        &format!("{tag}_rs"),
        raw_cap.slew,
        table.slew,
        |k, t| Ok(deck(t, &cap_net, &[0.0], &[0], Cal::Rs(k))?[0].slew),
        (table.slew - raw_cap.slew) / (total * 4.0_f64.ln()),
        false,
    )?;
    let width = calibrate(
        &format!("{tag}_w"),
        raw_cap.slew,
        table.slew,
        |k, t| Ok(deck(t, &cap_net, &[0.0], &[0], Cal::Width(k))?[0].slew),
        raw_cap.slew / table.slew,
        true,
    )?;
    let refs = [Cal::None, Cal::Rs(rs), Cal::Width(width)];
    let mut spice = Vec::new();
    for (k, cal) in refs.iter().enumerate() {
        let cap = deck(format!("{tag}_r{k}_cap"), &cap_net, &[0.0], &[0], *cal)?[0];
        let load = deck(format!("{tag}_r{k}"), &net, &pin_c, &probes, *cal)?;
        spice.push((cap, load));
    }
    // The sink with the largest slew of the width-scaled reference.
    let w = (0..net.sinks.len()).fold(None::<usize>, |best, i| match best {
        Some(b) if spice[2].1[b + 1].slew >= spice[2].1[i + 1].slew => Some(b),
        _ => Some(i),
    });
    let (sta_d, sta_s) = if no_opensta {
        (None, None)
    } else {
        let (d, s) = run_opensta(
            tag,
            out,
            &tools.opensta,
            &tools.liberty,
            stage,
            &net,
            out_edge,
        )?;
        (Some(d), w.map(|w| s[w]))
    };
    let pt = |c: Crossing| Point {
        delay: c.t,
        slew: c.slew,
    };
    let refs_out = spice
        .iter()
        .zip(refs)
        .map(|((cap, load), cal)| Reference {
            cal,
            cap: pt(*cap),
            driver: pt(load[0]),
            sink: w.map(|w| pt(load[w + 1])),
            sink_new: w.map(|w| {
                let r = rule(w, load[0].slew, false);
                Point {
                    delay: load[0].t + r.delay,
                    slew: r.slew,
                }
            }),
            sink_ramp: w.map(|w| {
                let r = rule(w, load[0].slew, true);
                Point {
                    delay: load[0].t + r.delay,
                    slew: r.slew,
                }
            }),
        })
        .collect();
    let ours = |ramp: bool| {
        w.map(|w| {
            let r = rule(w, o.drv_slew, ramp);
            Point {
                delay: o.drv_delay + r.delay,
                slew: r.slew,
            }
        })
    };
    Ok(Row {
        name: stage.name.clone(),
        source: stage.source.clone(),
        cell: stage.cell.clone(),
        in_edge: stage.in_edge.clone(),
        out_edge: if out_edge == Rf::Rise { "rise" } else { "fall" }.to_owned(),
        in_slew_ps: stage.in_slew_ps,
        c_total_ff: total,
        pi: [pi.c2, pi.r, pi.c1],
        rd_kohm: rd_of(o.drv_slew),
        max_elmore_ps: max_elmore,
        sink: w.map(|w| net.sinks[w].pin.clone()),
        sink_elmore_ps: w.map(|w| el[of[net.sinks[w].node] as usize]),
        table_cap: Point {
            delay: table.delay,
            slew: table.slew,
        },
        references: refs_out,
        ours_driver: Point {
            delay: o.drv_delay,
            slew: o.drv_slew,
        },
        ours_sink: ours(false),
        ours_sink_ramp: ours(true),
        ours_sink_rd: [0.7, 1.3].map(|f| {
            w.map(|w| {
                let rd = f * rd_of(o.drv_slew);
                let r = sink_ceff(
                    el[of[net.sinks[w].node] as usize],
                    o.drv_slew,
                    || Ok(Drive { rd, pi }),
                    &thr,
                    &sink_thr[w],
                    out_edge,
                );
                Point {
                    delay: o.drv_delay + r.delay,
                    slew: r.slew,
                }
            })
        }),
        sta_driver: sta_d,
        sta_sink: sta_s,
    })
}

/// The value of a calibration that brings the slew on the capacitor `got` (at no calibration)
/// to `want`: a secant from `first`, at most 8 runs, to 0.2 percent; an error when it does not
/// get there. `scale` is a width factor (1 is none), else a resistance (0 is none). A netlist
/// already slower than the table needs none.
fn calibrate(
    tag: &str,
    got: f64,
    want: f64,
    run: impl Fn(f64, String) -> Result<f64>,
    first: f64,
    scale: bool,
) -> Result<f64> {
    let none = if scale { 1.0 } else { 0.0 };
    if got >= want {
        return Ok(none);
    }
    let (mut x0, mut f0) = (none, got - want);
    let mut x1 = first;
    for step in 0..8 {
        let f1 = run(x1, format!("{tag}{step}"))? - want;
        if f1.abs() <= 2e-3 * want {
            return Ok(x1);
        }
        let x2 = x1 - f1 * (x1 - x0) / (f1 - f0);
        (x0, f0, x1) = (x1, f1, if scale { x2.max(0.05) } else { x2.max(0.0) });
    }
    bail!("{tag}: the calibration did not reach the table slew {want:.1} ps in 8 runs")
}

/// The external tools and files.
struct Tools {
    ngspice: PathBuf,
    opensta: PathBuf,
    pdk: PathBuf,
    models: PathBuf,
    liberty: PathBuf,
}

/// Runs the list and prints the tables.
pub fn run(root: &Path, opts: &Options) -> Result<()> {
    let env = |name: &str| -> Result<PathBuf> {
        Ok(PathBuf::from(std::env::var_os(name).with_context(
            || format!("{name} is not set (`nix develop .#ref`)"),
        )?))
    };
    let out = opts
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/spice"));
    std::fs::create_dir_all(&out)?;
    let out = out.canonicalize()?;
    let pdk = env("SC_SKY130_SPICE")?;
    let (set, liberty) = libset()?;
    let (lib, _) = PackedLib::build(&set).map_err(|e| anyhow::anyhow!("packed library: {e:?}"))?;
    let tools = Tools {
        ngspice: env("SC_NGSPICE")?.join("bin/ngspice"),
        opensta: env("SC_OPENSTA")?.join("bin/sta"),
        models: write_models(&out, &pdk)?,
        pdk,
        liberty,
    };
    let text =
        std::fs::read_to_string(&opts.stages).with_context(|| opts.stages.display().to_string())?;
    let list: Stages = toml::from_str(&text).with_context(|| opts.stages.display().to_string())?;
    let list_dir = opts
        .stages
        .canonicalize()?
        .parent()
        .context("the stage list has no folder")?
        .to_owned();
    let mut rows = Vec::new();
    for (i, s) in list.stage.iter().enumerate() {
        if opts
            .only
            .as_ref()
            .is_some_and(|o| !s.name.contains(o.as_str()))
        {
            continue;
        }
        let tag = format!("s{i}");
        let row = run_stage(
            &tag,
            &out,
            &tools,
            (&set, &lib),
            s,
            &list_dir,
            opts.no_opensta,
        )
        .with_context(|| s.name.clone())?;
        println!("{}", row_text(&row));
        rows.push(row);
    }
    let json = out.join("rows.json");
    std::fs::write(&json, serde_json::to_string_pretty(&rows)?)?;
    println!("wrote {}", json.display());
    Ok(())
}

/// The text of a row: per side the driver and the compared sink, with the step from the one
/// to the other; each slew also as a ratio to the same side on the total capacitor.
fn row_text(r: &Row) -> String {
    let mut s = format!(
        "{} {} {}>{} in {:.1} C {:.1} pi {:.1}/{:.4}/{:.1} Rd {:.3} elmore {:.1} (sink {:.1})\n",
        r.name,
        r.cell,
        r.in_edge,
        r.out_edge,
        r.in_slew_ps,
        r.c_total_ff,
        r.pi[0],
        r.pi[1],
        r.pi[2],
        r.rd_kohm,
        r.max_elmore_ps,
        r.sink_elmore_ps.unwrap_or(f64::NAN),
    );
    let line = |s: &mut String, what: &str, d: Point, k: Option<Point>, base: Point| {
        let k = k.unwrap_or(Point {
            delay: f64::NAN,
            slew: f64::NAN,
        });
        let _ = writeln!(
            s,
            "  {what:22} driver {:7.1} / {:7.1} ({:.3})  sink {:7.1} / {:7.1} ({:.3})  step {:7.1}",
            d.delay,
            d.slew,
            d.slew / base.slew,
            k.delay,
            k.slew,
            k.slew / base.slew,
            k.slew - d.slew,
        );
    };
    for f in &r.references {
        let name = match f.cal {
            Cal::None => "spice raw".to_owned(),
            Cal::Rs(x) if x.to_bits() == 0.0_f64.to_bits() => "spice Rs (none needed)".to_owned(),
            Cal::Rs(x) => format!("spice Rs {:.0} Ohm", x * 1000.0),
            Cal::Width(x) if x.to_bits() == 1.0_f64.to_bits() => "spice m (none needed)".to_owned(),
            Cal::Width(x) => format!("spice m x{x:.3}"),
        };
        let _ = writeln!(
            s,
            "  {name:22} cap    {:7.1} / {:7.1}",
            f.cap.delay, f.cap.slew
        );
        line(&mut s, &name, f.driver, f.sink, f.cap);
        line(
            &mut s,
            "  new rule, its driver",
            f.driver,
            f.sink_new,
            f.cap,
        );
        line(
            &mut s,
            "  ramp rule, its driver",
            f.driver,
            f.sink_ramp,
            f.cap,
        );
    }
    let _ = writeln!(
        s,
        "  {:22} cap    {:7.1} / {:7.1}",
        "table", r.table_cap.delay, r.table_cap.slew
    );
    line(&mut s, "sc", r.ours_driver, r.ours_sink, r.table_cap);
    line(
        &mut s,
        "sc, ramp rule",
        r.ours_driver,
        r.ours_sink_ramp,
        r.table_cap,
    );
    line(
        &mut s,
        "sc, Rd x0.7",
        r.ours_driver,
        r.ours_sink_rd[0],
        r.table_cap,
    );
    line(
        &mut s,
        "sc, Rd x1.3",
        r.ours_driver,
        r.ours_sink_rd[1],
        r.table_cap,
    );
    if let Some(d) = r.sta_driver {
        line(&mut s, "OpenSTA", d, r.sta_sink, r.table_cap);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEF: &str = "*SPEF \"ieee 1481-1999\"\n*DESIGN \"t\"\n*DIVIDER /\n*DELIMITER :\n\
        *BUS_DELIMITER [ ]\n*T_UNIT 1 NS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n\
        *D_NET a\\.b/n 3.0\n*CONN\n*I a\\.b/u0:Y O *D sky130_fd_sc_hd__inv_1\n\
        *I a\\.b/u1:A I *C 1 2 *D sky130_fd_sc_hd__buf_1\n*I u2:B1 I *D sky130_fd_sc_hd__o21ai_0\n\
        *CAP\n1 a\\.b/n:1 1.0\n2 a\\.b/u1:A 2.0\n*RES\n1 a\\.b/u0:Y a\\.b/n:1 0.5\n\
        2 a\\.b/n:1 a\\.b/u1:A 0.25\n3 a\\.b/n:1 u2:B1 0.125\n4 u2:B1 u2:B1 9.0\n*END\n";

    #[test]
    fn the_cells_of_the_sinks_come_from_the_connections() {
        let cells = extract::sink_cells(&extract::read_spef(SPEF, "t.spef").unwrap());
        assert_eq!(cells["a.b/u1/A"], "sky130_fd_sc_hd__buf_1");
        assert_eq!(cells["u2/B1"], "sky130_fd_sc_hd__o21ai_0");
        assert_eq!(cells["a.b/u0/Y"], "sky130_fd_sc_hd__inv_1");
    }

    #[test]
    fn a_net_of_a_spef_becomes_a_tree_from_its_driver() {
        let spef = extract::read_spef(SPEF, "t.spef").unwrap();
        let cells = extract::sink_cells(&spef);
        let nets = extract::nets_of(&spef).unwrap();
        let net = Network::from_spef(&nets[0], &cells).unwrap();
        // The resistor of a node to itself is dropped.
        assert_eq!((net.node_count, net.res.len(), net.sinks.len()), (4, 3, 2));
        let mut pin_c = vec![0.0; 4];
        pin_c[net.sinks[1].node] = 4.0;
        let (tree, of) = net.tree(&pin_c).unwrap();
        let el = elmore(&tree);
        // Elmore to u2/B1: 0.5 * (1 + 2 + 4) + 0.125 * 4.
        assert!((el[of[net.sinks[1].node] as usize] - 4.0).abs() < 1e-12);
        // A loop is not a tree.
        let mut looped = net.clone();
        looped.res.push((2, 3, 1.0));
        assert!(looped.tree(&pin_c).is_err());
    }

    #[test]
    fn a_calibration_converges_or_says_it_did_not() {
        // A slew that falls with the multiplier as 1/k: the root is 0.8.
        let k = calibrate("t", 80.0, 100.0, |k, _| Ok(80.0 / k), 0.8, true).unwrap();
        assert!((80.0 / k - 100.0).abs() <= 0.2, "{k}");
        // A slower netlist needs none.
        assert!(
            calibrate("t", 120.0, 100.0, |_, _| Ok(5.0), 0.5, false)
                .unwrap()
                .abs()
                < 1e-300
        );
        // A run that never moves is an error.
        assert!(calibrate("t", 80.0, 100.0, |_, _| Ok(80.0), 0.5, false).is_err());
    }
}
