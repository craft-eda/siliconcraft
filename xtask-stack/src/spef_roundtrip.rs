//! `cargo xtask bench spef-roundtrip`: `OpenSTA` reads the SPEF of `sc_spef` and must
//! report the parasitics that were written.
//!
//! The network is hand-built (`cases()`): ten nets of sky130 buffers. One net is a tree with
//! three loads, a branch point and a dangling branch; one instance has a bracketed name
//! (`v[1]`), one net is a bus bit (`bus[3]`) and one is bit 1 of a bus whose name has
//! brackets (`g[2].q[1]`, written `g\[2\]\.q[1]`), so the escaping is read by `OpenSTA`; the
//! net `z` holds values near the ends of the written range. The wire capacitance is read from
//! the net of a cell pin of the net, so a net is found by its pins; a `*D_NET` name that `OpenSTA`
//! does not find is a `read_spef` warning and leaves its driver unannotated. `OpenSTA`
//! (GPL-3.0, `SC_OPENSTA`, run as a process only) reads the file with `read_spef`. It ignores
//! the total in `*D_NET` and sums the node capacitors, and it has no command that lists
//! resistors or node capacitors. What is compared, per net, with an independent RC tree
//! evaluation of the written network (`Tree`):
//!
//! - the wire capacitance, which is the sum of all capacitors of the net,
//! - the Elmore delay from the driver to every load,
//! - the pi model (`C2`, `Rpi`, `C1`) of the driver, where `OpenSTA` gives one (not for a net
//!   that a port drives, whose Elmore delays are compared instead).
//!
//! A resistor changes the Elmore delay to a load behind it, or the pi model if it only leads
//! to a dangling branch. A node capacitor changes the wire capacitance. The comparison is
//! relative to 2e-5, as `OpenSTA` computes in single precision.
//!
//! Connections: `read_spef` warns for a connection to an instance, pin or port that the
//! netlist lacks, and the run must print no warning. `report_parasitic_annotation` must find
//! no unannotated and no partially annotated driver. `OpenSTA` does not use the direction
//! letter or the coordinates of a connection, so those are not read back.
//!
//! Controls show that the check can fail: every resistor and every capacitor of every net is
//! scaled by 1.5 in turn and the numbers read back must differ from the expected ones; a
//! connection to a missing instance or pin must be reported.
//!
//! Not part of CI.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sc_spef::{SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, write_spef_string};

use crate::reference::binary;

/// The relative tolerance: `OpenSTA` computes in single precision.
const TOLERANCE: f64 = 2e-5;

/// The index of net `n1`, the tree, in `network()`.
const N1: usize = 1;

/// The cell of every instance, and its input pin.
const CELL: &str = "sky130_fd_sc_hd__buf_1";

const NETLIST: &str = "module top (a, b, y1, y2, y3, z, w);\n  input a, b;\n  \
    output y1, y2, y3, z, w;\n  wire n1;\n  wire [3:0] bus;\n  wire [1:0] \\g[2].q ;\n  \
    sky130_fd_sc_hd__buf_1 u0 (.A(a), .X(n1));\n  \
    sky130_fd_sc_hd__buf_1 u1 (.A(n1), .X(y1));\n  \
    sky130_fd_sc_hd__buf_1 u2 (.A(n1), .X(y2));\n  \
    sky130_fd_sc_hd__buf_1 u3 (.A(n1), .X(y3));\n  \
    sky130_fd_sc_hd__buf_1 \\v[1]  (.A(a), .X(bus[3]));\n  \
    sky130_fd_sc_hd__buf_1 u5 (.A(bus[3]), .X(z));\n  \
    sky130_fd_sc_hd__buf_1 u6 (.A(b), .X(\\g[2].q [1]));\n  \
    sky130_fd_sc_hd__buf_1 u7 (.A(\\g[2].q [1]), .X(w));\nendmodule\n";

/// The instance with the bracketed name.
const V1: &str = "v[1]";

fn pin(inst: &str, pin: &str) -> SpefNode {
    SpefNode::Pin {
        inst: inst.to_owned(),
        pin: pin.to_owned(),
    }
}

/// Capacitors to ground from node and value pairs.
fn caps(v: Vec<(SpefNode, f64)>) -> Vec<SpefCap> {
    v.into_iter()
        .map(|(a, ff)| SpefCap { a, b: None, ff })
        .collect()
}

fn port(name: &str) -> SpefNode {
    SpefNode::Port(name.to_owned())
}

fn conn_pin(inst: &str, pin: &str, dir: SpefDir, xy: Option<(f64, f64)>) -> SpefConn {
    SpefConn::Pin {
        inst: inst.to_owned(),
        pin: pin.to_owned(),
        dir,
        xy,
        cell: Some(CELL.to_owned()),
    }
}

fn conn_port(name: &str, dir: SpefDir) -> SpefConn {
    SpefConn::Port {
        name: name.to_owned(),
        dir,
        xy: None,
    }
}

/// A net and what is compared for it.
struct Case {
    net: SpefNet,
    driver: SpefNode,
    loads: Vec<SpefNode>,
}

/// The tree: u0:X - J - u1:A, J - K - u2:A, J - u3:A and K - L (dangling).
fn tree_case() -> Case {
    use SpefDir::{Input, Output};
    let (j, k, l) = (
        SpefNode::Internal(1),
        SpefNode::Internal(2),
        SpefNode::Internal(3),
    );
    Case {
        net: SpefNet {
            name: "n1".to_owned(),
            bit: None,
            escaped: false,
            conns: vec![
                conn_pin("u0", "X", Output, Some((10.5, 20.25))),
                conn_pin("u1", "A", Input, Some((11.0, 21.0))),
                conn_pin("u2", "A", Input, None),
                conn_pin("u3", "A", Input, None),
            ],
            caps: caps(vec![
                (pin("u0", "X"), 1.5),
                (j.clone(), 2.0),
                (k.clone(), 0.75),
                (l.clone(), 1.25),
                (pin("u1", "A"), 0.5),
                (pin("u2", "A"), 0.375),
                (pin("u3", "A"), 0.25),
            ]),
            res: vec![
                (pin("u0", "X"), j.clone(), 0.25),
                (j.clone(), pin("u1", "A"), 0.125),
                (j.clone(), k.clone(), 0.5),
                (k.clone(), pin("u2", "A"), 0.0625),
                (j, pin("u3", "A"), 0.375),
                (k, l, 0.75),
            ],
        },
        driver: pin("u0", "X"),
        loads: vec![pin("u1", "A"), pin("u2", "A"), pin("u3", "A")],
    }
}

/// The hand-built network. Values are binary fractions where they are not extreme, so the
/// file holds them exactly. Capacitances in fF, resistances in kOhm.
#[allow(clippy::too_many_lines, reason = "one block per net")]
fn cases() -> Vec<Case> {
    use SpefDir::{Input, Output};
    let mut v = vec![
        // The input net: port a drives u0:A and v[1]:A through two resistors.
        Case {
            net: SpefNet {
                name: "a".to_owned(),
                bit: None,
                escaped: false,
                conns: vec![
                    conn_port("a", Input),
                    conn_pin("u0", "A", Input, None),
                    conn_pin(V1, "A", Input, None),
                ],
                caps: caps(vec![
                    (port("a"), 0.5),
                    (pin("u0", "A"), 0.25),
                    (pin(V1, "A"), 0.375),
                ]),
                res: vec![
                    (port("a"), pin("u0", "A"), 0.1875),
                    (port("a"), pin(V1, "A"), 0.3125),
                ],
            },
            driver: port("a"),
            loads: vec![pin("u0", "A"), pin(V1, "A")],
        },
        tree_case(),
    ];
    for (i, y) in ["y1", "y2", "y3"].into_iter().enumerate() {
        let u = format!("u{}", i + 1);
        v.push(Case {
            net: SpefNet {
                name: y.to_owned(),
                bit: None,
                escaped: false,
                conns: vec![conn_pin(&u, "X", Output, None), conn_port(y, Output)],
                caps: caps(vec![
                    (pin(&u, "X"), 0.5),
                    (SpefNode::Internal(1), 0.25),
                    (port(y), 0.125),
                ]),
                res: vec![
                    (pin(&u, "X"), SpefNode::Internal(1), 0.0625),
                    (SpefNode::Internal(1), port(y), 0.03125),
                ],
            },
            driver: pin(&u, "X"),
            loads: vec![port(y)],
        });
    }
    // The bus bit, driven by the instance with the bracketed name.
    v.push(Case {
        net: SpefNet {
            name: "bus".to_owned(),
            bit: Some(3),
            escaped: false,
            conns: vec![
                conn_pin(V1, "X", Output, None),
                conn_pin("u5", "A", Input, None),
            ],
            caps: caps(vec![
                (pin(V1, "X"), 0.5),
                (SpefNode::Internal(1), 0.25),
                (pin("u5", "A"), 0.125),
            ]),
            res: vec![
                (pin(V1, "X"), SpefNode::Internal(1), 0.0625),
                (SpefNode::Internal(1), pin("u5", "A"), 0.5),
            ],
        },
        driver: pin(V1, "X"),
        loads: vec![pin("u5", "A")],
    });
    // Bit 1 of the bus `g[2].q`, whose name has brackets: written `g\[2\]\.q[1]`.
    v.push(Case {
        net: SpefNet {
            name: "b".to_owned(),
            bit: None,
            escaped: false,
            conns: vec![conn_port("b", Input), conn_pin("u6", "A", Input, None)],
            caps: caps(vec![(port("b"), 0.25), (pin("u6", "A"), 0.125)]),
            res: vec![(port("b"), pin("u6", "A"), 0.25)],
        },
        driver: port("b"),
        loads: vec![pin("u6", "A")],
    });
    v.push(Case {
        net: SpefNet {
            name: "g[2].q".to_owned(),
            bit: Some(1),
            escaped: false,
            conns: vec![
                conn_pin("u6", "X", Output, None),
                conn_pin("u7", "A", Input, None),
            ],
            caps: caps(vec![
                (pin("u6", "X"), 0.375),
                (SpefNode::Internal(1), 0.5),
                (pin("u7", "A"), 0.25),
            ]),
            res: vec![
                (pin("u6", "X"), SpefNode::Internal(1), 0.125),
                (SpefNode::Internal(1), pin("u7", "A"), 0.375),
            ],
        },
        driver: pin("u6", "X"),
        loads: vec![pin("u7", "A")],
    });
    v.push(Case {
        net: SpefNet {
            name: "w".to_owned(),
            bit: None,
            escaped: false,
            conns: vec![conn_pin("u7", "X", Output, None), conn_port("w", Output)],
            caps: caps(vec![(pin("u7", "X"), 0.5), (port("w"), 0.25)]),
            res: vec![(pin("u7", "X"), port("w"), 0.0625)],
        },
        driver: pin("u7", "X"),
        loads: vec![port("w")],
    });
    // Values far from 1, inside the written range (1e-12 to 1e12): 1e-9 fF capacitors and
    // a 1e6 kOhm resistor. The port load has no pin capacitance, so they are not swamped.
    v.push(Case {
        net: SpefNet {
            name: "z".to_owned(),
            bit: None,
            escaped: false,
            conns: vec![conn_pin("u5", "X", Output, None), conn_port("z", Output)],
            caps: caps(vec![(pin("u5", "X"), 1e-9), (port("z"), 2e-9)]),
            res: vec![(pin("u5", "X"), port("z"), 1e6)],
        },
        driver: pin("u5", "X"),
        loads: vec![port("z")],
    });
    v
}

/// The name of a net with its bit, as `OpenSTA` names it.
fn full_name(net: &SpefNet) -> String {
    match net.bit {
        Some(b) => format!("{}[{b}]", net.name),
        None => net.name.clone(),
    }
}

fn header(name_map: bool) -> SpefHeader {
    SpefHeader {
        design: "top".to_owned(),
        name_map,
        ports: vec![
            ("a".to_owned(), SpefDir::Input),
            ("b".to_owned(), SpefDir::Input),
            ("y1".to_owned(), SpefDir::Output),
            ("y2".to_owned(), SpefDir::Output),
            ("y3".to_owned(), SpefDir::Output),
            ("z".to_owned(), SpefDir::Output),
            ("w".to_owned(), SpefDir::Output),
        ],
    }
}

/// An RC tree rooted at the driver, for the independent expectations.
struct Tree {
    root: SpefNode,
    cap: BTreeMap<String, f64>,
    /// Edges as (a, b, R).
    edges: Vec<(String, String, f64)>,
}

fn key(n: &SpefNode) -> String {
    match n {
        SpefNode::Port(p) => format!("P:{p}"),
        SpefNode::Pin { inst, pin } => format!("I:{inst}:{pin}"),
        SpefNode::Internal(i) => format!("N:{i}"),
    }
}

impl Tree {
    /// The tree of `net`, with `pin_cap_ff` added at every node in `loads`.
    fn new(net: &SpefNet, root: &SpefNode, loads: &[SpefNode], pin_cap_ff: f64) -> Self {
        let mut cap: BTreeMap<String, f64> = BTreeMap::new();
        for c in &net.caps {
            *cap.entry(key(&c.a)).or_default() += c.ff;
        }
        // A port load has no pin capacitance.
        for l in loads.iter().filter(|l| matches!(l, SpefNode::Pin { .. })) {
            *cap.entry(key(l)).or_default() += pin_cap_ff;
        }
        Self {
            root: root.clone(),
            cap,
            edges: net
                .res
                .iter()
                .map(|(a, b, r)| (key(a), key(b), *r))
                .collect(),
        }
    }

    /// The children of `n` away from `from`, with the resistance.
    fn children(&self, n: &str, from: Option<&str>) -> Vec<(String, f64)> {
        self.edges
            .iter()
            .filter_map(|(a, b, r)| {
                if a == n && Some(b.as_str()) != from {
                    Some((b.clone(), *r))
                } else if b == n && Some(a.as_str()) != from {
                    Some((a.clone(), *r))
                } else {
                    None
                }
            })
            .collect()
    }

    /// The capacitance of the subtree at `n`.
    fn down(&self, n: &str, from: Option<&str>) -> f64 {
        self.cap.get(n).copied().unwrap_or(0.0)
            + self
                .children(n, from)
                .iter()
                .map(|(c, _)| self.down(c, Some(n)))
                .sum::<f64>()
    }

    /// The Elmore delay in ps (fF times kOhm) from the root to `target`.
    fn elmore(&self, target: &SpefNode) -> f64 {
        fn walk(t: &Tree, n: &str, from: Option<&str>, target: &str) -> Option<f64> {
            if n == target {
                return Some(0.0);
            }
            for (c, r) in t.children(n, from) {
                if let Some(rest) = walk(t, &c, Some(n), target) {
                    return Some(r * t.down(&c, Some(n)) + rest);
                }
            }
            None
        }
        walk(self, &key(&self.root), None, &key(target)).unwrap_or(f64::NAN)
    }

    /// The first three admittance moments at `n`: `(y1, y2, y3)`.
    fn moments(&self, n: &str, from: Option<&str>) -> (f64, f64, f64) {
        let mut y = (self.cap.get(n).copied().unwrap_or(0.0), 0.0, 0.0);
        for (c, r) in self.children(n, from) {
            let (c1, c2, c3) = self.moments(&c, Some(n));
            // Y / (1 + R Y) through the resistor.
            y.0 += c1;
            y.1 += c2 - r * c1 * c1;
            y.2 += c3 - 2.0 * r * c1 * c2 + r * r * c1 * c1 * c1;
        }
        y
    }

    /// The pi model `(C2, Rpi, C1)` of the root, in fF, kOhm, fF. `OpenSTA` names the capacitor
    /// at the driver `C2` and the one behind the resistor `C1`.
    fn pi(&self) -> (f64, f64, f64) {
        let (y1, y2, y3) = self.moments(&key(&self.root), None);
        let far = y2 * y2 / y3;
        (y1 - far, -y3 * y3 / (y2 * y2 * y2), far)
    }
}

/// What `OpenSTA` printed.
#[derive(Debug, Default)]
struct Readback {
    pin_cap_pf: f64,
    /// By net index.
    wire_cap_f: BTreeMap<usize, f64>,
    /// By net index and load index.
    elmore_s: BTreeMap<(usize, usize), f64>,
    /// By net index.
    pi: BTreeMap<usize, (f64, f64, f64)>,
    unannotated: Option<u32>,
    partial: Option<u32>,
    /// The `Warning` and `Error` lines of the run: `read_spef` gives one for an instance, a pin
    /// or a port of a connection that the netlist does not have.
    diagnostics: Vec<String>,
}

fn parse(text: &str) -> Result<Readback> {
    let mut back = Readback::default();
    let num = |t: &str| -> Result<f64> { t.parse().with_context(|| format!("not a number: {t}")) };
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words
            .first()
            .is_some_and(|f| *f == "Warning" || *f == "Error")
        {
            back.diagnostics.push(line.to_owned());
        }
        match words.as_slice() {
            ["PINCAP", cap] => back.pin_cap_pf = num(cap)?,
            ["WIRECAP", net, cap] => {
                back.wire_cap_f.insert(net.parse()?, num(cap)?);
            }
            ["ELMORE", net, load, delay] => {
                back.elmore_s
                    .insert((net.parse()?, load.parse()?), num(delay)?);
            }
            ["PI", net, near, rpi, far] => {
                back.pi
                    .insert(net.parse()?, (num(near)?, num(rpi)?, num(far)?));
            }
            ["Found", count, "unannotated", "drivers."] => back.unannotated = Some(count.parse()?),
            ["Found", count, "partially", "unannotated", "drivers."] => {
                back.partial = Some(count.parse()?);
            }
            _ => {}
        }
    }
    Ok(back)
}

/// The Tcl text of a node as a pin or port handle. Brackets in names are glob characters.
fn handle(n: &SpefNode) -> String {
    match n {
        SpefNode::Port(p) => format!("[sta::find_pin {{{p}}}]"),
        SpefNode::Pin { inst, pin } => {
            format!("[get_pins {{{}/{pin}}}]", glob_escape(inst))
        }
        SpefNode::Internal(_) => unreachable!("an internal node is no pin"),
    }
}

fn glob_escape(s: &str) -> String {
    s.replace('[', "\\[").replace(']', "\\]")
}

fn script(lib: &Path, netlist: &Path, spef: &Path, cases: &[Case]) -> String {
    let mut s = format!(
        "read_liberty {}\nread_verilog {}\nlink_design top\nread_spef {}\n\
         create_clock -name vclk -period 10\n\
         set_input_delay 0 -clock vclk [get_ports {{a b}}]\n\
         set_output_delay 0 -clock vclk [get_ports {{y1 y2 y3 z w}}]\n\
         report_checks -path_delay max > /dev/null\n\
         puts \"PINCAP [get_property [get_lib_pins {CELL}/A] capacitance]\"\n",
        lib.display(),
        netlist.display(),
        spef.display()
    );
    for (ci, c) in cases.iter().enumerate() {
        let _ = writeln!(
            s,
            "puts \"WIRECAP {ci} [sta::Net_wire_capacitance [get_nets -of_objects {}] [sta::cmd_scene] max]\"",
            handle(
                std::iter::once(&c.driver)
                    .chain(&c.loads)
                    .find(|n| matches!(n, SpefNode::Pin { .. }))
                    .unwrap_or(&c.driver)
            )
        );
        let drv = handle(&c.driver);
        for (li, l) in c.loads.iter().enumerate() {
            let _ = writeln!(
                s,
                "puts \"ELMORE {ci} {li} [sta::find_elmore {drv} {} rise max]\"",
                handle(l)
            );
        }
        if matches!(c.driver, SpefNode::Pin { .. }) {
            let _ = writeln!(s, "puts \"PI {ci} [sta::find_pi_elmore {drv} rise max]\"");
        }
    }
    s.push_str("report_parasitic_annotation -report_unannotated\n");
    s
}

fn close(got: f64, want: f64) -> bool {
    (got - want).abs() <= TOLERANCE * want.abs().max(f64::MIN_POSITIVE)
}

/// The comparisons of one read-back.
#[derive(Default)]
struct Cmp {
    bad: Vec<String>,
    ok: Vec<String>,
}

impl Cmp {
    fn check(&mut self, what: &str, got: f64, want: f64) {
        let line = format!("{what}: OpenSTA {got:.6e}, written {want:.6e}");
        if close(got, want) {
            self.ok.push(line);
        } else {
            self.bad.push(line);
        }
    }
}

/// Compares a read-back with the network `nets` (the cases keep the drivers and loads).
/// Returns the mismatches and the equal values.
fn compare(nets: &[SpefNet], cases: &[Case], r: &Readback) -> (Vec<String>, Vec<String>) {
    let mut c = Cmp::default();
    for (ci, (net, case)) in nets.iter().zip(cases).enumerate() {
        let name = &full_name(net);
        let total: f64 = net.caps.iter().map(|c| c.ff).sum();
        match r.wire_cap_f.get(&ci) {
            Some(v) => c.check(
                &format!("net {name} wire capacitance (fF)"),
                v * 1e15,
                total,
            ),
            None => c.bad.push(format!("net {name}: no capacitance read back")),
        }
        let tree = Tree::new(net, &case.driver, &case.loads, r.pin_cap_pf * 1e3);
        for (li, l) in case.loads.iter().enumerate() {
            let want = tree.elmore(l);
            match r.elmore_s.get(&(ci, li)) {
                Some(d) => c.check(
                    &format!("net {name} Elmore delay to load {li} (ps)"),
                    d * 1e12,
                    want,
                ),
                None => c
                    .bad
                    .push(format!("net {name}: no Elmore delay to load {li}")),
            }
        }
        if matches!(case.driver, SpefNode::Pin { .. }) {
            match r.pi.get(&ci) {
                Some((c2, rpi, c1)) => {
                    let (wc2, wr, wc1) = tree.pi();
                    c.check(&format!("net {name} pi model C2 (fF)"), c2 * 1e15, wc2);
                    c.check(&format!("net {name} pi model Rpi (kOhm)"), rpi / 1e3, wr);
                    c.check(&format!("net {name} pi model C1 (fF)"), c1 * 1e15, wc1);
                }
                None => c.bad.push(format!("net {name}: no pi model read back")),
            }
        }
    }
    for (what, v) in [
        ("unannotated", r.unannotated),
        ("partially unannotated", r.partial),
    ] {
        match v {
            Some(0) => c.ok.push(format!("{what} drivers: 0")),
            Some(n) => c.bad.push(format!("{n} {what} drivers")),
            None => c.bad.push(format!("no count of {what} drivers read back")),
        }
    }
    c.bad
        .extend(r.diagnostics.iter().map(|d| format!("OpenSTA says: {d}")));
    if r.diagnostics.is_empty() {
        c.ok.push("no warning or error: every connection is found in the netlist".to_owned());
    }
    (c.bad, c.ok)
}

/// Runs `OpenSTA` on `script`; the text is standard output then standard error.
fn run_sta(bin: &Path, script: &Path) -> Result<String> {
    let out = std::process::Command::new(bin)
        .args(["-no_init", "-no_splash", "-exit"])
        .arg(script)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("OpenSTA exited with {}:\n{text}", out.status);
    }
    Ok(text)
}

struct Env {
    sta: std::path::PathBuf,
    lib: std::path::PathBuf,
    dir: tempfile::TempDir,
}

impl Env {
    /// Writes `nets` as SPEF, has `OpenSTA` read it and returns what it printed.
    fn read_back(
        &self,
        tag: &str,
        name_map: bool,
        nets: &[SpefNet],
        cases: &[Case],
    ) -> Result<Readback> {
        let text = write_spef_string(&header(name_map), nets)
            .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
        let spef = self.dir.path().join(format!("{tag}.spef"));
        std::fs::write(&spef, text)?;
        let netlist = self.dir.path().join("top.v");
        std::fs::write(&netlist, NETLIST)?;
        let tcl = self.dir.path().join(format!("{tag}.tcl"));
        std::fs::write(&tcl, script(&self.lib, &netlist, &spef, cases))?;
        let out = run_sta(&self.sta, &tcl)?;
        parse(&out).with_context(|| format!("{tag}: cannot read the report:\n{out}"))
    }
}

/// The network with one element scaled by 1.5: `(label, nets)` for each resistor and
/// capacitor of each net.
fn mutants(base: &[SpefNet]) -> Vec<(String, Vec<SpefNet>)> {
    let mut out = Vec::new();
    for (n, net) in base.iter().enumerate() {
        for i in 0..net.res.len() {
            let mut nets = base.to_vec();
            nets[n].res[i].2 *= 1.5;
            out.push((
                format!("resistor {} of net {}", i + 1, full_name(net)),
                nets,
            ));
        }
        for i in 0..net.caps.len() {
            let mut nets = base.to_vec();
            nets[n].caps[i].ff *= 1.5;
            out.push((
                format!("capacitor {} of net {}", i + 1, full_name(net)),
                nets,
            ));
        }
    }
    out
}

pub fn run() -> Result<()> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let lib = Path::new(&hd).join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    if !lib.is_file() {
        bail!("{} does not exist", lib.display());
    }
    let env = Env {
        sta: binary("OpenSTA", "SC_OPENSTA", "bin/sta")?,
        lib,
        dir: tempfile::tempdir().context("cannot create a temporary folder")?,
    };
    let cases = cases();
    let nets: Vec<SpefNet> = cases.iter().map(|c| c.net.clone()).collect();
    let mut compared = 0;
    for (tag, map) in [("plain", false), ("name_map", true)] {
        let r = env.read_back(tag, map, &nets, &cases)?;
        let (bad, ok) = compare(&nets, &cases, &r);
        println!("SPEF {tag}: {} values equal", ok.len());
        if tag == "plain" {
            for l in &ok {
                println!("  {l}");
            }
        }
        if !bad.is_empty() {
            bail!(
                "OpenSTA reads back other parasitics than were written ({tag}):\n  {}",
                bad.join("\n  ")
            );
        }
        compared += ok.len();
    }
    // Controls: the comparison must fail for every changed element.
    let mutants = mutants(&nets);
    for (i, (label, changed)) in mutants.iter().enumerate() {
        let r = env.read_back(&format!("mutant{i}"), false, changed, &cases)?;
        let (bad, _) = compare(&nets, &cases, &r);
        if bad.is_empty() {
            bail!("control failed: scaling {label} by 1.5 is not seen by the check");
        }
    }
    println!("controls: all {} changed elements are seen", mutants.len());
    // A connection to an instance, a pin or a port that the netlist lacks must be reported.
    for (label, conn) in [
        ("instance", conn_pin("u9", "A", SpefDir::Input, None)),
        ("pin", conn_pin("u3", "Z", SpefDir::Input, None)),
    ] {
        let mut changed = nets.clone();
        changed[N1].conns.push(conn);
        let r = env.read_back(&format!("conn_{label}"), false, &changed, &cases)?;
        let (bad, _) = compare(&nets, &cases, &r);
        if !bad.iter().any(|b| b.starts_with("OpenSTA says: Warning")) {
            bail!("control failed: a connection to a missing {label} is not seen by the check");
        }
    }
    println!("controls: a connection to a missing instance or pin is seen");
    println!(
        "OpenSTA read back the capacitance, the Elmore delays and the pi models of {} nets ({compared} comparisons)",
        nets.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_resistor_tree_matches_hand_values() {
        let net = SpefNet {
            name: "n".to_owned(),
            bit: None,
            escaped: false,
            conns: vec![],
            caps: caps(vec![(port("d"), 1.0), (port("l"), 2.0)]),
            res: vec![(port("d"), port("l"), 4.0)],
        };
        let t = Tree::new(&net, &port("d"), &[], 0.0);
        // Elmore: R times the capacitance behind it.
        assert!((t.elmore(&port("l")) - 8.0).abs() < 1e-12);
        // Moments of C1 = 1 at the root plus R = 4 into C = 2: y2 = -R c^2, y3 = R^2 c^3.
        let (y1, y2, y3) = t.moments("P:d", None);
        assert_eq!((y1, y2, y3), (3.0, -16.0, 128.0));
        let (c2, rpi, c1) = t.pi();
        assert!((c2 - 1.0).abs() < 1e-12 && (rpi - 4.0).abs() < 1e-12 && (c1 - 2.0).abs() < 1e-12);
    }

    #[test]
    fn readback_is_parsed() {
        let r = parse(
            "PINCAP 0.002191\nWIRECAP 1 7.5e-15\nELMORE 1 0 2.4e-12\n\
             PI 1 1.9e-15 371.4 7.79e-15\nFound 2 unannotated drivers.\n a\n\
             Found 0 partially unannotated drivers.\nWarning 1: x\n",
        )
        .unwrap();
        assert_eq!(r.wire_cap_f[&1], 7.5e-15);
        assert_eq!(r.elmore_s[&(1, 0)], 2.4e-12);
        assert_eq!(r.pi[&1], (1.9e-15, 371.4, 7.79e-15));
        assert_eq!((r.unannotated, r.partial), (Some(2), Some(0)));
        assert_eq!(r.diagnostics, ["Warning 1: x"]);
        assert!(parse("PINCAP x\n").is_err());
    }

    #[test]
    fn a_wrong_number_is_reported() {
        let cs = cases();
        let nets: Vec<SpefNet> = cs.iter().map(|c| c.net.clone()).collect();
        let mut r = Readback {
            pin_cap_pf: 0.002,
            ..Readback::default()
        };
        for (i, n) in nets.iter().enumerate() {
            let t: f64 = n.caps.iter().map(|c| c.ff).sum();
            r.wire_cap_f.insert(i, t * 1e-15);
        }
        r.wire_cap_f.insert(N1, 6.0e-15);
        let (bad, ok) = compare(&nets, &cs, &r);
        assert_ne!(ok.len(), 0);
        assert!(
            bad.iter().any(|b| b.starts_with(
                "net n1 wire capacitance (fF): OpenSTA 6.000000e0, written 6.625000e0"
            )),
            "{bad:?}"
        );
    }

    #[test]
    fn network_is_consistent() {
        let cs = cases();
        assert_eq!(cs[N1].net.name, "n1");
        let nets: Vec<SpefNet> = cs.iter().map(|c| c.net.clone()).collect();
        let elements: usize = nets.iter().map(|n| n.res.len() + n.caps.len()).sum();
        assert_eq!(mutants(&nets).len(), elements);
        // Every node of every net is a connection or an internal node, so the writer accepts it.
        write_spef_string(&header(false), &nets).unwrap();
        write_spef_string(&header(true), &nets).unwrap();
    }

    #[test]
    fn bracketed_names_are_glob_escaped() {
        assert_eq!(handle(&pin(V1, "X")), "[get_pins {v\\[1\\]/X}]");
        assert_eq!(handle(&port("y1")), "[sta::find_pin {y1}]");
    }
}
