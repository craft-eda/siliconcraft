//! Seeded placed sky130 designs (needs `SC_SKY130_HD`) and helpers to time them.
//!
//! The design of a seed has two paths: input `a` through a chain of gates to flop `f0`, and
//! `f0/Q` through a second chain to flop `f1`, whose output goes to port `y`. A net of a chain
//! has the next gate and up to three other sinks (a flop, or an inverter in front of one). A
//! gate with two inputs reads its second input from a port or from an inverter behind a port.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::sync::{Arc, OnceLock};

use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{InstId, LibCellId, NetId, PinId};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir, Txn};
use sc_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};

pub const SC: Scenario = Scenario(0);

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

/// The `sky130_fd_sc_hd` library set at the `tt_025C_1v80` corner, built once.
pub fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// The library cell `sky130_fd_sc_hd__<name>`.
pub fn cell(name: &str) -> LibCellId {
    sky130()
        .cell(&format!("sky130_fd_sc_hd__{name}"))
        .unwrap_or_else(|| panic!("no cell {name}"))
}

/// A small deterministic generator (splitmix64).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// A number in `lo..=hi`.
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
}

/// The knobs of the design: `wire` is `none` or `steiner`, with `/correlate` after it for the
/// delay calculator `correlate` (else `estimate`, the default).
pub fn knobs(wire: &str) -> TimingKnobs {
    let (w, calc) = wire.split_once('/').unwrap_or((wire, "estimate"));
    TimingKnobs {
        wire: w.to_owned(),
        delay_calc: calc.to_owned(),
        ..TimingKnobs::default()
    }
}

/// A timer of `db`, up to date.
pub fn timer(db: &Db, wire: &str) -> Timer {
    let snap = db.snapshot();
    let at = sc_db::DesignPlacement::of(db.id(), &snap);
    let (mut t, _) = Timer::from_db(
        db,
        &at,
        &mut sc_timing::Estimator::new(),
        &knobs(wire),
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    t.update(&Job::new(None)).unwrap();
    t
}

/// The cells a gate of a chain may be: name and number of inputs.
const GATES: &[(&str, usize)] = &[
    ("inv_1", 1),
    ("inv_2", 1),
    ("inv_4", 1),
    ("buf_1", 1),
    ("buf_2", 1),
    ("nand2_1", 2),
    ("nand2_2", 2),
    ("nor2_1", 2),
    ("nor2_2", 2),
    ("and2_1", 2),
    ("and2_2", 2),
];

/// Knobs of a fixture.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// The clock period in ps.
    pub period: f64,
    /// The arrival of a side input as a share of the period.
    pub side_frac: f64,
}

impl Shape {
    pub fn of(seed: u64) -> Shape {
        let mut r = Rng(seed ^ 0xA5A5);
        Shape {
            period: 900.0 + r.below(1500) as f64,
            side_frac: 0.7 + r.below(50) as f64 / 100.0,
        }
    }
}

struct Build<'a, 't> {
    t: &'a mut Txn<'t>,
    top: sc_core::id::ModuleId,
    r: Rng,
    n_inst: usize,
    n_net: usize,
    clk: NetId,
    ports: Vec<(sc_core::id::PortId, i32, i32)>,
    n_port: usize,
}

impl Build<'_, '_> {
    fn net(&mut self) -> NetId {
        self.n_net += 1;
        self.t
            .add_net(&format!("n{}", self.n_net), self.top)
            .unwrap()
    }

    fn inst(&mut self, cell_name: &str, at: (i32, i32), pins: &[(&str, NetId)]) -> InstId {
        self.n_inst += 1;
        let i = self
            .t
            .add_inst(
                &format!("u{}", self.n_inst),
                self.top,
                MasterRef::LibCell(cell(cell_name)),
            )
            .unwrap();
        for &(p, n) in pins {
            let pin = self.t.add_pin(i, p).unwrap();
            self.t.connect(pin, Some(n)).unwrap();
        }
        self.t
            .place(
                i,
                Point {
                    x: at.0 * 1000,
                    y: at.1 * 1000,
                },
                Orient::N,
                PlaceStatus::Placed,
            )
            .unwrap();
        i
    }

    fn input(&mut self, name: &str, at: (i32, i32)) -> NetId {
        let n = self.net();
        let p = self
            .t
            .add_port(self.top, name, None, PortDir::Input)
            .unwrap();
        self.t.connect_port(p, Some(n)).unwrap();
        self.ports.push((p, at.0, at.1));
        n
    }

    fn flop(&mut self, d: NetId, q: Option<NetId>, at: (i32, i32), size: &str) -> InstId {
        let clk = self.clk;
        let mut pins = vec![("CLK", clk), ("D", d)];
        if let Some(q) = q {
            pins.push(("Q", q));
        }
        self.inst(size, at, &pins)
    }

    /// The chain from net `start` to a flop `end`, at row `y0`, with `len` gates. Returns the
    /// gates of the chain in order.
    fn chain(&mut self, start: NetId, x0: i32, y0: i32, len: usize, end: NetId) -> Vec<InstId> {
        let mut cur = start;
        let mut out = Vec::new();
        for k in 0..len {
            let (name, ins) = GATES[self.r.below(GATES.len() as u64) as usize];
            let at = (
                x0 + 14 * k as i32 + self.r.range(0, 8) as i32,
                y0 + self.r.range(0, 60) as i32,
            );
            let next = if k + 1 == len { end } else { self.net() };
            let pin_out =
                if name.starts_with("nand") || name.starts_with("nor") || name.starts_with("inv") {
                    "Y"
                } else {
                    "X"
                };
            let mut pins = vec![("A", cur), (pin_out, next)];
            if ins == 2 {
                let side = if self.r.below(3) == 0 {
                    self.n_port += 1;
                    let nm = format!("s{}", self.n_port);
                    let y = self.r.range(0, 100) as i32;
                    self.input(&nm, (0, y))
                } else {
                    self.n_port += 1;
                    let nm = format!("s{}", self.n_port);
                    let y = self.r.range(0, 100) as i32;
                    let src = self.input(&nm, (0, y));
                    let sn = self.net();
                    let sat = (at.0 - 6, at.1 + self.r.range(-20, 20) as i32);
                    let sat = (sat.0.max(0), sat.1.max(0));
                    self.inst("inv_1", sat, &[("A", src), ("Y", sn)]);
                    for _ in 0..self.r.below(3) {
                        self.flop(sn, None, (sat.0 + 4, sat.1 + 3), "dfxtp_1");
                    }
                    sn
                };
                pins.push(("B", side));
            }
            out.push(self.inst(name, at, &pins));
            // The other sinks of the net of the gate.
            if k + 1 != len {
                let m = self.r.below(4);
                for _ in 0..m {
                    let sat = (
                        at.0 + self.r.range(-10, 25) as i32,
                        (at.1 + self.r.range(-30, 30) as i32).max(0),
                    );
                    if self.r.below(2) == 0 {
                        self.flop(next, None, sat, "dfxtp_1");
                    } else {
                        let mid = self.net();
                        self.inst("inv_1", sat, &[("A", next), ("Y", mid)]);
                        self.flop(mid, None, (sat.0 + 5, sat.1), "dfxtp_1");
                    }
                }
            }
            cur = next;
        }
        out
    }
}

/// The design of `seed`.
pub fn design(seed: u64) -> Db {
    let sh = Shape::of(seed);
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(sky130().clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let clk = t.add_net("clk", top).unwrap();
    let cp = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(cp, Some(clk)).unwrap();
    let mut b = Build {
        t: &mut t,
        top,
        r: Rng(seed),
        n_inst: 0,
        n_net: 0,
        clk,
        ports: vec![(cp, 0, 50)],
        n_port: 0,
    };
    let a = b.input("a", (0, 20));
    let d0 = b.net();
    let la = b.r.range(3, 7) as usize;
    b.chain(a, 5, 10, la, d0);
    let q0 = b.net();
    let sz0 = ["dfxtp_1", "dfxtp_2", "dfxtp_4"][b.r.below(3) as usize];
    b.flop(d0, Some(q0), (5 + 14 * la as i32, 30), sz0);
    let d1 = b.net();
    let lb = b.r.range(3, 7) as usize;
    b.chain(q0, 10 + 14 * la as i32, 70, lb, d1);
    let yn = b.net();
    let sz1 = ["dfxtp_1", "dfxtp_2", "dfxtp_4"][b.r.below(3) as usize];
    b.flop(d1, Some(yn), (20 + 14 * (la + lb) as i32, 40), sz1);
    let y = b.t.add_port(top, "y", None, PortDir::Output).unwrap();
    b.t.connect_port(y, Some(yn)).unwrap();
    b.ports.push((y, 400, 40));
    let ports = std::mem::take(&mut b.ports);
    for (k, (p, x, y)) in ports.iter().enumerate() {
        let pin = t.add_io_pin(*p).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        t.place_io_pin(
            pin,
            Point {
                x: *x * 1000,
                y: (*y + k as i32) * 1000,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period {} [get_ports clk]\n\
         set_input_delay 50 -clock clk [get_ports a]\n\
         set_input_delay {} -clock clk [get_ports s*]\n\
         set_input_transition 30 [get_ports a]\n\
         set_input_transition 30 [get_ports s*]\n\
         set_output_delay 50 -clock clk [get_ports y]\n\
         set_load 10 [get_ports y]\n",
        sh.period,
        (sh.period * sh.side_frac).round()
    );
    t.add_constraints(
        "t.sdc",
        "default",
        sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap().0,
    )
    .unwrap();
    let _ = t.commit("fixture");
    db
}

/// The name of instance `i`.
pub fn name_of(db: &Db, i: InstId) -> String {
    db.name(*db.snapshot().design.insts.name.get(i.raw()))
        .to_owned()
}

/// The endpoints with a finite late slack: index and the worst slack over both edges.
pub fn endpoints(t: &mut Timer) -> Vec<(usize, f64)> {
    let g = t.timing_ready(SC).unwrap();
    let mut v = g.ready().endpoints_below(El::Late, f64::INFINITY);
    v.sort_by_key(|&(e, _)| e);
    v
}

/// The pin `pin` of instance `i`.
pub fn pin_of(db: &Db, i: InstId, pin: &str) -> PinId {
    let snap = db.snapshot();
    let d = &snap.design;
    d.pins_of(i)
        .into_iter()
        .find(|p| db.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap()
}

/// The change of the slack the timer's cone trial gives for `mv`.
pub fn trial(t: &mut Timer, db: &Db, mv: &sc_timing::Move) -> sc_timing::Delta {
    let snap = db.snapshot();
    let at = sc_db::DesignPlacement::of(db.id(), &snap);
    t.evaluate(
        mv,
        SC,
        100_000,
        &at,
        &mut sc_timing::Estimator::new(),
        &Job::new(None),
    )
    .unwrap()
}

/// A gate `g` (a `nand2_1` that drives four flops) whose side input is on a net `sn` that a flop
/// reads through a chain of six inverters: the worst path to the flops of `g` goes through the
/// input `a`, and the flop behind the chain is the more critical end. A larger input pin of `g`
/// on `sn` slows that flop. Returns the design and `g`.
pub fn side_case(a_delay: f64, s_delay: f64) -> (Db, InstId) {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(sky130().clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let clk = t.add_net("clk", top).unwrap();
    let cp = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(cp, Some(clk)).unwrap();
    let mut b = Build {
        t: &mut t,
        top,
        r: Rng(1),
        n_inst: 0,
        n_net: 0,
        clk,
        ports: vec![(cp, 0, 50)],
        n_port: 0,
    };
    let a = b.input("a", (0, 20));
    let s = b.input("s", (0, 60));
    let an = b.net();
    b.inst("buf_1", (5, 20), &[("A", a), ("X", an)]);
    let sn = b.net();
    b.inst("inv_1", (5, 60), &[("A", s), ("Y", sn)]);
    let gy = b.net();
    let g = b.inst("nand2_1", (30, 40), &[("A", an), ("B", sn), ("Y", gy)]);
    for k in 0..4 {
        b.flop(gy, None, (45 + 4 * k, 40), "dfxtp_1");
    }
    let mut cur = sn;
    for k in 0..14 {
        let next = b.net();
        b.inst("inv_1", (20 + 4 * k, 70), &[("A", cur), ("Y", next)]);
        cur = next;
    }
    b.flop(cur, None, (50, 70), "dfxtp_1");
    let ports = std::mem::take(&mut b.ports);
    for (k, (p, x, y)) in ports.iter().enumerate() {
        let pin = t.add_io_pin(*p).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        t.place_io_pin(
            pin,
            Point {
                x: *x * 1000,
                y: (*y + k as i32) * 1000,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 1000 [get_ports clk]\n\
         set_input_delay {a_delay} -clock clk [get_ports a]\n\
         set_input_delay {s_delay} -clock clk [get_ports s]\n\
         set_input_transition 30 [get_ports a]\n\
         set_input_transition 30 [get_ports s]\n"
    );
    t.add_constraints(
        "t.sdc",
        "default",
        sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap().0,
    )
    .unwrap();
    let _ = t.commit("side case");
    (db, g)
}

/// Error statistics of a set of (estimate, actual) pairs, both in ps.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub errs: Vec<f64>,
    pub worst: f64,
    /// Estimates above this gain (ps) whose actual change is below minus the same.
    pub sign_flips: usize,
}

impl Stats {
    pub fn add(&mut self, est: f64, actual: f64) {
        let e = (est - actual).abs();
        self.errs.push(e);
        if e > self.worst {
            self.worst = e;
        }
        if est > 1.0 && actual < -1.0 {
            self.sign_flips += 1;
        }
    }

    pub fn pct(&self, p: f64) -> f64 {
        let mut v = self.errs.clone();
        v.sort_by(f64::total_cmp);
        if v.is_empty() {
            return 0.0;
        }
        v[(((v.len() - 1) as f64) * p).round() as usize]
    }

    pub fn line(&self, what: &str) -> String {
        format!(
            "{what}: n {} p50 {:.2} p95 {:.2} worst {:.2} flips {}",
            self.errs.len(),
            self.pct(0.5),
            self.pct(0.95),
            self.worst,
            self.sign_flips
        )
    }
}
