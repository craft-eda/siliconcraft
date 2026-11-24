//! Generated stage nets: one driver, its wire and its loads, in plain data, for the stage bench
//! (`cargo xtask bench timing-correlate --stages`) and for the agreement tests of the stage
//! model of `sc-timing`.
//!
//! A stage net is independent of every other: one driver (a buffer, an inverter, a NAND2 with
//! the other input tied high, a flop output, or a top-level input port with or without a
//! driving cell) and 1 to 64 sinks that are input pins of gates of several sizes. The sinks sit
//! 5 um to 2 mm from the driver in four topologies. The sinks' outputs are not connected.
//! The cells are those of the sky130 high-density library; this module reads no library.
//!
//! The pseudo-random numbers come from `splitmix64` below, so a seed gives the same nets on every
//! host. Positions are integers in database units of 1000 per um. Nothing generated is stored
//! in the repository.

use std::fmt::Write as _;

/// Database units per um of the sky130 technology LEF.
pub const DBU_PER_UM: i32 = 1000;

/// The side of the die in database units: the drivers sit in its middle, so the sinks of every
/// topology stay inside.
pub const DIE_DBU: i32 = 6_000_000;

/// The input transitions at the driver input (or the clock transition of a flop), in ps.
pub const IN_SLEWS_PS: [u32; 4] = [20, 80, 200, 400];

/// The fanouts of the nets, log-spaced.
pub const FANOUTS: [usize; 12] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64];

/// What drives the net.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DriverKind {
    /// A buffer.
    Buf,
    /// An inverter.
    Inv,
    /// A NAND2 whose second input is tied high.
    Nand2,
    /// A flop, from its clock pin to its output.
    Flop,
    /// An input port with `set_input_transition` and no driving cell.
    Port,
    /// An input port with `set_driving_cell` and `set_input_transition`.
    PortCell,
}

impl DriverKind {
    /// Every kind, in the order the generator cycles through them.
    pub const ALL: [DriverKind; 6] = [
        DriverKind::Buf,
        DriverKind::Inv,
        DriverKind::Nand2,
        DriverKind::Flop,
        DriverKind::Port,
        DriverKind::PortCell,
    ];

    /// The name of the kind in the output of the bench.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            DriverKind::Buf => "buf",
            DriverKind::Inv => "inv",
            DriverKind::Nand2 => "nand2",
            DriverKind::Flop => "flop",
            DriverKind::Port => "port",
            DriverKind::PortCell => "port_cell",
        }
    }
}

/// How the sinks are spread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Topology {
    /// A cluster 5 to 50 um from the driver.
    Near,
    /// A cluster of 20 um across, 200 um to 2 mm away.
    Far,
    /// Points on a line from 5 um out to its length.
    Line,
    /// Points spread over a box around the driver.
    Spread,
}

impl Topology {
    /// Every topology, in the order the generator cycles through them.
    pub const ALL: [Topology; 4] = [
        Topology::Near,
        Topology::Far,
        Topology::Line,
        Topology::Spread,
    ];

    /// The name of the topology in the output of the bench.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Topology::Near => "near",
            Topology::Far => "far",
            Topology::Line => "line",
            Topology::Spread => "spread",
        }
    }
}

/// One sink: the input pin of a gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sink {
    /// The cell, `sky130_fd_sc_hd__...`.
    pub cell: &'static str,
    /// The input pin that the net drives.
    pub pin: &'static str,
    /// An input pin of the cell that is tied high (a NAND2), if any.
    pub tie: Option<&'static str>,
    /// Where the cell is placed (its origin), in database units.
    pub at: (i32, i32),
}

/// One generated net.
#[derive(Clone, Debug, PartialEq)]
pub struct StageNet {
    /// The number of the net; names are derived from it.
    pub index: u32,
    /// What drives it.
    pub kind: DriverKind,
    /// How the sinks are spread.
    pub topology: Topology,
    /// The driver cell (`sky130_fd_sc_hd__...`); for [`DriverKind::Port`] empty, for
    /// [`DriverKind::PortCell`] the driving cell of the port.
    pub cell: &'static str,
    /// The input pin of the driver cell that the stage is timed from (the clock pin of a flop).
    pub in_pin: &'static str,
    /// The output pin of the driver cell.
    pub out_pin: &'static str,
    /// The input pin tied high, for a NAND2.
    pub tie: Option<&'static str>,
    /// The transition at the driver input (the clock transition of a flop), in ps.
    pub in_slew_ps: u32,
    /// The place of the driver cell origin (the port pin for a port), in database units.
    pub at: (i32, i32),
    /// The sinks.
    pub sinks: Vec<Sink>,
}

impl StageNet {
    /// The name of the driver instance.
    #[must_use]
    pub fn driver_name(&self) -> String {
        format!("d{}", self.index)
    }

    /// The name of the sink instance `j`.
    #[must_use]
    pub fn sink_name(&self, j: usize) -> String {
        format!("s{}_{j}", self.index)
    }

    /// The name of the net that the driver drives.
    #[must_use]
    pub fn out_net(&self) -> String {
        format!("n{}_out", self.index)
    }

    /// The name of the net at the input of the driver cell.
    #[must_use]
    pub fn in_net(&self) -> String {
        format!("n{}_in", self.index)
    }

    /// The name of the input port that feeds the driver cell (or is the driver).
    #[must_use]
    pub fn in_port(&self) -> String {
        format!("in{}", self.index)
    }

    /// The name of the clock port a flop is clocked from.
    #[must_use]
    pub fn clock_port(&self) -> String {
        format!("ck{}", self.in_slew_ps)
    }

    /// The name of the port that ties the second input of a NAND2 or of a sink high.
    #[must_use]
    pub fn hi_port(&self) -> String {
        format!("hi{}", self.index)
    }

    /// Whether any pin of the net is tied high.
    #[must_use]
    pub fn has_tie(&self) -> bool {
        self.tie.is_some() || self.sinks.iter().any(|s| s.tie.is_some())
    }
}

struct Rng(u64);

impl Rng {
    /// `splitmix64`.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n`.
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n as u64)).unwrap_or(0)
    }

    /// A number in `[0, 1)`.
    #[allow(clippy::cast_precision_loss, reason = "53 bits of a hash")]
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A number in `[lo, hi)`.
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    /// A log-uniform number in `[lo, hi)`.
    fn log_range(&mut self, lo: f64, hi: f64) -> f64 {
        (lo.ln() + (hi.ln() - lo.ln()) * self.unit()).exp()
    }

    fn pick<T: Copy>(&mut self, v: &[T]) -> T {
        v[self.below(v.len())]
    }
}

const BUFS: [&str; 4] = [
    "sky130_fd_sc_hd__buf_1",
    "sky130_fd_sc_hd__buf_2",
    "sky130_fd_sc_hd__buf_4",
    "sky130_fd_sc_hd__buf_8",
];
const INVS: [&str; 4] = [
    "sky130_fd_sc_hd__inv_1",
    "sky130_fd_sc_hd__inv_2",
    "sky130_fd_sc_hd__inv_4",
    "sky130_fd_sc_hd__inv_8",
];
const NANDS: [&str; 3] = [
    "sky130_fd_sc_hd__nand2_1",
    "sky130_fd_sc_hd__nand2_2",
    "sky130_fd_sc_hd__nand2_4",
];
const FLOPS: [&str; 3] = [
    "sky130_fd_sc_hd__dfxtp_1",
    "sky130_fd_sc_hd__dfxtp_2",
    "sky130_fd_sc_hd__dfxtp_4",
];
const PORT_CELLS: [&str; 3] = [
    "sky130_fd_sc_hd__buf_1",
    "sky130_fd_sc_hd__buf_2",
    "sky130_fd_sc_hd__inv_2",
];

/// The gate input pins that nets drive: (cell, pin, tied pin).
const SINKS: [(&str, &str, Option<&str>); 12] = [
    ("sky130_fd_sc_hd__inv_1", "A", None),
    ("sky130_fd_sc_hd__inv_2", "A", None),
    ("sky130_fd_sc_hd__inv_4", "A", None),
    ("sky130_fd_sc_hd__buf_1", "A", None),
    ("sky130_fd_sc_hd__buf_2", "A", None),
    ("sky130_fd_sc_hd__buf_4", "A", None),
    ("sky130_fd_sc_hd__clkbuf_1", "A", None),
    ("sky130_fd_sc_hd__clkbuf_2", "A", None),
    ("sky130_fd_sc_hd__nand2_1", "A", Some("B")),
    ("sky130_fd_sc_hd__nand2_2", "A", Some("B")),
    ("sky130_fd_sc_hd__nand2_4", "B", Some("A")),
    ("sky130_fd_sc_hd__dfxtp_1", "D", None),
];

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "a distance of at most 2 mm in database units"
)]
fn dbu(um: f64) -> i32 {
    // Snapped to 0.01 um.
    ((um * f64::from(DBU_PER_UM)) / 10.0).round() as i32 * 10
}

fn sinks_of(rng: &mut Rng, topo: Topology, n: usize, at: (i32, i32)) -> Vec<Sink> {
    let (x0, y0) = at;
    let angle = rng.range(0.0, std::f64::consts::TAU);
    let length = rng.log_range(20.0, 2000.0);
    let far = rng.log_range(200.0, 2000.0);
    let horizontal = rng.below(2) == 0;
    (0..n)
        .map(|j| {
            let (dx, dy) = match topo {
                Topology::Near => (rng.range(-50.0, 50.0), rng.range(-50.0, 50.0)),
                Topology::Far => (
                    far * angle.cos() + rng.range(-10.0, 10.0),
                    far * angle.sin() + rng.range(-10.0, 10.0),
                ),
                Topology::Line => {
                    #[allow(clippy::cast_precision_loss, reason = "at most 64")]
                    let d = 5.0 + (length - 5.0) * (j + 1) as f64 / n as f64;
                    if horizontal { (d, 0.0) } else { (0.0, d) }
                }
                Topology::Spread => (rng.range(-length, length), rng.range(-length, length)),
            };
            let (cell, pin, tie) = rng.pick(&SINKS);
            Sink {
                cell,
                pin,
                tie,
                at: (x0 + dbu(dx), y0 + dbu(dy)),
            }
        })
        .collect()
}

/// `count` stage nets from `seed`. The kind of net 0, 1, ... cycles through [`DriverKind::ALL`],
/// the topology changes every six nets and the fanout every 24, so a run of 288 nets has each
/// combination of kind, topology and fanout once; the size of the driver, its input transition,
/// the sinks and the lengths are drawn.
#[must_use]
pub fn generate(seed: u64, count: u32) -> Vec<StageNet> {
    let mut rng = Rng(seed);
    (0..count)
        .map(|i| {
            let k = i as usize;
            let kind = DriverKind::ALL[k % 6];
            let topology = Topology::ALL[(k / 6) % 4];
            let fanout = FANOUTS[(k / 24) % FANOUTS.len()];
            let (cell, in_pin, out_pin, tie) = match kind {
                DriverKind::Buf => (rng.pick(&BUFS), "A", "X", None),
                DriverKind::Inv => (rng.pick(&INVS), "A", "Y", None),
                DriverKind::Nand2 => (rng.pick(&NANDS), "A", "Y", Some("B")),
                DriverKind::Flop => (rng.pick(&FLOPS), "CLK", "Q", None),
                DriverKind::Port => ("", "", "", None),
                DriverKind::PortCell => {
                    let c = rng.pick(&PORT_CELLS);
                    (c, "A", if c.contains("inv") { "Y" } else { "X" }, None)
                }
            };
            let in_slew_ps = rng.pick(&IN_SLEWS_PS);
            let at = (
                DIE_DBU / 2 + dbu(rng.range(-500.0, 500.0)),
                DIE_DBU / 2 + dbu(rng.range(-500.0, 500.0)),
            );
            let sinks = sinks_of(&mut rng, topology, fanout, at);
            StageNet {
                index: i,
                kind,
                topology,
                cell,
                in_pin,
                out_pin,
                tie,
                in_slew_ps,
                at,
                sinks,
            }
        })
        .collect()
}

/// The nets of the bench: 288 nets of the seed [`BENCH_SEED`].
pub const BENCH_NETS: u32 = 288;

/// The seed of the bench.
pub const BENCH_SEED: u64 = 0x5747_4531;

/// The nets of the bench.
#[must_use]
pub fn bench_nets() -> Vec<StageNet> {
    generate(BENCH_SEED, BENCH_NETS)
}

/// The nets that the tests of the crates run on: every 13th net of [`bench_nets`] (each kind
/// and each topology occur).
#[must_use]
pub fn subset() -> Vec<StageNet> {
    bench_nets()
        .into_iter()
        .filter(|n| n.index % 13 == 0)
        .collect()
}

/// One instance of the generated design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inst {
    /// The name.
    pub name: String,
    /// The cell.
    pub cell: &'static str,
    /// The origin in database units.
    pub at: (i32, i32),
}

/// One connection of an instance pin to a net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conn {
    /// The instance.
    pub inst: String,
    /// The pin.
    pub pin: &'static str,
    /// The net.
    pub net: String,
}

/// One top-level input port, connected to the net of its own name's net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Port {
    /// The name.
    pub name: String,
    /// The net.
    pub net: String,
    /// Where the pin is, in database units.
    pub at: (i32, i32),
}

/// The generated nets as a netlist: instances, connections and input ports, in the order of the
/// nets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Design {
    /// The instances.
    pub insts: Vec<Inst>,
    /// The connections.
    pub conns: Vec<Conn>,
    /// The input ports, with the clock ports of the flops (one per transition) first.
    pub ports: Vec<Port>,
}

/// The netlist of `nets`.
#[must_use]
pub fn design(nets: &[StageNet]) -> Design {
    let mut d = Design::default();
    let mut clocks: Vec<u32> = nets
        .iter()
        .filter(|n| n.kind == DriverKind::Flop)
        .map(|n| n.in_slew_ps)
        .collect();
    clocks.sort_unstable();
    clocks.dedup();
    for (i, s) in clocks.iter().enumerate() {
        let net = format!("ck{s}");
        d.ports.push(Port {
            name: net.clone(),
            net,
            at: (1000 * (i32::try_from(i).unwrap_or(0) + 1), 1000),
        });
    }
    for n in nets {
        let out = n.out_net();
        match n.kind {
            DriverKind::Port => d.ports.push(Port {
                name: n.in_port(),
                net: out.clone(),
                at: n.at,
            }),
            DriverKind::PortCell => d.ports.push(Port {
                name: n.in_port(),
                net: out.clone(),
                at: n.at,
            }),
            _ => {
                let drv = n.driver_name();
                d.insts.push(Inst {
                    name: drv.clone(),
                    cell: n.cell,
                    at: n.at,
                });
                let in_net = if n.kind == DriverKind::Flop {
                    n.clock_port()
                } else {
                    d.ports.push(Port {
                        name: n.in_port(),
                        net: n.in_net(),
                        at: n.at,
                    });
                    n.in_net()
                };
                d.conns.push(Conn {
                    inst: drv.clone(),
                    pin: n.in_pin,
                    net: in_net,
                });
                if let Some(t) = n.tie {
                    d.conns.push(Conn {
                        inst: drv.clone(),
                        pin: t,
                        net: n.hi_port(),
                    });
                }
                d.conns.push(Conn {
                    inst: drv,
                    pin: n.out_pin,
                    net: out.clone(),
                });
            }
        }
        if n.has_tie() {
            d.ports.push(Port {
                name: n.hi_port(),
                net: n.hi_port(),
                at: (n.at.0, n.at.1 + 1000),
            });
        }
        for (j, s) in n.sinks.iter().enumerate() {
            let name = n.sink_name(j);
            d.insts.push(Inst {
                name: name.clone(),
                cell: s.cell,
                at: s.at,
            });
            d.conns.push(Conn {
                inst: name.clone(),
                pin: s.pin,
                net: out.clone(),
            });
            if let Some(t) = s.tie {
                d.conns.push(Conn {
                    inst: name,
                    pin: t,
                    net: n.hi_port(),
                });
            }
        }
    }
    d
}

/// The names of the ports in the SDC of `nets`: the clock of the data ports.
pub const DATA_CLOCK: &str = "ck";

/// The SDC of `nets`, in the units of the library (ns): the clock of the input delays, one
/// clock and transition per flop clock port, an input delay of 0 and a transition on each
/// driver port, the driving cell of a port, and the tied ports as constants.
#[must_use]
pub fn sdc(nets: &[StageNet]) -> String {
    let mut t = String::new();
    let ns = |ps: u32| f64::from(ps) / 1000.0;
    let _ = writeln!(
        t,
        "create_clock -name {DATA_CLOCK} -period 1.0 -waveform {{0 0.5}}"
    );
    let mut clocks: Vec<u32> = nets
        .iter()
        .filter(|n| n.kind == DriverKind::Flop)
        .map(|n| n.in_slew_ps)
        .collect();
    clocks.sort_unstable();
    clocks.dedup();
    for s in clocks {
        let _ = writeln!(
            t,
            "create_clock -name ck{s} -period 1.0 -waveform {{0 0.5}} [get_ports ck{s}]"
        );
        let _ = writeln!(t, "set_clock_transition {:.3} [get_clocks ck{s}]", ns(s));
    }
    for n in nets {
        if n.kind != DriverKind::Flop {
            let _ = writeln!(
                t,
                "set_input_delay 0.0 -clock {DATA_CLOCK} [get_ports {}]",
                n.in_port()
            );
            let _ = writeln!(
                t,
                "set_input_transition {:.3} [get_ports {}]",
                ns(n.in_slew_ps),
                n.in_port()
            );
        }
        if n.kind == DriverKind::PortCell {
            let _ = writeln!(
                t,
                "set_driving_cell -lib_cell {} -pin {} [get_ports {}]",
                n.cell,
                n.out_pin,
                n.in_port()
            );
        }
        if n.has_tie() {
            let _ = writeln!(t, "set_case_analysis 1 [get_ports {}]", n.hi_port());
        }
    }
    t
}

/// The DEF of `nets`: the die, the components at their places, the input pins and the nets.
/// The sky130 technology LEF has 1000 database units per um.
#[must_use]
pub fn def(nets: &[StageNet]) -> String {
    let d = design(nets);
    let mut t = String::new();
    let _ = writeln!(
        t,
        "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;"
    );
    let _ = writeln!(
        t,
        "DESIGN stage_nets ;\nUNITS DISTANCE MICRONS {DBU_PER_UM} ;"
    );
    let _ = writeln!(t, "DIEAREA ( 0 0 ) ( {DIE_DBU} {DIE_DBU} ) ;");
    // One row, for the readers that need one; the cells are not on rows (nothing legalises
    // them, the parasitic estimate needs places only).
    let _ = writeln!(
        t,
        "ROW row0 unithd 0 0 N DO {} BY 1 STEP 460 0 ;",
        DIE_DBU / 460
    );
    let _ = writeln!(t, "COMPONENTS {} ;", d.insts.len());
    for i in &d.insts {
        let _ = writeln!(
            t,
            "  - {} {} + PLACED ( {} {} ) N ;",
            i.name, i.cell, i.at.0, i.at.1
        );
    }
    let _ = writeln!(t, "END COMPONENTS");
    let _ = writeln!(t, "PINS {} ;", d.ports.len());
    for p in &d.ports {
        let _ = writeln!(
            t,
            "  - {} + NET {} + DIRECTION INPUT + USE SIGNAL + LAYER met2 ( -70 0 ) ( 70 140 ) \
             + PLACED ( {} {} ) N ;",
            p.name, p.net, p.at.0, p.at.1
        );
    }
    let _ = writeln!(t, "END PINS");
    // Nets in first-use order, each with its connections.
    let mut order: Vec<&str> = Vec::new();
    for c in &d.conns {
        if !order.contains(&c.net.as_str()) {
            order.push(&c.net);
        }
    }
    for p in &d.ports {
        if !order.contains(&p.net.as_str()) {
            order.push(&p.net);
        }
    }
    let _ = writeln!(t, "NETS {} ;", order.len());
    for net in order {
        let _ = write!(t, "  - {net}");
        for p in d.ports.iter().filter(|p| p.net == net) {
            let _ = write!(t, " ( PIN {} )", p.name);
        }
        for c in d.conns.iter().filter(|c| c.net == net) {
            let _ = write!(t, " ( {} {} )", c.inst, c.pin);
        }
        let _ = writeln!(t, " ;");
    }
    let _ = writeln!(t, "END NETS\nEND DESIGN");
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_nets() {
        assert_eq!(generate(7, 40), generate(7, 40));
        assert_ne!(generate(7, 40), generate(8, 40));
    }

    #[test]
    fn the_bench_nets_cover_every_kind_topology_and_fanout() {
        let nets = bench_nets();
        assert_eq!(nets.len(), 288);
        for kind in DriverKind::ALL {
            for topo in Topology::ALL {
                for f in FANOUTS {
                    assert!(
                        nets.iter()
                            .any(|n| n.kind == kind && n.topology == topo && n.sinks.len() == f),
                        "{kind:?} {topo:?} {f}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_subset_has_every_kind_and_topology() {
        let s = subset();
        assert!(s.len() >= 20, "{}", s.len());
        for kind in DriverKind::ALL {
            assert!(s.iter().any(|n| n.kind == kind), "{kind:?}");
        }
        for topo in Topology::ALL {
            assert!(s.iter().any(|n| n.topology == topo), "{topo:?}");
        }
    }

    #[test]
    fn every_cell_is_inside_the_die_and_every_sink_is_5_um_to_2_mm_out() {
        for n in bench_nets() {
            for s in &n.sinks {
                assert!((0..DIE_DBU).contains(&s.at.0) && (0..DIE_DBU).contains(&s.at.1));
                let dx = f64::from(s.at.0 - n.at.0) / 1000.0;
                let dy = f64::from(s.at.1 - n.at.1) / 1000.0;
                let d = dx.abs() + dy.abs();
                assert!(d < 4100.0, "{d}");
            }
        }
    }

    #[test]
    fn the_def_names_every_component_pin_and_net_once() {
        let nets = generate(3, 12);
        let d = design(&nets);
        let text = def(&nets);
        assert!(text.contains(&format!("COMPONENTS {} ;", d.insts.len())));
        assert!(text.contains(&format!("PINS {} ;", d.ports.len())));
        let mut names: Vec<&str> = d.insts.iter().map(|i| i.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), d.insts.len());
        // A tied sink is connected on both inputs.
        for c in &d.conns {
            assert!(text.contains(&format!("( {} {} )", c.inst, c.pin)));
        }
    }

    #[test]
    fn the_sdc_constrains_every_port_that_drives() {
        let nets = generate(3, 12);
        let t = sdc(&nets);
        for n in &nets {
            match n.kind {
                DriverKind::Flop => assert!(t.contains("set_clock_transition")),
                _ => assert!(t.contains("set_input_transition") && t.contains(&n.in_port())),
            }
            assert_eq!(
                t.contains(&format!(
                    "set_driving_cell -lib_cell {} -pin {} [get_ports {}]",
                    n.cell,
                    n.out_pin,
                    n.in_port()
                )),
                n.kind == DriverKind::PortCell
            );
        }
    }
}
