//! Tests of the buffered-net hook of the timer, on the hand library of `timer_tests`.

#![allow(
    clippy::many_single_char_names,
    clippy::type_complexity,
    reason = "short names in numeric tests, and the instance list of the hand design as it is"
)]

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point, Rect};
use craft_db::{Db, DesignPlacement, PlaceStatus, PortDir};
use craft_kernel::Job;
use sc_buffer::buffered::{BufNetEst, BufNetIn, BufOut, BufWire, BufferedModel, SinkEst};

use crate::incr::cone::Move;
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::para::{BufWireKind, Estimator};
use crate::prop::NetHop;
use crate::prop::wire::Buffered;
use crate::source::netlist::NetlistSource;
use crate::timer::Timer;
use crate::timer::tests::{
    HEAD, SC, at, close2, design_db_in, inv_d, inv_s, knobs, late, libs_edit, parse,
};
use crate::types::{El, Rf, VertexId};

/// The hand library with the fit `d = 10 + 3 h + 0.2 s`, slew `7 + 2 h` on every combinational
/// arc of `INV` and `AND2`, and a buffer `BUF` (the inverter with the sense and function of a
/// buffer), so that gain mode has its tree.
pub(crate) fn gain_libs() -> craft_db::LibSet {
    use craft_db::library::{ArcKind, Fit, FittedDelay, FnVar, Function, Sense, SlewFit};
    let fit = Fit {
        a_ps: 10.0,
        b_ps: 3.0,
        c: 0.2,
        e_ps: 0.0,
        rms_ps: 0.0,
        max_ps: 0.0,
        samples: 112,
        clamped: 0,
        slew_lo_ps: 20.0,
        slew_hi_ps: 500.0,
        gain_lo: 0.5,
        gain_hi: 4.25,
        log_term: false,
    };
    let slew = SlewFit {
        f_ps: 7.0,
        g_ps: 2.0,
        k: 0.0,
        rms_ps: 0.0,
    };
    let fitted = std::sync::Arc::new(FittedDelay {
        rise: Some(fit.clone()),
        fall: Some(fit),
        rise_slew: Some(slew.clone()),
        fall_slew: Some(slew),
    });
    libs_edit(|l| {
        for m in &mut l.masters {
            if m.name == "INV" || m.name == "AND2" {
                for a in &mut m.arcs {
                    if a.kind == ArcKind::Combinational {
                        a.fit = Some(std::sync::Arc::clone(&fitted));
                    }
                }
            }
        }
        let mut b = l
            .masters
            .iter()
            .find(|m| m.name == "INV")
            .expect("the hand library has an inverter")
            .clone();
        b.name = "BUF".to_owned();
        b.area_um2 = Some(1.0);
        for a in &mut b.arcs {
            a.sense = Sense::Positive;
        }
        let out = b.pins.len() - 1;
        b.pins[out].function = Some(Function::TruthTable {
            vars: vec![FnVar::Pin(0)],
            bits: 0b10,
        });
        // The masters are sorted by name.
        let at = l.masters.partition_point(|m| m.name < b.name);
        l.masters.insert(at, b);
    })
}

/// A design with an ideal reset network, a constant net, a clock net with an inverter in it and
/// data nets, every instance and port placed on a grid.
fn mixed_design() -> Db {
    let mut db = design_db_in(
        gain_libs(),
        &[
            ("u_i1", "INV", &[("A", "n_rst"), ("Y", "n_r1")]),
            ("u_i2", "INV", &[("A", "n_r1"), ("Y", "n_r2")]),
            ("u_ck", "INV", &[("A", "n_clk"), ("Y", "n_ckb")]),
            (
                "u_f1",
                "DFFR",
                &[
                    ("CK", "n_clk"),
                    ("D", "n_din"),
                    ("RB", "n_r2"),
                    ("Q", "n_q1"),
                ],
            ),
            (
                "u_f2",
                "DFF",
                &[("CK", "n_ckb"), ("D", "n_o1"), ("Q", "n_q2")],
            ),
            ("u_i3", "INV", &[("A", "n_q1"), ("Y", "n_o1")]),
            ("u_t", "TIEHI", &[("HI", "n_hi")]),
            (
                "u_a",
                "AND2",
                &[("A", "n_hi"), ("B", "n_q2"), ("Y", "n_o2")],
            ),
            ("u_i4", "INV", &[("A", "n_o2"), ("Y", "n_o3")]),
            ("u_i5", "INV", &[("A", "n_o2"), ("Y", "n_o4")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("rst", PortDir::Input, "n_rst"),
            ("dout", PortDir::Output, "n_o3"),
            ("dout2", PortDir::Output, "n_o4"),
        ],
    );
    place_all(&mut db);
    db
}

/// Every instance and port of `db` on a grid.
fn place_all(db: &mut Db) {
    let snap = db.snapshot();
    let d = &snap.design;
    let insts: Vec<_> = (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .filter(|i| *d.insts.alive.get(i.raw()))
        .collect();
    let ports: Vec<_> = (0..d.ports.len())
        .map(craft_core::id::PortId::new)
        .collect();
    let mut x = db.begin();
    for (k, &i) in insts.iter().enumerate() {
        let k = i32::try_from(k).unwrap();
        let at = Point {
            x: 20_000 * (k % 5 + 1),
            y: 15_000 * (k / 5),
        };
        x.place(i, at, Orient::N, PlaceStatus::Placed).unwrap();
    }
    for (k, &p) in ports.iter().enumerate() {
        let pin = x.add_io_pin(p).unwrap();
        x.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let k = i32::try_from(k).unwrap();
        let at = Point {
            x: if k < 3 { 0 } else { 150_000 },
            y: 9_000 * k,
        };
        x.place_io_pin(pin, at, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("place");
}

const SDC: &str = "set_input_delay 100 -clock clk [get_ports rst]\n\
                   set_input_delay 10 -clock clk [get_ports din]\n\
                   set_input_transition 20 [get_ports din]\n\
                   set_output_delay 50 -clock clk [get_ports dout]\n\
                   set_output_delay 40 -clock clk [get_ports dout2]\n\
                   set_load 3 [get_ports dout]\n\
                   set_ideal_network -no_propagate [get_ports rst]\n";

fn bits(v: &[f64]) -> String {
    v.iter()
        .map(|x| format!("{:016x}", x.to_bits()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every value the timer gives, as bits, one line per value: slews, arrivals and required times
/// per tag, slacks, the load of each driver, the worst and total slack and the notes.
fn dump(t: &mut Timer) -> String {
    let mut s = String::new();
    t.update_full(&Job::new(None)).unwrap();
    for v in 0..t.graph().vertices() {
        let id = VertexId(u32::try_from(v).unwrap());
        let name = t.name(id);
        if name.is_empty() {
            continue;
        }
        let slew = t.slew(id, SC).unwrap();
        let _ = writeln!(s, "{name} slew {}", bits(slew.as_flattened()));
        for (tag, a) in t.arrival(id, SC).unwrap() {
            let _ = writeln!(s, "{name} arr {} {}", tag.0, bits(a.as_flattened()));
        }
        for (tag, a) in t.required(id, SC).unwrap() {
            let _ = writeln!(s, "{name} req {} {}", tag.0, bits(a.as_flattened()));
        }
        for el in El::ALL {
            if let Some(x) = t.slack(id, SC, el).unwrap() {
                let _ = writeln!(s, "{name} slack {} {}", el.idx(), bits(&x));
            }
        }
        if let Some(l) = t.driven_load(SC, id).unwrap() {
            let _ = writeln!(s, "{name} load {}", bits(&[l]));
        }
    }
    for el in El::ALL {
        let (w, n) = t.wns_tns(SC, el).unwrap();
        let _ = writeln!(
            s,
            "wns {} {} {}",
            el.idx(),
            bits(&[w.unwrap_or(f64::NAN)]),
            bits(&[n])
        );
    }
    for d in t.notes().unwrap() {
        let _ = writeln!(s, "note {} {}", d.code().as_str(), d.message);
    }
    s
}

fn timer_of(db: &Db, k: &TimingKnobs) -> Timer {
    let snap = db.snapshot();
    let src = NetlistSource::new(&snap).unwrap();
    Timer::with_source(
        Box::new(src),
        &craft_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}{SDC}")),
        k,
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"))
    .0
}

/// The modes of the bit-identity check: every wire rule and delay mode the accessor can meet.
fn modes() -> Vec<(&'static str, TimingKnobs)> {
    let with = |wire: &str, delay: &str, clocks: &str| TimingKnobs {
        wire: wire.to_owned(),
        delay_calc: delay.to_owned(),
        clocks: clocks.to_owned(),
        ..knobs()
    };
    vec![
        ("none correlate", with("none", "correlate", "ideal")),
        ("none gain", with("none", "gain", "ideal")),
        ("steiner correlate", with("steiner", "correlate", "ideal")),
        ("steiner gain", with("steiner", "gain", "ideal")),
        (
            "steiner propagated",
            with("steiner", "correlate", "propagated"),
        ),
    ]
}

/// With the model off every value equals the file made on the commit before the hook, bit for
/// bit, on a design with ideal, constant and clock nets, in every mode the accessor can meet.
#[test]
fn the_model_off_equals_the_timer_before_the_hook() {
    let db = mixed_design();
    let mut out = String::new();
    for (name, k) in modes() {
        let mut t = timer_of(&db, &k);
        let _ = writeln!(out, "== {name}");
        out.push_str(&dump(&mut t));
    }
    let path = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("tests/data/model_off.txt");
    if std::env::var_os("SC_BLESS").is_some() {
        std::fs::write(&path, &out).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap();
    assert!(out == want, "the values differ from {}", path.display());
}

// ---- the mock model ----

/// A model with hand values: a net of at least `min_sinks` sinks and `min_cap` fF of sink
/// capacitance is selected. Sink `i` has the hop `delay0 + i + per_slew * driver slew`.
#[derive(Debug)]
pub(crate) struct Mock {
    min_sinks: usize,
    min_cap: f64,
    fp: u64,
    /// The nets evaluated.
    calls: AtomicU64,
    /// The cell of drive class 1; every other cell is class 0.
    strong: Option<craft_core::id::LibCellId>,
    /// The drive classes asked for at evaluation.
    drives: Mutex<Vec<u8>>,
}

const LOAD: [f64; 2] = [5.0, 11.0];
const D0: [f32; 2] = [7.0, 9.0];
const PER: [f32; 2] = [0.5, 0.25];
const SLEW: [f32; 2] = [30.0, 40.0];

impl Mock {
    fn new(min_sinks: usize, fp: u64) -> Mock {
        Mock {
            min_sinks,
            min_cap: 0.0,
            fp,
            calls: AtomicU64::new(0),
            strong: None,
            drives: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }
}

impl BufferedModel for Mock {
    fn net(&self, q: &BufNetIn<'_>, out: &mut BufOut<'_>) -> Option<BufNetEst> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.drives.lock().unwrap().push(q.drive);
        let cap: f64 = q.sinks.iter().map(|s| s.cap_ff[0]).sum();
        if q.sinks.len() < self.min_sinks || cap < self.min_cap {
            return None;
        }
        for e in 0..2 {
            for (i, s) in out.sink[e].iter_mut().enumerate() {
                #[allow(clippy::cast_precision_loss, reason = "a small sink index")]
                let d = D0[e] + i as f32;
                *s = SinkEst {
                    delay0_ps: d,
                    per_slew: PER[e],
                    slew_ps: SLEW[e],
                    per_um: 0.0,
                };
            }
        }
        Some(BufNetEst {
            driver_load_ff: LOAD,
            buffers: 2,
            area_um2: 3.0,
        })
    }

    fn fingerprint(&self) -> u64 {
        self.fp
    }

    fn drive_class_of(
        &self,
        _m: &dyn sc_buffer::StageModel,
        _group: u8,
        cell: craft_core::id::LibCellId,
        _out_pin: u16,
        _at: Point,
    ) -> Result<Option<u8>, craft_api::diag::Diagnostic> {
        Ok(Some(u8::from(self.strong == Some(cell))))
    }

    fn ideal_drive_class(&self, _group: u8) -> Option<u8> {
        Some(0)
    }
}

fn buffered(m: &Arc<Mock>) -> Buffered {
    Buffered {
        model: Arc::clone(m) as Arc<dyn BufferedModel>,
        wire: BufWireKind::Tree,
    }
}

/// `din -> g0 -> n1 -> s<i> -> m<i> -> t<i> -> o<i>`, all placed: `n1` has `n` sinks and every
/// other net one.
fn fan(n: usize) -> Db {
    let mut names = Vec::new();
    for i in 0..n {
        names.push((
            format!("s{i}"),
            format!("t{i}"),
            format!("m{i}"),
            format!("r{i}"),
            format!("o{i}"),
        ));
    }
    let s_pins: Vec<[(&str, &str); 2]> = names
        .iter()
        .map(|x| [("A", "n1"), ("Y", x.2.as_str())])
        .collect();
    let t_pins: Vec<[(&str, &str); 2]> = names
        .iter()
        .map(|x| [("A", x.2.as_str()), ("Y", x.3.as_str())])
        .collect();
    let g0: [(&str, &str); 2] = [("A", "n0"), ("Y", "n1")];
    let mut insts: Vec<(&str, &str, &[(&str, &str)])> = vec![("g0", "INV", &g0)];
    for (x, (s, t)) in names.iter().zip(s_pins.iter().zip(&t_pins)) {
        insts.push((x.0.as_str(), "INV", s));
        insts.push((x.1.as_str(), "INV", t));
    }
    let mut ports: Vec<(&str, PortDir, &str)> = vec![
        ("clk", PortDir::Input, "n_clk"),
        ("din", PortDir::Input, "n0"),
    ];
    for x in &names {
        ports.push((x.4.as_str(), PortDir::Output, x.3.as_str()));
    }
    let mut db = design_db_in(two_inverters(), &insts, &ports);
    place_all(&mut db);
    let mut x = db.begin();
    x.add_constraints("t.sdc", "default", parse(&format!("{HEAD}{FAN_SDC}")).cmds)
        .unwrap();
    let _ = x.commit("constraints");
    db
}

const FAN_SDC: &str = "set_input_delay 100 -clock clk [get_ports din]\n\
                       set_input_transition 20 [get_ports din]\n";

/// [`gain_libs`] with `INV2`: the inverter with twice its input capacitance and half its drive
/// resistance, of the same shape.
fn two_inverters() -> craft_db::LibSet {
    let mut s = gain_libs();
    let l = Arc::make_mut(&mut s.libs[0].library);
    let mut b = l
        .masters
        .iter()
        .find(|m| m.name == "INV")
        .expect("the hand library has an inverter")
        .clone();
    b.name = "INV2".to_owned();
    b.pins[0].cap_ff *= 2.0;
    let at = l.masters.partition_point(|m| m.name < b.name);
    l.masters.insert(at, b);
    s
}

fn wire_knobs() -> WireKnobs {
    WireKnobs {
        signal_r_kohm_per_um: 0.01,
        signal_c_ff_per_um: 0.2,
        ..WireKnobs::default()
    }
}

fn mode(wire: &str) -> TimingKnobs {
    TimingKnobs {
        wire: wire.to_owned(),
        check_full: true,
        ..knobs()
    }
}

/// A timer on the committed design, up to date, with its estimator.
fn on_db(db: &Db, k: &TimingKnobs, m: &Arc<Mock>) -> (Timer, Estimator, Vec<Diagnostic>) {
    let snap = db.snapshot();
    let mut para = Estimator::new();
    let (mut t, notes) = Timer::from_db_buffered(
        db,
        &DesignPlacement::of(db.id(), &snap),
        &mut para,
        k,
        &wire_knobs(),
        Some(&buffered(m)),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    t.update_full(&Job::new(None)).unwrap();
    (t, para, notes)
}

/// Brings `t` to the head of `db` and through `timing.check_full`.
fn sync(t: &mut Timer, db: &Db, para: &mut Estimator) {
    let snap = db.snapshot();
    t.sync(
        db,
        &DesignPlacement::of(db.id(), &snap),
        para,
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&Job::new(None))
        .unwrap_or_else(|d| panic!("{d:?}"));
}

fn inst(db: &Db, name: &str) -> craft_core::id::InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .find(|&k| *d.insts.alive.get(k.raw()) && d.inst_name(k) == name)
        .unwrap()
}

fn cell(db: &Db, name: &str) -> craft_core::id::LibCellId {
    db.snapshot()
        .design
        .libs
        .as_deref()
        .unwrap()
        .cell(name)
        .unwrap()
}

fn resize(db: &mut Db, i: &str, to: &str) {
    let (id, c) = (inst(db, i), cell(db, to));
    let mut x = db.begin();
    x.set_master(id, craft_db::MasterRef::LibCell(c)).unwrap();
    let _ = x.commit("resize");
}

fn net_of(t: &Timer, driver: &str) -> u32 {
    let v = t.vertex(driver).unwrap();
    t.drives[v.0 as usize]
}

/// The sinks of `n1` take the hand hops, per edge, and the driver the model's load, with and
/// without a wire context; an unselected net keeps its pin load without one (it does not read
/// 0 fF) and its wire model with one.
#[test]
fn a_selected_net_takes_the_hand_values_and_others_keep_their_rule() {
    for wire in ["none", "steiner"] {
        let db = fan(3);
        let m = Arc::new(Mock::new(2, 1));
        let (mut t, _, notes) = on_db(&db, &mode(wire), &m);
        let n1 = net_of(&t, "g0/Y");
        assert_eq!(t.buffered_nets(), vec![n1], "{wire}");
        assert_eq!(t.buffered_cost(n1), Some((2, 3.0)));
        // The input of an inverter: the falling input gives the rising output.
        let (inp, inp_v) = (late(&mut t, "g0/A"), at(&mut t, "g0/A"));
        let in_slew = t.slew(inp_v, SC).unwrap()[El::Late.idx()];
        let drv = late(&mut t, "g0/Y");
        close2(
            drv,
            [
                inp[1] + inv_d(true, in_slew[1], LOAD[0]),
                inp[0] + inv_d(false, in_slew[0], LOAD[1]),
            ],
        );
        let drv_slew = [
            inv_s(true, in_slew[1], LOAD[0]),
            inv_s(false, in_slew[0], LOAD[1]),
        ];
        for (i, s) in ["s0/A", "s1/A", "s2/A"].iter().enumerate() {
            #[allow(clippy::cast_precision_loss, reason = "a small sink index")]
            let k = i as f64;
            let want =
                [0, 1].map(|e| drv[e] + f64::from(D0[e]) + k + f64::from(PER[e]) * drv_slew[e]);
            close2(late(&mut t, s), want);
            let v = at(&mut t, s);
            let sl = t.slew(v, SC).unwrap()[El::Late.idx()];
            close2(sl, [f64::from(SLEW[0]), f64::from(SLEW[1])]);
        }
        // The early side takes the same numbers, so setup and the merges stay consistent.
        let v = at(&mut t, "s1/A");
        let a = t.arrival(v, SC).unwrap();
        assert_eq!(
            a[0].1[El::Early.idx()].map(f64::to_bits),
            a[0].1[El::Late.idx()].map(f64::to_bits)
        );
        // `s0` has one sink, not selected: its input fall gives its output rise at its load.
        let s0a = late(&mut t, "s0/A");
        let n = net_of(&t, "s0/Y");
        let load = |rf: Rf| match t.net_hop(n as usize) {
            NetHop::Buffered(_) => panic!("{wire}: `m0` is not selected"),
            NetHop::Wire(w) => w.expect("a wire model").pi[rf.idx()].total(),
            NetHop::Lumped => 2.0,
        };
        let (rise, fall) = (load(Rf::Rise), load(Rf::Fall));
        if wire == "steiner" {
            assert!(rise > 2.0, "{rise}");
            assert!(t.wire.as_ref().unwrap().nets[n1 as usize].is_none());
        } else {
            assert!(t.wire.is_none());
        }
        let got = late(&mut t, "s0/Y");
        if wire == "none" {
            close2(
                got,
                [
                    s0a[1] + inv_d(true, f64::from(SLEW[1]), rise),
                    s0a[0] + inv_d(false, f64::from(SLEW[0]), fall),
                ],
            );
        }
        // The note: the count and the largest net.
        let note = notes
            .iter()
            .find(|d| d.code().as_str() == "TIM0421")
            .unwrap_or_else(|| panic!("{notes:?}"));
        assert_eq!(
            note.message,
            "1 nets are timed with the buffered-net model; the largest: `n1` (3 sinks)"
        );
    }
}

/// An unselected net on a Steiner wire keeps the rule of the timer: the driver sees the
/// effective capacitance of the pi of its net. With the waveform read off (the table rule of the
/// effective capacitance, the one of estimate and gain mode) the tables are affine in the load,
/// so the driver delay is the table at the effective capacitance of the solve of `wire::ceff` on
/// the pi of the net.
#[test]
fn an_unselected_net_on_a_wire_takes_the_effective_capacitance_of_its_pi() {
    let db = fan(3);
    let m = Arc::new(Mock::new(2, 1));
    let (mut t, _, _) = on_db(&db, &mode("steiner"), &m);
    t.wave = false;
    t.update_full(&Job::new(None)).unwrap();
    let n = net_of(&t, "s0/Y");
    let s0a = late(&mut t, "s0/A");
    let NetHop::Wire(Some(w)) = t.net_hop(n as usize) else {
        panic!("`s0/Y` is on a wire");
    };
    let pis = [w.pi[Rf::Rise.idx()], w.pi[Rf::Fall.idx()]];
    let libs = crate::timer::tests::libs();
    let (lib, _) = crate::delay::PackedLib::build(&libs).unwrap();
    let inv = libs.cell("INV").unwrap();
    let out_pin = lib.pins_of(inv).iter().position(|p| p.name == "Y").unwrap();
    let thr = lib.pins_of(inv)[out_pin].thresholds;
    let arc = lib
        .arcs_of(inv)
        .iter()
        .find(|a| usize::from(a.to_pin) == out_pin)
        .unwrap();
    let calc = crate::delay::calc(crate::delay::DelayMode::Correlate);
    let solve = |rf: Rf, slew: f32| {
        crate::wire::ceff::ceff(&lib, arc, &thr, rf, f64::from(slew), pis[rf.idx()], calc, 8)
            .unwrap()
    };
    let (rise, fall) = (solve(Rf::Rise, SLEW[1]), solve(Rf::Fall, SLEW[0]));
    // The shielding makes the effective capacitance smaller than the total.
    assert!(rise.c_eff < pis[0].total() && fall.c_eff < pis[1].total());
    close2(
        late(&mut t, "s0/Y"),
        [
            s0a[1] + inv_d(true, f64::from(SLEW[1]), rise.c_eff),
            s0a[0] + inv_d(false, f64::from(SLEW[0]), fall.c_eff),
        ],
    );
}

/// A net with a stored network is not offered to the buffered-net model, whatever
/// `timing.wire` says: the network wins, and the net keeps its model and has no row. Without the
/// network the same net is selected.
#[test]
fn a_stored_network_wins_over_the_buffered_net_model() {
    use craft_db::{RcNet, RcNode};
    for wire in ["none", "steiner"] {
        let mut db = fan(3);
        let m = Arc::new(Mock::new(2, 1));
        {
            let (t, _, _) = on_db(&db, &mode(wire), &m);
            assert_eq!(t.buffered_nets().len(), 1, "{wire}: selected without it");
        }
        let (net, pins, rc_corner) = {
            let snap = db.snapshot();
            let d = &snap.design;
            let net = (0..d.nets.len())
                .map(craft_core::id::NetId::new)
                .find(|&n| &*d.net_name(n) == "n1")
                .unwrap();
            (
                net,
                d.net_pins().row(net.index()).to_vec(),
                d.corners[0].rc.clone(),
            )
        };
        assert_eq!(pins.len(), 4, "g0/Y and three sinks");
        let rc = RcNet {
            nodes: pins
                .iter()
                .enumerate()
                .map(|(k, &p)| RcNode {
                    pin: Some(p),
                    at: craft_core::geom::Point {
                        x: i32::try_from(k).unwrap(),
                        y: 0,
                    },
                    layer: None,
                })
                .collect(),
            res: vec![(0, 1, 1.0), (0, 2, 1.0), (0, 3, 1.0)],
            gnd: vec![0.5; 4],
            couple: Vec::new(),
        };
        let mut x = db.begin();
        x.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
        let _ = x.commit("extract");
        let (t, _, _) = on_db(&db, &mode(wire), &m);
        assert!(t.buffered_nets().is_empty(), "{wire}: the network wins");
        let n1 = net_of(&t, "g0/Y");
        let w = t.wire.as_ref().expect("a wire model").nets[n1 as usize]
            .clone()
            .expect("the net has its network");
        assert_eq!(w.rc, crate::para::RcState::Stored, "{wire}");
    }
}

/// The bound path gives the model the strip bound: no tree is built for a selected net.
#[test]
fn the_bound_path_reads_the_strip_bound() {
    #[derive(Debug)]
    struct NoTree;
    impl BufferedModel for NoTree {
        fn net(&self, q: &BufNetIn<'_>, out: &mut BufOut<'_>) -> Option<BufNetEst> {
            let BufWire::Bound { total_um, path_um } = q.wire else {
                panic!("the bound path gave {:?}", q.wire);
            };
            assert!(total_um > 0.0 && path_um > 0.0 && path_um <= total_um);
            out.sink[0].fill(SinkEst::default());
            out.sink[1].fill(SinkEst::default());
            Some(BufNetEst {
                driver_load_ff: [1.0; 2],
                buffers: 0,
                area_um2: 0.0,
            })
        }
        fn fingerprint(&self) -> u64 {
            7
        }
        fn drive_class_of(
            &self,
            _: &dyn sc_buffer::StageModel,
            _: u8,
            _: craft_core::id::LibCellId,
            _: u16,
            _: Point,
        ) -> Result<Option<u8>, craft_api::diag::Diagnostic> {
            Ok(Some(0))
        }
        fn ideal_drive_class(&self, _: u8) -> Option<u8> {
            Some(0)
        }
    }
    let db = fan(3);
    let snap = db.snapshot();
    let (t, _) = Timer::new_placed(
        &snap,
        &DesignPlacement::of(db.id(), &snap),
        &mut Estimator::new(),
        &mode("steiner"),
        &wire_knobs(),
        Some(&Buffered {
            model: Arc::new(NoTree),
            wire: BufWireKind::Bound,
        }),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    // Every net with a driver and a sink: `n0`, `n1`, three `m<i>` and three `r<i>`.
    assert_eq!(t.buffered_nets().len(), 8);
}

/// No function but the accessor reads the wire models or the pin and port loads of a net.
#[test]
fn every_reader_of_a_net_goes_through_the_accessor() {
    let src = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
    let mut stack = vec![src.clone()];
    let mut files = 0;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let rel = p.strip_prefix(&src).unwrap().to_string_lossy().into_owned();
            if p.extension().is_none_or(|x| x != "rs") || rel.ends_with("_tests.rs") {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&p).unwrap();
            // The test modules at the end of a file read what they like.
            let text = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (k, line) in text.lines().enumerate() {
                let wire_read = line.contains("env.wire") && !line.contains("//");
                let wire_nets = [
                    "self.wire.as_ref().unwrap().nets[",
                    "w.nets[n",
                    "wire.nets[",
                ]
                .iter()
                .any(|x| line.contains(x));
                let load_read = line.contains("l.pin[") || line.contains("loads[n].pin");
                let allowed_wire =
                    rel == "prop/mod.rs" || rel.starts_with("incr/") || rel.starts_with("para/");
                let allowed_load = rel == "prop/mod.rs" || rel == "timer.rs";
                assert!(
                    allowed_wire || !(wire_read || wire_nets),
                    "{rel}:{}: reads the wire model of a net: {line}",
                    k + 1
                );
                assert!(
                    allowed_load || !load_read,
                    "{rel}:{}: reads the load of a net: {line}",
                    k + 1
                );
            }
        }
    }
    assert!(files > 50, "{files}");
}

/// A propagated clock net, an ideal net, a constant net and a data net driven by a member of the
/// clock network behind a generated clock are never offered. Mutation: drop the member test of
/// `offered`, and `n_clk`, `n_ckb` and `n_gc` are selected.
#[test]
fn clock_ideal_and_constant_nets_are_never_offered() {
    let db = mixed_design();
    let m = Arc::new(Mock::new(1, 3));
    let snap = db.snapshot();
    let sdc = format!("{HEAD}{SDC}");
    let t = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &DesignPlacement::of(db.id(), &snap),
        &mut Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&sdc),
        &TimingKnobs {
            clocks: "propagated".to_owned(),
            ..mode("steiner")
        },
        &wire_knobs(),
        Some(&buffered(&m)),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"))
    .0;
    let names: Vec<String> = t.buffered_nets().iter().map(|&n| t.net_name(n)).collect();
    for n in ["n_clk", "n_ckb", "n_rst", "n_hi"] {
        assert!(!names.iter().any(|x| x == n), "{n} in {names:?}");
    }
    assert!(names.iter().any(|x| x == "n_o2"), "{names:?}");

    // A generated clock on a register output: its net reaches a clock pin.
    let mut db = design_db_in(
        gain_libs(),
        &[
            (
                "u_g",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_gc")],
            ),
            ("u_f", "DFF", &[("CK", "n_gc"), ("D", "n_d2"), ("Q", "n_o")]),
            ("u_i", "INV", &[("A", "n_gc"), ("Y", "n_d2")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    place_all(&mut db);
    let snap = db.snapshot();
    let t = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &DesignPlacement::of(db.id(), &snap),
        &mut Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!(
            "{HEAD}create_generated_clock -name g -source [get_pins u_g/CK] -divide_by 2 \
             [get_pins u_g/Q]\n"
        )),
        &TimingKnobs {
            clocks: "propagated".to_owned(),
            ..mode("steiner")
        },
        &wire_knobs(),
        Some(&buffered(&m)),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"))
    .0;
    let names: Vec<String> = t.buffered_nets().iter().map(|&n| t.net_name(n)).collect();
    assert!(t.clock_net().is_member(t.vertex("u_g/Q").unwrap()));
    assert!(!names.iter().any(|x| x == "n_gc"), "{names:?}");
    // The net behind the inverter leads to a data pin and is in the network up to there.
    assert!(!names.iter().any(|x| x == "n_d2"), "{names:?}");
    assert!(names.iter().any(|x| x == "n_o"), "{names:?}");
}

/// In gain mode a selected net's driver takes the fit at its actual gain with no ideal tree:
/// 40 fF on an input of 2 fF is gain 20; with the tree it would be the fit at the target plus
/// stages of the reference buffer.
#[test]
fn gain_mode_has_no_tree_on_a_selected_net() {
    #[derive(Debug)]
    struct Heavy;
    impl BufferedModel for Heavy {
        fn net(&self, q: &BufNetIn<'_>, out: &mut BufOut<'_>) -> Option<BufNetEst> {
            if q.sinks.len() < 2 {
                return None;
            }
            out.sink[0].fill(SinkEst::default());
            out.sink[1].fill(SinkEst::default());
            Some(BufNetEst {
                driver_load_ff: [40.0; 2],
                buffers: 0,
                area_um2: 0.0,
            })
        }
        fn fingerprint(&self) -> u64 {
            9
        }
        fn drive_class_of(
            &self,
            _: &dyn sc_buffer::StageModel,
            _: u8,
            _: craft_core::id::LibCellId,
            _: u16,
            _: Point,
        ) -> Result<Option<u8>, craft_api::diag::Diagnostic> {
            Ok(Some(0))
        }
        fn ideal_drive_class(&self, _: u8) -> Option<u8> {
            Some(0)
        }
    }
    let db = fan(3);
    let snap = db.snapshot();
    let k = TimingKnobs {
        delay_calc: "gain".to_owned(),
        ..mode("none")
    };
    let (mut t, _) = Timer::new_buffered(
        &snap,
        &k,
        &wire_knobs(),
        Some(&Buffered {
            model: Arc::new(Heavy),
            wire: BufWireKind::Tree,
        }),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    // 10 + 3 * 20 + 0.2 * 20 = 74 ps after the input delay of 100 ps.
    close2(late(&mut t, "g0/Y"), [174.0, 174.0]);
}

/// The design-rule queries are closed on a timer with the model, with its code and message.
#[test]
fn drc_ready_refuses_a_timer_with_the_model() {
    let db = fan(3);
    let m = Arc::new(Mock::new(2, 1));
    let (mut t, _, _) = on_db(&db, &mode("none"), &m);
    let Err(e) = t.drc_ready(crate::types::Scenario(0)) else {
        panic!("the query was not refused");
    };
    assert_eq!(e.code().as_str(), "TIM0721");
    assert!(e.message.contains("`timing.buffered`"), "{}", e.message);
}

/// A move of a sink, a resize of a sink, of the driver (one net built again when its class
/// changes), and a sink added: after each sync `timing.check_full` is clean, in both wire
/// contexts.
#[test]
fn local_updates_stay_equal_to_a_fresh_timer() {
    for wire in ["none", "steiner"] {
        let mut db = fan(4);
        let m = Arc::new(Mock {
            strong: Some(cell(&db, "INV2")),
            ..Mock::new(2, 1)
        });
        let (mut t, mut para, _) = on_db(&db, &mode(wire), &m);
        // A sink moves.
        let i = inst(&db, "s1");
        let mut x = db.begin();
        x.place(
            i,
            Point {
                x: 77_000,
                y: 21_000,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = x.commit("move");
        sync(&mut t, &db, &mut para);
        // A sink is resized: `n1` has another capacitance.
        resize(&mut db, "s2", "INV2");
        sync(&mut t, &db, &mut para);
        // The driver is resized.
        resize(&mut db, "g0", "INV2");
        sync(&mut t, &db, &mut para);
        // A sink is added: `s3` also reads `m0`, which is then selected.
        let a = pin_named(&db, inst(&db, "t3"), "A");
        let m0 = net_named(&db, "m0");
        let mut x = db.begin();
        x.connect(a, Some(m0)).unwrap();
        let _ = x.commit("sink");
        sync(&mut t, &db, &mut para);
        let n = net_of(&t, "s0/Y");
        assert!(t.buffered_nets().contains(&n), "{wire}");
        // A new instance on a new net, reading `n1`: a topology edit with a new flat net.
        let top = db.snapshot().design.top.unwrap();
        let inv = cell(&db, "INV");
        let n1 = net_named(&db, "n1");
        let mut x = db.begin();
        let b = x
            .add_inst(
                craft_db::ROOT_SCOPE,
                "new_i",
                top,
                craft_db::MasterRef::LibCell(inv),
            )
            .unwrap();
        let out = x.add_net(craft_db::ROOT_SCOPE, "new_n", top).unwrap();
        let ia = x.add_pin(b, "A").unwrap();
        let iy = x.add_pin(b, "Y").unwrap();
        x.connect(ia, Some(n1)).unwrap();
        x.connect(iy, Some(out)).unwrap();
        x.place(
            b,
            Point {
                x: 60_000,
                y: 9_000,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = x.commit("new instance");
        sync(&mut t, &db, &mut para);
        let n = net_of(&t, "g0/Y");
        assert!(t.buffered_nets().contains(&n), "{wire}");
    }
}

/// A resize of a driver to a cell of another class makes that one net ask the model again
/// (with its input net, whose sink changed), with the new class; no other net of the design.
#[test]
fn a_driver_resize_to_another_class_builds_its_nets_again() {
    for wire in ["none", "steiner"] {
        let mut db = fan(4);
        let m = Arc::new(Mock {
            strong: Some(cell(&db, "INV2")),
            ..Mock::new(2, 1)
        });
        let k = TimingKnobs {
            check_full: false,
            ..mode(wire)
        };
        let (mut t, mut para, _) = on_db(&db, &k, &m);
        m.drives.lock().unwrap().clear();
        let before = m.calls();
        resize(&mut db, "g0", "INV2");
        sync(&mut t, &db, &mut para);
        assert_eq!(
            m.calls() - before,
            2,
            "{wire}: the nets of the pins of `g0`"
        );
        let d = m.drives.lock().unwrap().clone();
        assert!(d.contains(&1), "{wire}: {d:?}");
        // Moving nothing asks nothing.
        let before = m.calls();
        sync(&mut t, &db, &mut para);
        assert_eq!(m.calls(), before, "{wire}");
    }
}

fn pin_named(db: &Db, i: craft_core::id::InstId, name: &str) -> craft_core::id::PinId {
    let snap = db.snapshot();
    let d = &snap.design;
    d.pins_of(i)
        .into_iter()
        .find(|&p| db.name(*d.pins.port.get(p.raw())) == name)
        .unwrap()
}

fn net_named(db: &Db, name: &str) -> craft_core::id::NetId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.nets.len())
        .map(craft_core::id::NetId::new)
        .find(|&n| d.net_name(n) == name)
        .unwrap()
}

/// A timer built with a second model on the same estimator decides every net again: the entries
/// of the first model say "not selected". Mutation: leave the model out of the context of the
/// estimator, and the stale entries make `TIM0602` fire.
#[test]
fn a_second_model_on_one_estimator_decides_every_net_again() {
    let mut db = fan(3);
    let snap = db.snapshot();
    let place = DesignPlacement::of(db.id(), &snap);
    let mut para = Estimator::new();
    let job = Job::new(None);
    let k = mode("steiner");
    let none = Arc::new(Mock::new(100, 1));
    let (t, _) = Timer::from_db_buffered(
        &db,
        &place,
        &mut para,
        &k,
        &wire_knobs(),
        Some(&buffered(&none)),
        &job,
    )
    .unwrap();
    assert_eq!(t.buffered_nets(), Vec::<u32>::new());
    let every = Arc::new(Mock::new(1, 2));
    let (mut t, _) = Timer::from_db_buffered(
        &db,
        &place,
        &mut para,
        &k,
        &wire_knobs(),
        Some(&buffered(&every)),
        &job,
    )
    .unwrap();
    assert_eq!(t.buffered_nets().len(), 8);
    t.update_full(&job).unwrap();
    // `check_full` compares with a fresh timer and a fresh estimator.
    let i = inst(&db, "s1");
    let mut x = db.begin();
    x.place(
        i,
        Point {
            x: 77_000,
            y: 21_000,
        },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    sync(&mut t, &db, &mut para);
}

/// With the model on, every hold check is not timed: the warning with the count, no `TIM0503`,
/// and no hold slack anywhere.
#[test]
fn hold_is_not_timed_with_the_model() {
    let db = mixed_design();
    let m = Arc::new(Mock::new(100, 1));
    let snap = db.snapshot();
    let mut t = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &DesignPlacement::of(db.id(), &snap),
        &mut Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}{SDC}")),
        &knobs(),
        &wire_knobs(),
        Some(&buffered(&m)),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"))
    .0;
    t.update_full(&Job::new(None)).unwrap();
    let notes = t.notes().unwrap().to_vec();
    let w = notes
        .iter()
        .find(|d| d.code().as_str() == "TIM0516")
        .unwrap_or_else(|| panic!("{notes:?}"));
    // The two flops, the clear pin of one of them and the two output ports.
    assert_eq!(
        w.message,
        "the hold checks of 5 endpoints are not timed: `timing.buffered` is on, and hold is not \
         timed on a timer with the buffered-net model"
    );
    assert!(
        notes.iter().all(|d| d.code().as_str() != "TIM0503"),
        "{notes:?}"
    );
    let (wns, tns) = t.wns_tns(SC, El::Early).unwrap();
    assert_eq!((wns, tns), (None, 0.0));
    assert!(t.wns_tns(SC, El::Late).unwrap().0.is_some());
}

/// An endpoint with a hold check only keeps its report: launches reach it, so it has the setup side
/// of `TIM0503` and not `TIM0505`, and a hold check only by a false path has neither.
#[test]
fn an_endpoint_with_a_hold_check_only_is_not_called_unreached() {
    let notes_of = |extra: &str| {
        let db = fan(1);
        let snap = db.snapshot();
        let m = Arc::new(Mock::new(100, 1));
        let mut t = Timer::with_source(
            Box::new(NetlistSource::new(&snap).unwrap()),
            &DesignPlacement::of(db.id(), &snap),
            &mut Estimator::new(),
            snap.design.libs.as_deref().unwrap(),
            &parse(&format!("{HEAD}{FAN_SDC}{extra}")),
            &knobs(),
            &wire_knobs(),
            Some(&buffered(&m)),
            &Job::new(None),
        )
        .unwrap_or_else(|d| panic!("{d:?}"))
        .0;
        t.update_full(&Job::new(None)).unwrap();
        t.notes().unwrap().to_vec()
    };
    let n = notes_of("set_output_delay 50 -min -clock clk [get_ports o0]\n");
    let msg = |code: &str| {
        n.iter()
            .find(|d| d.code().as_str() == code)
            .map(|d| d.message.clone())
    };
    assert_eq!(
        msg("TIM0503").as_deref(),
        Some("1 endpoints have no setup check; first: `o0`"),
        "{n:?}"
    );
    assert_eq!(msg("TIM0505"), None, "{n:?}");
    assert!(msg("TIM0516").is_some(), "{n:?}");
    let n = notes_of(
        "set_output_delay 50 -clock clk [get_ports o0]\n\
         set_false_path -setup -from [get_ports din]\n",
    );
    for code in ["TIM0503", "TIM0505", "TIM0511"] {
        assert!(n.iter().all(|d| d.code().as_str() != code), "{code}: {n:?}");
    }
}

/// A latch whose only launch has a hold check and no setup check (a false path): its departure
/// comes only from the hold row of `captures`, so the arrivals behind it, early and late, and the
/// setup slacks equal those with hold computed. Mutation: the filter in `captures` loses the
/// departure, and the arrivals behind the latch change.
#[test]
fn the_hold_filter_leaves_the_setup_of_latches() {
    let mut db = design_db_in(
        gain_libs(),
        &[
            ("u_i1", "INV", &[("A", "n_d2"), ("Y", "n_1")]),
            ("u_l", "LAT", &[("G", "n_clk"), ("D", "n_1"), ("Q", "n_q")]),
            ("u_i2", "INV", &[("A", "n_q"), ("Y", "n_2")]),
            ("u_f", "DFF", &[("CK", "n_clk"), ("D", "n_2"), ("Q", "n_o")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din2", PortDir::Input, "n_d2"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    place_all(&mut db);
    let snap = db.snapshot();
    let build = |b: Option<&Buffered>| {
        Timer::with_source(
            Box::new(NetlistSource::new(&snap).unwrap()),
            &DesignPlacement::of(db.id(), &snap),
            &mut Estimator::new(),
            snap.design.libs.as_deref().unwrap(),
            &parse(&format!(
                "{HEAD}set_false_path -setup -from [get_ports din2]\n\
                 set_input_delay 1100 -clock clk [get_ports din2]\n\
                 set_input_transition 20 [get_ports din2]\n"
            )),
            &knobs(),
            &wire_knobs(),
            b,
            &Job::new(None),
        )
        .unwrap_or_else(|d| panic!("{d:?}"))
        .0
    };
    let m = Arc::new(Mock::new(100, 1));
    let (mut on, mut off) = (build(Some(&buffered(&m))), build(None));
    on.update_full(&Job::new(None)).unwrap();
    off.update_full(&Job::new(None)).unwrap();
    let mut late_slacks = 0;
    for v in 0..on.graph().vertices() {
        let id = VertexId(u32::try_from(v).unwrap());
        let per_tag = |t: &mut Timer| -> Vec<(u32, Vec<u64>)> {
            t.arrival(id, SC)
                .unwrap()
                .into_iter()
                .map(|(tag, a)| {
                    (
                        tag.0,
                        a.as_flattened().iter().map(|x| x.to_bits()).collect(),
                    )
                })
                .collect()
        };
        assert_eq!(per_tag(&mut on), per_tag(&mut off), "vertex {v}");
        let bits = |x: Option<[f64; 2]>| x.map(|a| a.map(f64::to_bits));
        let a = bits(on.slack(id, SC, El::Late).unwrap());
        late_slacks += usize::from(a.is_some());
        assert_eq!(a, bits(off.slack(id, SC, El::Late).unwrap()), "vertex {v}");
    }
    assert!(late_slacks > 0);
    assert!(off.wns_tns(SC, El::Early).unwrap().0.is_some());
    assert_eq!(on.wns_tns(SC, El::Early).unwrap().0, None);
}

/// A buffer move is refused with the model. A resize that flips a net's selection, in either
/// direction, evaluated and dropped, leaves the table and every value as they were, and the
/// answer of the evaluation is that of the commit.
#[test]
fn evaluate_refuses_a_buffer_and_times_a_flipped_selection() {
    for wire in ["none", "steiner"] {
        for (start, to, before_sel, after_sel) in [("INV", "INV2", 0, 1), ("INV2", "INV", 1, 0)] {
            let mut db = fan(3);
            if start != "INV" {
                resize(&mut db, "s0", start);
            }
            // Three sinks of 2 fF are 6 fF: not selected unless a sink doubles.
            let m = Arc::new(Mock {
                min_cap: 7.0,
                ..Mock::new(2, 1)
            });
            // Endpoints: the output ports of a timed path.
            let mut x = db.begin();
            x.add_constraints(
                "o.sdc", "default",
                parse("set_units -time ps -capacitance fF\nset_output_delay 10 -clock clk [get_ports o0]\n").cmds,
            )
            .unwrap();
            let _ = x.commit("output delay");
            let k = TimingKnobs {
                check_full: false,
                ..mode(wire)
            };
            let (mut t, mut para, _) = on_db(&db, &k, &m);
            assert_eq!(t.buffered_nets().len(), before_sel, "{wire} {start}");
            let snap = db.snapshot();
            let place = DesignPlacement::of(db.id(), &snap);
            let job = Job::new(None);
            let (net, sink) = (net_named(&db, "n1"), pin_named(&db, inst(&db, "s0"), "A"));
            let refused = t
                .evaluate(
                    &Move::Buffer {
                        net,
                        cell: cell(&db, "BUF"),
                        sinks: vec![sink],
                        at: Point { x: 10, y: 10 },
                    },
                    crate::types::Scenario(0),
                    u32::MAX,
                    &place,
                    &mut para,
                    &job,
                )
                .unwrap_err();
            assert_eq!(refused.code().as_str(), "TIM0612", "{wire}");
            let before = dump(&mut t);
            let sinks_before = t.bufnets.sink_len();
            t.evaluate(
                &Move::Resize {
                    inst: inst(&db, "s0"),
                    to: cell(&db, to),
                },
                crate::types::Scenario(0),
                u32::MAX,
                &place,
                &mut para,
                &job,
            )
            .unwrap_or_else(|d| panic!("{wire}: {d:?}"));
            assert_eq!(t.buffered_nets().len(), before_sel, "{wire}");
            assert_eq!(t.bufnets.sink_len(), sinks_before, "{wire}");
            assert!(before == dump(&mut t), "{wire}: the values changed");
            // Evaluated again, then committed: the answer of the cone is that of the commit.
            t.evaluate(
                &Move::Resize {
                    inst: inst(&db, "s0"),
                    to: cell(&db, to),
                },
                crate::types::Scenario(0),
                u32::MAX,
                &place,
                &mut para,
                &job,
            )
            .unwrap_or_else(|d| panic!("{wire}: {d:?}"));
            resize(&mut db, "s0", to);
            sync(&mut t, &db, &mut para);
            assert_eq!(t.buffered_nets().len(), after_sel, "{wire} {start}");
            let stats = t.cone_stats();
            assert_eq!((stats.evaluated, stats.disagreed), (1, 0), "{wire} {start}");
        }
    }
}

/// The table and every value are bit-identical at 1 and 16 threads.
#[test]
fn one_and_sixteen_threads_give_the_same_bits() {
    for wire in ["none", "steiner"] {
        let run = |threads: usize| {
            craft_kernel::run_at(threads, || {
                // Many tasks of the split by cost, and rows in all of them.
                let db = fan(2000);
                let m = Arc::new(Mock::new(1, 1));
                let k = TimingKnobs {
                    check_full: false,
                    ..mode(wire)
                };
                let (mut t, _, notes) = on_db(&db, &k, &m);
                assert!(t.buffered_nets().len() > 4000);
                let notes: Vec<String> = notes.iter().map(|d| d.message.clone()).collect();
                (dump(&mut t), t.buffered_nets(), notes)
            })
            .unwrap()
        };
        assert!(run(1) == run(16), "{wire}");
    }
}

/// With the model on and no net selected, the build says so: the code `TIM0443` and the number of
/// nets offered, never `TIM0421`.
#[test]
fn no_net_selected_is_a_note_with_the_nets_offered() {
    let db = fan(3);
    let m = Arc::new(Mock::new(100, 1));
    let (t, _, notes) = on_db(&db, &mode("steiner"), &m);
    assert!(t.buffered_nets().is_empty(), "no net is selected");
    assert!(
        notes.iter().all(|d| d.code().as_str() != "TIM0421"),
        "{notes:?}"
    );
    let note = notes
        .iter()
        .find(|d| d.code().as_str() == "TIM0443")
        .unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        note.message
            .starts_with("no net is selected for the buffered-net model: of 8 nets offered, none"),
        "{}",
        note.message
    );
}

/// With the model on but no net selected, values with a wire context and without one equal the
/// model off for setup: the accessor is the only change.
#[test]
fn no_net_selected_times_setup_as_the_model_off() {
    for wire in ["none", "steiner"] {
        let db = fan(3);
        let m = Arc::new(Mock::new(100, 1));
        let (mut on, _, _) = on_db(&db, &mode(wire), &m);
        let snap = db.snapshot();
        let (mut off, _) = Timer::new_placed(
            &snap,
            &DesignPlacement::of(db.id(), &snap),
            &mut Estimator::new(),
            &mode(wire),
            &wire_knobs(),
            None,
            &Job::new(None),
        )
        .unwrap();
        off.update_full(&Job::new(None)).unwrap();
        for v in ["g0/Y", "s0/A", "t2/Y"] {
            let (a, b) = (late(&mut on, v), late(&mut off, v));
            assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits), "{wire} {v}");
        }
    }
}

/// The latencies of a full timer with the buffered-net model on are those of the timer of the
/// clock network, which has no model, bit for bit: the model selects data nets, never a net of
/// the clock network, and no clock value reads a data net. On buffers and a generated
/// clock on a register output. Mutation: drop the member test of `offered`, and a clock net takes a
/// row in the full timer.
#[test]
fn the_model_leaves_the_latencies_of_the_clock_network_timer() {
    let m = Arc::new(Mock::new(1, 3));
    let k = TimingKnobs {
        clocks: "propagated".to_owned(),
        ..mode("steiner")
    };
    let mut generated = design_db_in(
        gain_libs(),
        &[
            (
                "u_g",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_gc")],
            ),
            ("u_f", "DFF", &[("CK", "n_gc"), ("D", "n_d2"), ("Q", "n_o")]),
            ("u_i", "INV", &[("A", "n_gc"), ("Y", "n_d2")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    place_all(&mut generated);
    let gen_sdc = format!(
        "{HEAD}create_generated_clock -name g -source [get_pins u_g/CK] -divide_by 2 \
         [get_pins u_g/Q]\n"
    );
    let job = Job::new(None);
    for (name, mut db, sdc, selected) in [
        ("mixed", mixed_design(), format!("{HEAD}{SDC}"), "n_o2"),
        ("generated", generated, gen_sdc, "n_o"),
    ] {
        let mut x = db.begin();
        x.add_constraints("t.sdc", "default", parse(&sdc).cmds)
            .unwrap();
        let _ = x.commit("sdc");
        let snap = db.snapshot();
        let (mut full, _) =
            Timer::new_buffered(&snap, &k, &wire_knobs(), Some(&buffered(&m)), &job)
                .unwrap_or_else(|d| panic!("{name}: {d:?}"));
        let names: Vec<String> = full
            .buffered_nets()
            .iter()
            .map(|&n| full.net_name(n))
            .collect();
        assert!(names.iter().any(|x| x == selected), "{name}: {names:?}");
        let with_model = full.clock_latency(crate::types::Scenario(0), &job).unwrap();
        assert!(!with_model.is_empty(), "{name}");
        let (mut only, _) =
            crate::skew::ClockNetworkTimer::new(&snap, &k, &wire_knobs(), &job).unwrap();
        assert_eq!(
            format!(
                "{:?}",
                only.latency(crate::types::Scenario(0), &job).unwrap()
            ),
            format!("{with_model:?}"),
            "{name}"
        );
    }
}

/// With `timing.wire = none` and the buffered-net model, a move that touches a net with a
/// stored network is timed as the edit leaves it: without the network, so the net is offered
/// to the model again. The answer is that of the same move on a design that never had the
/// network, and the timer is as before afterwards.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one scenario: the plain run, the stored run and the checks"
)]
fn a_move_of_a_net_with_a_stored_network_is_timed_without_it_under_the_buffered_model() {
    use craft_db::{RcNet, RcNode};
    let constrain = |db: &mut Db| {
        let mut x = db.begin();
        x.add_constraints(
            "o.sdc", "default",
            parse("set_units -time ps -capacitance fF\nset_output_delay 10 -clock clk [get_ports o0]\n").cmds,
        )
        .unwrap();
        let _ = x.commit("output delay");
    };
    let k = TimingKnobs {
        check_full: false,
        ..mode("none")
    };
    // Three sinks of 2 fF are 6 fF: selected only after a sink doubles.
    let m = Arc::new(Mock {
        min_cap: 7.0,
        ..Mock::new(2, 1)
    });
    let mv = |db: &Db| Move::Resize {
        inst: inst(db, "s0"),
        to: cell(db, "INV2"),
    };
    // The same move on a design with no network.
    let plain = {
        let mut db = fan(3);
        constrain(&mut db);
        let (mut t, mut para, _) = on_db(&db, &k, &m);
        assert!(t.buffered_nets().is_empty(), "no net is selected");
        let snap = db.snapshot();
        let place = DesignPlacement::of(db.id(), &snap);
        let d = t
            .evaluate(
                &mv(&db),
                crate::types::Scenario(0),
                u32::MAX,
                &place,
                &mut para,
                &Job::new(None),
            )
            .unwrap_or_else(|d| panic!("{d:?}"));
        let [(v, change)] = d.endpoints[..] else {
            panic!("{d:?}");
        };
        let at = t.slack(v, SC, El::Late).unwrap().unwrap();
        (v, [at[0] + change[0], at[1] + change[1]])
    };
    let mut db = fan(3);
    constrain(&mut db);
    let (net, pins, rc_corner) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let net = net_named(&db, "n1");
        (
            net,
            d.net_pins().row(net.index()).to_vec(),
            d.corners[0].rc.clone(),
        )
    };
    let rc = RcNet {
        nodes: pins
            .iter()
            .enumerate()
            .map(|(i, &p)| RcNode {
                pin: Some(p),
                at: craft_core::geom::Point {
                    x: i32::try_from(i).unwrap(),
                    y: 0,
                },
                layer: None,
            })
            .collect(),
        res: vec![(0, 1, 1.0), (0, 2, 1.0), (0, 3, 1.0)],
        gnd: vec![0.5; 4],
        couple: Vec::new(),
    };
    let mut x = db.begin();
    x.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
    let _ = x.commit("extract");
    let (mut t, mut para, _) = on_db(&db, &k, &m);
    assert!(t.buffered_nets().is_empty(), "the network wins");
    let before = dump(&mut t);
    let snap = db.snapshot();
    let place = DesignPlacement::of(db.id(), &snap);
    let d = t
        .evaluate(
            &mv(&db),
            crate::types::Scenario(0),
            u32::MAX,
            &place,
            &mut para,
            &Job::new(None),
        )
        .unwrap_or_else(|d| panic!("{d:?}"));
    // The slack after the move: the slack before and the change.
    let (v, after) = &plain;
    let [(w, change)] = d.endpoints[..] else {
        panic!("{d:?}");
    };
    assert_eq!(w, *v);
    let at = t.slack(w, SC, El::Late).unwrap().unwrap();
    assert_eq!(
        [at[0] + change[0], at[1] + change[1]],
        *after,
        "the scratch rows have no stored network"
    );
    assert!(t.buffered_nets().is_empty(), "no net is selected");
    assert!(before == dump(&mut t), "the values changed");
}
