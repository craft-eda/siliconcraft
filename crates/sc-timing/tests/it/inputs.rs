//! The inputs the timer feeds the delay calculation (needs `SC_SKY130_HD`). Each test builds a
//! small design on sky130 cells, or on a hand library of a macro and a non-unate cell built from
//! Liberty and LEF text, and checks that the timer gives the shared calculator
//! (`calc(DelayMode::Correlate)`) the inputs worked out here: the loads, input slews, arrivals
//! and edges.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test code: t is a timer, p a packed library; um to DBU and shares of counts"
)]

use crate::Committed;
use crate::common;

use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::InstId;
use craft_db::library::{ArcKind, Sense};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::delay::{ArcRec, DelayMode, PackedLib, calc, out_edges};
use sc_timing::{El, PathFilter, Rf, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

const SC: Scenario = Scenario(0);

/// The full name of a sky130 high-density cell.
fn hd(name: &str) -> String {
    format!("sky130_fd_sc_hd__{name}")
}

// ---------------------------------------------------------------------------------------------
// Designs
// ---------------------------------------------------------------------------------------------

/// An instance of a [`Spec`]: name, cell, `(pin, net)` pairs, location in um.
type SpecInst = (String, String, Vec<(String, String)>, (f64, f64));

/// A design: instances and ports with their nets and locations in um.
#[derive(Default)]
struct Spec {
    insts: Vec<SpecInst>,
    /// Name, direction, net, location.
    ports: Vec<(String, PortDir, String, (f64, f64))>,
}

impl Spec {
    fn inst(&mut self, name: &str, cell: &str, pins: &[(&str, &str)], at: (f64, f64)) {
        self.insts.push((
            name.to_owned(),
            cell.to_owned(),
            pins.iter()
                .map(|(p, n)| ((*p).to_owned(), (*n).to_owned()))
                .collect(),
            at,
        ));
    }

    fn port(&mut self, name: &str, dir: PortDir, net: &str, at: (f64, f64)) {
        self.ports.push((name.to_owned(), dir, net.to_owned(), at));
    }

    /// The design in a database of the library set `libs`, with the constraints `sdc`. Every
    /// instance and I/O pin is placed.
    fn db(&self, libs: &LibSet, sdc: &str) -> Db {
        self.db_ids(libs, sdc).0
    }

    /// [`Spec::db`] and the IDs of the instances, in order.
    fn db_ids(&self, libs: &LibSet, sdc: &str) -> (Db, Vec<InstId>) {
        let dbu = f64::from(libs.libs[0].library.dbu_per_micron);
        let pt = |(x, y): (f64, f64)| Point {
            x: (x * dbu).round() as i32,
            y: (y * dbu).round() as i32,
        };
        let mut db = Db::new();
        let mut ids = Vec::new();
        let mut t = db.begin();
        t.set_libs(libs.clone()).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let mut nets = std::collections::BTreeMap::new();
        let mut net = |t: &mut craft_db::Txn<'_>, n: &str| {
            *nets
                .entry(n.to_owned())
                .or_insert_with(|| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
        };
        for (name, dir, n, at) in &self.ports {
            let id = net(&mut t, n);
            let p = t.add_port(top, name, None, *dir).unwrap();
            t.connect_port(p, Some(id)).unwrap();
            let pin = t.add_io_pin(p).unwrap();
            t.set_io_pin_shape(
                pin,
                None,
                Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
            )
            .unwrap();
            t.place_io_pin(pin, pt(*at), Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        for (name, cell, pins, at) in &self.insts {
            let id = libs.cell(cell).unwrap_or_else(|| panic!("no cell {cell}"));
            let inst = t
                .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(id))
                .unwrap();
            for (p, n) in pins {
                let nid = net(&mut t, n);
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(nid)).unwrap();
            }
            t.place(inst, pt(*at), Orient::N, PlaceStatus::Placed)
                .unwrap();
            ids.push(inst);
        }
        t.add_constraints("t.sdc", "default", common::sdc(sdc, "t.sdc"))
            .unwrap();
        let _ = t.commit("design");
        (db, ids)
    }
}

/// The knobs of mode `mode` with the wire model `wire`.
fn knobs(mode: &str, wire: &str) -> TimingKnobs {
    TimingKnobs {
        delay_calc: mode.to_owned(),
        wire: wire.to_owned(),
        paths_per_endpoint: 2,
        ..TimingKnobs::default()
    }
}

fn timer(db: &Db, k: &TimingKnobs) -> Timer {
    timer_layers(db, k, &[])
}

/// [`timer`] with the unit RC of the routing layers `range` (`wire.signal_layer_range`).
fn timer_layers(db: &Db, k: &TimingKnobs, range: &[&str]) -> Timer {
    let w = WireKnobs {
        signal_layer_range: range.iter().map(|s| (*s).to_owned()).collect(),
        ..WireKnobs::default()
    };
    let (mut t, _) = crate::from_db(db, k, &w, &Job::new(None)).unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&Job::new(None)).unwrap();
    t
}

fn vertex(t: &Timer, name: &str) -> VertexId {
    t.vertex(name).unwrap_or_else(|| panic!("no pin {name}"))
}

/// The late arrival of the only tag at pin `name`, by edge.
fn late(t: &mut Timer, name: &str) -> [f64; 2] {
    let v = vertex(t, name);
    let a = t.arrival(v, SC).unwrap();
    assert_eq!(a.len(), 1, "{name}: {a:?}");
    a[0].1[El::Late.idx()]
}

/// The late slew at pin `name`, by edge.
fn slew(t: &mut Timer, name: &str) -> [f64; 2] {
    let v = vertex(t, name);
    t.slew(v, SC).unwrap()[El::Late.idx()]
}

/// The arcs of cell `cell` from pin `from` to pin `to`, in library order.
fn arcs<'a>(p: &'a PackedLib, libs: &LibSet, cell: &str, from: &str, to: &str) -> Vec<&'a ArcRec> {
    let id = libs.cell(cell).unwrap();
    let pins = p.pins_of(id);
    let ix = |n: &str| u16::try_from(pins.iter().position(|x| x.name == n).unwrap()).unwrap();
    let (f, o) = (ix(from), ix(to));
    let v: Vec<_> = p
        .arcs_of(id)
        .iter()
        .filter(|a| a.from_pin == f && a.to_pin == o)
        .collect();
    assert!(!v.is_empty(), "{cell} has no arc {from} -> {to}");
    v
}

/// The input capacitance of pin `pin` of `cell` for edge `rf`.
fn cap(p: &PackedLib, libs: &LibSet, cell: &str, pin: &str, rf: Rf) -> f64 {
    let id = libs.cell(cell).unwrap();
    let i = p.pins_of(id).iter().position(|x| x.name == pin).unwrap();
    p.pin_cap_ff(id, u16::try_from(i).unwrap(), rf)
}

/// The late arrival and slew at the output of `arcs` by output edge, from the shared calculator
/// of `mode` with inputs worked out here: for each output edge the largest input arrival plus
/// delay over the arcs and the input edges that cause it, and the largest slew, with the loads
/// `load` by output edge.
fn by_hand(
    p: &PackedLib,
    arcs: &[&ArcRec],
    at: [f64; 2],
    slew: [f64; 2],
    load: [f64; 2],
    mode: DelayMode,
) -> ([f64; 2], [f64; 2]) {
    let mut a = [f64::NEG_INFINITY; 2];
    let mut s = [f64::NEG_INFINITY; 2];
    for rec in arcs {
        for in_rf in Rf::ALL {
            for &out in out_edges(rec.sense, in_rf) {
                let r = calc(mode)
                    .arc(p, rec, slew[in_rf.idx()], load[out.idx()], out)
                    .unwrap();
                a[out.idx()] = a[out.idx()].max(at[in_rf.idx()] + r.delay);
                s[out.idx()] = s[out.idx()].max(r.slew);
            }
        }
    }
    (a, s)
}

fn assert_bits(got: [f64; 2], want: [f64; 2], what: &str) {
    assert!(
        got[0].to_bits() == want[0].to_bits() && got[1].to_bits() == want[1].to_bits(),
        "{what}: {got:?} against {want:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// The hand library: a macro and a non-unate cell, from Liberty and LEF text
// ---------------------------------------------------------------------------------------------

const SLEW_NS: [f64; 4] = [0.01, 0.05, 0.2, 0.6];
const LOAD_PF: [f64; 4] = [0.0005, 0.005, 0.02, 0.08];
const CON_NS: [f64; 3] = [0.01, 0.2, 0.6];

/// The values of a table over two axes, in the Liberty `values` form.
fn values(a1: &[f64], a2: &[f64], f: impl Fn(f64, f64) -> f64) -> String {
    a1.iter()
        .map(|&x| {
            let row: Vec<String> = a2.iter().map(|&y| format!("{:.6}", f(x, y))).collect();
            format!("\"{}\"", row.join(", "))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A delay arc in Liberty with linear tables `d = d0 + ds*s + dc*c` and `t = t0 + ts*s + tc*c`
/// (ns, pF) for the rising output; the falling output has 0.8 times the delay and 0.9 times
/// the transition.
fn delay_group(related: &str, kind: &str, sense: &str, d: [f64; 3], tr: [f64; 3]) -> String {
    let tab = |name: &str, k: [f64; 3], f: f64| {
        format!(
            "{name} (del) {{ values ({}); }}",
            values(&SLEW_NS, &LOAD_PF, |s, c| f * (k[0] + k[1] * s + k[2] * c))
        )
    };
    format!(
        "timing () {{ related_pin : \"{related}\"; timing_type : {kind}; timing_sense : {sense}; \
         {} {} {} {} }}",
        tab("cell_rise", d, 1.0),
        tab("cell_fall", d, 0.8),
        tab("rise_transition", tr, 1.0),
        tab("fall_transition", tr, 0.9),
    )
}

fn aux_liberty() -> String {
    let con = |kind: &str, k: [f64; 3]| {
        format!(
            "timing () {{ related_pin : \"CLK\"; timing_type : {kind}; \
             rise_constraint (con) {{ values ({v}); }} fall_constraint (con) {{ values ({v}); }} }}",
            v = values(&CON_NS, &CON_NS, |d, c| k[0] + k[1] * d + k[2] * c)
        )
    };
    let axis = |a: &[f64]| {
        a.iter()
            .map(|x| format!("{x}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "library (aux) {{
  delay_model : table_lookup;
  time_unit : \"1ns\";
  capacitive_load_unit (1, pf);
  input_threshold_pct_rise : 50; input_threshold_pct_fall : 50;
  output_threshold_pct_rise : 50; output_threshold_pct_fall : 50;
  slew_lower_threshold_pct_rise : 20; slew_lower_threshold_pct_fall : 20;
  slew_upper_threshold_pct_rise : 80; slew_upper_threshold_pct_fall : 80;
  slew_derate_from_library : 1;
  lu_table_template (del) {{ variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"{s}\"); index_2 (\"{l}\"); }}
  lu_table_template (con) {{ variable_1 : constrained_pin_transition; variable_2 : related_pin_transition; index_1 (\"{c}\"); index_2 (\"{c}\"); }}
  cell (nu_xor) {{
    area : 5;
    pin (A) {{ direction : input; capacitance : 0.003; rise_capacitance : 0.0035; fall_capacitance : 0.0025; }}
    pin (B) {{ direction : input; capacitance : 0.003; }}
    pin (Y) {{ direction : output; function : \"A^B\"; max_capacitance : 0.08;
      {ya} {yb} }}
  }}
  cell (ram_macro) {{
    area : 2500;
    pin (CLK) {{ direction : input; clock : true; capacitance : 0.02; }}
    pin (D) {{ direction : input; capacitance : 0.015; {setup} {hold} }}
    pin (Q) {{ direction : output; max_capacitance : 0.08; {q} }}
  }}
}}
",
        s = axis(&SLEW_NS),
        l = axis(&LOAD_PF),
        c = axis(&CON_NS),
        ya = delay_group(
            "A",
            "combinational",
            "non_unate",
            [0.03, 0.25, 4.5],
            [0.02, 0.1, 6.0]
        ),
        yb = delay_group(
            "B",
            "combinational",
            "non_unate",
            [0.035, 0.25, 4.5],
            [0.02, 0.1, 6.0]
        ),
        setup = con("setup_rising", [0.08, 0.1, 0.05]),
        hold = con("hold_rising", [0.02, 0.03, 0.0]),
        q = delay_group(
            "CLK",
            "rising_edge",
            "non_unate",
            [0.25, 0.2, 2.5],
            [0.04, 0.15, 4.0]
        ),
    )
}

const RAM_LEF: &str = "VERSION 5.8 ;
BUSBITCHARS \"[]\" ;
DIVIDERCHAR \"/\" ;
MACRO ram_macro
  CLASS BLOCK ;
  ORIGIN 0 0 ;
  SIZE 50 BY 50 ;
  PIN CLK
    DIRECTION INPUT ;
    USE CLOCK ;
    PORT
      LAYER met2 ;
        RECT 0 1 0.5 1.5 ;
    END
  END CLK
  PIN D
    DIRECTION INPUT ;
    USE SIGNAL ;
    PORT
      LAYER met2 ;
        RECT 0 5 0.5 5.5 ;
    END
  END D
  PIN Q
    DIRECTION OUTPUT ;
    USE SIGNAL ;
    PORT
      LAYER met2 ;
        RECT 49.5 1 50 1.5 ;
    END
  END Q
END ram_macro
END LIBRARY
";

const XOR_LEF: &str = "VERSION 5.8 ;
BUSBITCHARS \"[]\" ;
DIVIDERCHAR \"/\" ;
MACRO nu_xor
  CLASS CORE ;
  ORIGIN 0 0 ;
  SIZE 1.38 BY 2.72 ;
  SITE unithd ;
  PIN A
    DIRECTION INPUT ;
    USE SIGNAL ;
    PORT
      LAYER li1 ;
        RECT 0.32 1.075 0.65 1.315 ;
    END
  END A
  PIN B
    DIRECTION INPUT ;
    USE SIGNAL ;
    PORT
      LAYER li1 ;
        RECT 0.32 1.5 0.65 1.7 ;
    END
  END B
  PIN Y
    DIRECTION OUTPUT ;
    USE SIGNAL ;
    PORT
      LAYER li1 ;
        RECT 1.0 1.075 1.2 1.315 ;
    END
  END Y
END nu_xor
END LIBRARY
";

fn source(path: &str, bytes: &[u8]) -> SourceFile {
    SourceFile {
        bytes: bytes.to_vec(),
        path: path.to_owned(),
    }
}

/// The sky130 library and the hand library `aux` (`nu_xor`, `ram_macro`) in one set.
fn with_aux() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let tlef = std::fs::read(dir.join("sky130_fd_sc_hd__nom.tlef")).unwrap();
        let inputs = LibInputs {
            liberty: source("aux.lib", aux_liberty().as_bytes()),
            tech_lef: source("nom.tlef", &tlef),
            cell_lefs: vec![
                source("ram.lef", RAM_LEF.as_bytes()),
                source("xor.lef", XOR_LEF.as_bytes()),
            ],
        };
        let built = build(&inputs, "test").unwrap_or_else(|d| panic!("{d:?}"));
        let aux = LoadedLib {
            path: "aux".to_owned(),
            digest: [1; 32],
            library: Arc::new(built.library),
        };
        let mut libs = common::sky130().libs.clone();
        libs.push(aux);
        LibSet::from_libraries("tt", libs).unwrap()
    })
}

// ---------------------------------------------------------------------------------------------
// Resize sensitivity
// ---------------------------------------------------------------------------------------------

const IO_SDC: &str = "set_units -time ps -capacitance fF\n\
                      create_clock -name clk -period 4000 -waveform {0 2000}\n\
                      set_input_delay 0 -clock clk [get_ports a]\n\
                      set_input_transition 40 [get_ports a]\n\
                      set_output_delay 0 -clock clk [get_ports y]\n";

/// A flop output with a load of 12 fF, above the 7 fF where the gain unit of its clock pin
/// (1.8 fF) would make it the root of a tree with a constant delay: in gain mode the setup slack
/// at the output port is the one of the tables (`correlate`) to a tenth of a ps, an ideal clock
/// giving both the same input slew. The constant of the tree was 70 to 100 ps off.
#[test]
fn gain_mode_times_a_flop_with_a_load_above_the_tree_threshold_by_its_table() {
    let libs = common::sky130();
    let mut s = Spec::default();
    s.port("a", PortDir::Input, "a", (0.0, 0.0));
    s.port("clk", PortDir::Input, "clk", (0.0, 5.0));
    s.port("y", PortDir::Output, "y", (20.0, 0.0));
    s.inst(
        "ff",
        &hd("dfxtp_1"),
        &[("CLK", "clk"), ("D", "a"), ("Q", "y")],
        (5.0, 0.0),
    );
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 4000 -waveform {0 2000} [get_ports clk]\n\
               set_input_delay 0 -clock clk [get_ports a]\n\
               set_output_delay 0 -clock clk [get_ports y]\n\
               set_load 12 [get_ports y]\n";
    let db = s.db(libs, sdc);
    let slack_at_y = |mode: &str| {
        let mut t = timer(&db, &knobs(mode, "none"));
        let v = vertex(&t, "y");
        t.slack(v, SC, El::Late).unwrap().unwrap()
    };
    let (gain, table) = (slack_at_y("gain"), slack_at_y("correlate"));
    for rf in Rf::ALL {
        let i = rf.idx();
        assert!(
            (gain[i] - table[i]).abs() < 0.1,
            "{rf:?}: gain {gain:?} against the tables {table:?}"
        );
    }
}

/// A buffer `u0` (`buf_4`) drives the input of `u1`, which drives the output port `y` with 8 fF. Resizing
/// `u1` from `inv_1` to `inv_2` and `inv_4` in place: each size gives the delay its own arc
/// gives at its own load, `u1` gets faster (the gain falls) and `u0` slower (its load,
/// the input capacitance of `u1` for the edge, grows).
/// A buffer `u0` (`buf_4`) drives the input of `u1`, which drives the output port `y` with 8 fF. Resizing
/// `u1` from `inv_1` to `inv_2` and `inv_4` in place: each size gives the delay its own arc
/// gives at its own load, `u1` gets faster (the gain falls) and `u0` slower (its load,
/// the input capacitance of `u1` for the edge, grows).
#[test]
fn a_resize_changes_the_delay_of_the_cell_and_the_load_of_its_driver() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let mut s = Spec::default();
    s.port("a", PortDir::Input, "a", (0.0, 0.0));
    s.port("y", PortDir::Output, "y", (20.0, 0.0));
    s.inst("u0", &hd("buf_4"), &[("A", "a"), ("X", "n1")], (5.0, 0.0));
    s.inst("u1", &hd("inv_1"), &[("A", "n1"), ("Y", "y")], (10.0, 0.0));
    let sdc = format!("{IO_SDC}set_load 8 [get_ports y]\n");
    let (mut db, ids) = s.db_ids(libs, &sdc);
    let k = knobs("correlate", "none");
    let mut t = timer(&db, &k);
    let buf = arcs(&p, libs, &hd("buf_4"), "A", "X");
    let mut prev: Option<([f64; 2], [f64; 2])> = None;
    for size in ["inv_1", "inv_2", "inv_4"] {
        let cell = hd(size);
        if size != "inv_1" {
            let mut txn = db.begin();
            txn.set_master(ids[1], MasterRef::LibCell(libs.cell(&cell).unwrap()))
                .unwrap();
            let _ = txn.commit("resize");
            t.sync_db(&db, &Job::new(None)).unwrap();
        }
        // The input port: arrival 0 and the input transition on both edges.
        assert_bits(late(&mut t, "a"), [0.0, 0.0], "a");
        let load_n1 = Rf::ALL.map(|rf| cap(&p, libs, &cell, "A", rf));
        let (x, xs) = by_hand(&p, &buf, [0.0; 2], [40.0; 2], load_n1, DelayMode::Correlate);
        assert_bits(late(&mut t, "u0/X"), x, &format!("{size}: u0/X"));
        assert_bits(slew(&mut t, "u0/X"), xs, &format!("{size}: u0/X slew"));
        let inv = arcs(&p, libs, &cell, "A", "Y");
        let (y, _) = by_hand(&p, &inv, x, xs, [8.0; 2], DelayMode::Correlate);
        assert_bits(late(&mut t, "u1/Y"), y, &format!("{size}: u1/Y"));
        let d_u0 = x;
        let d_u1 = [y[0] - x[1], y[1] - x[0]];
        if let Some((p0, p1)) = prev {
            for rf in Rf::ALL {
                let i = rf.idx();
                assert!(
                    d_u0[i] > p0[i],
                    "{size} {rf:?}: u0 not slower {d_u0:?} {p0:?}"
                );
                assert!(
                    d_u1[i] < p1[i],
                    "{size} {rf:?}: u1 not faster {d_u1:?} {p1:?}"
                );
            }
        }
        prev = Some((d_u0, d_u1));
    }
}

// ---------------------------------------------------------------------------------------------
// Slew at the sinks of long nets
// ---------------------------------------------------------------------------------------------

/// `u0` (`buf_2`) drives `u1` (`inv_1`) at a distance `len` um on a Steiner wire. The slew at
/// the sink grows with the length, and so does the part the wire adds to the driver slew (from
/// 1 mm on with the Ceff model, whose sink ramp keeps the driver slew while the Elmore delay is
/// small against it: at 100 um it is the driver slew bit for bit). On a resistive layer the
/// Ceff sink slew rises well above the driver slew at 300 um. Without wires the sink has the
/// driver slew.
#[test]
fn the_slew_at_the_sink_of_a_long_net_degrades_with_the_wire() {
    let libs = common::sky130();
    // With `vertical` the net runs along y, on the vertical layers.
    let run_on = |len: f64, wire: &str, layers: &[&str], vertical: bool| {
        let at = |d: f64| if vertical { (5.0, d) } else { (d, 0.0) };
        let mut s = Spec::default();
        s.port("a", PortDir::Input, "a", (0.0, 0.0));
        s.port("y", PortDir::Output, "y", at(len + 20.0));
        s.inst("u0", &hd("buf_2"), &[("A", "a"), ("X", "n1")], (5.0, 0.0));
        s.inst(
            "u1",
            &hd("inv_1"),
            &[("A", "n1"), ("Y", "y")],
            at(len + 5.0),
        );
        let sdc = format!("{IO_SDC}set_load 2 [get_ports y]\n");
        let db = s.db(libs, &sdc);
        let mut t = timer_layers(&db, &knobs("correlate", wire), layers);
        let drv = slew(&mut t, "u0/X");
        let sink = slew(&mut t, "u1/A");
        (drv, sink)
    };
    let run = |len: f64, wire: &str| run_on(len, wire, &[], false);
    {
        let (mut prev, mut prev_gap) = ([0.0; 2], [0.0; 2]);
        for len in [10.0, 100.0, 300.0, 1000.0, 3000.0] {
            let (drv, sink) = run(len, "steiner");
            for rf in Rf::ALL {
                let i = rf.idx();
                assert!(
                    sink[i].is_finite() && sink[i] >= drv[i],
                    "{len} um {rf:?}: sink {sink:?} driver {drv:?}"
                );
                assert!(
                    sink[i] > prev[i],
                    "{len} um {rf:?}: sink slew {} not above {}",
                    sink[i],
                    prev[i]
                );
                // The part the wire adds to the driver slew never shrinks with the length; on
                // nets of 1 mm and more it is there and grows (the Ceff sink model adds it once
                // the Elmore delay is a sizeable part of the driver ramp).
                let gap = sink[i] - drv[i];
                assert!(gap >= prev_gap[i], "{len} um {rf:?}: {sink:?} {drv:?}");
                if len >= 1000.0 {
                    assert!(gap > prev_gap[i], "{len} um {rf:?}: {sink:?} {drv:?}");
                }
                prev_gap[i] = gap;
            }
            prev = sink;
        }
    }
    // On a short net the Ceff sink slew is the driver slew to a tenth of a ps (the table of the
    // kit gives a 100 um net 0.2 fF per um, and the path has the via stacks at both pins): the
    // Elmore delay is small against it.
    let (drv, sink) = run(100.0, "steiner");
    for rf in Rf::ALL {
        let i = rf.idx();
        assert!(
            sink[i] >= drv[i] && sink[i] - drv[i] < 0.1,
            "ceff, 100 um: {sink:?} {drv:?}"
        );
    }
    // A vertical net of 300 um on the lowest two routing layers (`wire.signal_layer_range`
    // from li1 to met1): its vertical layer is the local interconnect, far more resistive than the mean of all
    // layers, so the Elmore delay is a sizeable part of the driver ramp and the Ceff sink slew
    // is well above the driver slew.
    let (drv, sink) = run_on(300.0, "steiner", &["li1", "met1"], true);
    for rf in Rf::ALL {
        let i = rf.idx();
        assert!(
            sink[i] > drv[i] + 20.0,
            "ceff, 300 um of li1, {rf:?}: {sink:?} {drv:?}"
        );
    }
    // Without wires the sink sees the driver slew.
    let (drv, sink) = run(3000.0, "none");
    assert_bits(sink, drv, "no wire");
}

// ---------------------------------------------------------------------------------------------
// Ports, macro pins and very high fanout
// ---------------------------------------------------------------------------------------------

/// Every pin off the ideal clock network has a data arrival, and its arrivals and slews are
/// finite for both analysis kinds and both edges: the data paths of these designs reach every
/// such pin with both edges, so a NaN (a value not computed) is a failure. Every endpoint
/// slack is finite.
fn all_finite(t: &mut Timer) {
    // The live vertices: the spare slots of the graph hold no pin.
    for v in t.graph().canonical().into_iter().map(VertexId) {
        if t.clock_net().is_member(v) {
            continue;
        }
        let a = t.arrival(v, SC).unwrap();
        assert!(!a.is_empty(), "{}: no arrival", t.name(v));
        for (_, a) in a {
            assert!(
                a.iter().flatten().all(|x| x.is_finite()),
                "{}: arrival {a:?}",
                t.name(v)
            );
        }
        let s = t.slew(v, SC).unwrap();
        assert!(
            s.iter().flatten().all(|x| x.is_finite()),
            "{}: slew {s:?}",
            t.name(v)
        );
    }
    let eps: Vec<_> = t.endpoints().iter().map(|e| e.vertex).collect();
    for v in eps {
        if let Some(s) = t.slack(v, SC, El::Late).unwrap() {
            assert!(
                s.iter().all(|x| x.is_finite()),
                "{}: slack {s:?}",
                t.name(v)
            );
        }
    }
}

/// A macro with a clock-to-output arc and setup and hold checks, built from Liberty and LEF:
/// its arc has a fit of its own; the output arrival is the fit at the load of the next cell;
/// its data pin, a large load for the `buf_1` that drives it, gets a finite arrival and a
/// finite setup slack; on a placed design with wires as well.
#[test]
fn macro_pins_give_finite_values() {
    let libs = with_aux();
    let (p, _) = PackedLib::build(libs).unwrap();
    let q = arcs(&p, libs, "ram_macro", "CLK", "Q");
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].kind, ArcKind::RisingEdge);
    assert!(p.fit_of(q[0]).is_some(), "the macro arc has a fit");
    assert_eq!(q[0].from_cap_ff, 20.0);
    let design = |drv: &str| {
        let mut s = Spec::default();
        s.port("clk", PortDir::Input, "clk", (0.0, 0.0));
        s.port("d", PortDir::Input, "d", (0.0, 40.0));
        s.port("y", PortDir::Output, "y", (200.0, 0.0));
        s.inst("u0", &hd(drv), &[("A", "d"), ("X", "n_d")], (10.0, 40.0));
        s.inst(
            "ram",
            "ram_macro",
            &[("CLK", "clk"), ("D", "n_d"), ("Q", "n_q")],
            (50.0, 0.0),
        );
        s.inst(
            "u1",
            &hd("inv_1"),
            &[("A", "n_q"), ("Y", "y")],
            (150.0, 0.0),
        );
        let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 4000 -waveform {0 2000} [get_ports clk]\n\
               set_input_delay 100 -clock clk [get_ports d]\n\
               set_input_transition 40 [get_ports d]\n\
               set_output_delay 100 -clock clk [get_ports y]\n\
               set_load 4 [get_ports y]\n";
        s.db(libs, sdc)
    };
    let db = design("buf_1");
    for wire in ["none", "steiner"] {
        let mut t = timer(&db, &knobs("correlate", wire));
        all_finite(&mut t);
        let qa = late(&mut t, "ram/Q");
        let ya = late(&mut t, "u1/Y");
        assert!(
            qa.iter().chain(&ya).all(|x| x.is_finite() && *x > 0.0),
            "{qa:?} {ya:?}"
        );
        if wire == "none" {
            // The ideal clock reaches the macro with slew 0 at time 0; both output edges come
            // from the rising clock (a non-unate edge arc), each at the load of its edge.
            let load = Rf::ALL.map(|rf| cap(&p, libs, &hd("inv_1"), "A", rf));
            let (want, _) = by_hand(
                &p,
                &q,
                [0.0, f64::NAN],
                [0.0; 2],
                load,
                DelayMode::Correlate,
            );
            assert_bits(qa, want, "ram/Q");
        }
        let v = vertex(&t, "ram/D");
        let s = t.slack(v, SC, El::Late).unwrap().unwrap();
        assert!(s.iter().all(|x| x.is_finite()), "{wire}: {s:?}");
        let s = t.slack(v, SC, El::Early).unwrap().unwrap();
        assert!(s.iter().all(|x| x.is_finite()), "{wire}: {s:?}");
    }
}

/// A `buf_4` driving 1200 `inv_1` inputs on a grid of 40 by 30 at 5 um, and an input port with
/// a driving cell driving 1000 more: every arrival and slew is finite, every sink slew is at
/// least the driver slew and the driver delay is positive. With wires and without.
#[test]
fn a_net_of_1200_sinks_gives_finite_values() {
    let libs = common::sky130();
    let mut s = Spec::default();
    s.port("a", PortDir::Input, "a", (0.0, 0.0));
    s.port("b", PortDir::Input, "b", (0.0, 300.0));
    s.port("y", PortDir::Output, "big", (300.0, 0.0));
    s.inst("drv", &hd("buf_4"), &[("A", "a"), ("X", "big")], (2.0, 2.0));
    for i in 0..1200_u32 {
        let (x, y) = (
            f64::from(i % 40) * 5.0 + 10.0,
            f64::from(i / 40) * 5.0 + 10.0,
        );
        s.inst(&format!("s{i}"), &hd("inv_1"), &[("A", "big")], (x, y));
    }
    for i in 0..1000_u32 {
        let (x, y) = (
            f64::from(i % 40) * 5.0 + 10.0,
            f64::from(i / 40) * 5.0 + 200.0,
        );
        s.inst(&format!("r{i}"), &hd("inv_1"), &[("A", "b")], (x, y));
    }
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 40000 -waveform {0 20000}\n\
               set_input_delay 0 -clock clk [get_ports {a b}]\n\
               set_input_transition 40 [get_ports a]\n\
               set_driving_cell -lib_cell sky130_fd_sc_hd__buf_4 -input_transition_rise 40 \
               -input_transition_fall 40 [get_ports b]\n\
               set_output_delay 0 -clock clk [get_ports y]\n\
               set_load 1 [get_ports y]\n";
    let db = s.db(libs, sdc);
    for wire in ["none", "steiner"] {
        let mut t = timer(&db, &knobs("correlate", wire));
        all_finite(&mut t);
        let d = late(&mut t, "drv/X");
        let ds = slew(&mut t, "drv/X");
        for rf in Rf::ALL {
            let i = rf.idx();
            assert!(d[i] > 0.0, "{wire} {rf:?}: {d:?}");
            assert!(ds[i] > 0.0, "{wire}: {ds:?}");
        }
        for i in 0..1200 {
            let sink = slew(&mut t, &format!("s{i}/A"));
            let at = late(&mut t, &format!("s{i}/A"));
            for rf in Rf::ALL {
                let j = rf.idx();
                assert!(sink[j].is_finite() && sink[j] >= ds[j], "{wire}: {sink:?}");
                assert!(at[j].is_finite() && at[j] >= d[j], "{wire}: {at:?}");
            }
        }
        let rs = slew(&mut t, "b");
        for i in 0..1000 {
            let at = late(&mut t, &format!("r{i}/A"));
            assert!(at.iter().all(|x| x.is_finite() && *x > 0.0), "{at:?}");
            let sink = slew(&mut t, &format!("r{i}/A"));
            for rf in Rf::ALL {
                let j = rf.idx();
                assert!(sink[j].is_finite() && sink[j] >= rs[j], "{wire}: {sink:?}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Wire capacitance in the load
// ---------------------------------------------------------------------------------------------

/// `u0` (`buf_1`) drives two `inv_1` inputs, near (5 um) or far (60 um). Before placement the
/// two give the same load and delay: the sink count and pins are the same. Once placed the
/// load is the pins plus the wire, the far net has the larger load, and the driver delay is
/// the fit at that load.
#[test]
fn the_load_includes_the_wire_capacitance_once_placed() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let design = |dist: f64| {
        let mut s = Spec::default();
        s.port("a", PortDir::Input, "a", (0.0, 0.0));
        s.port("y1", PortDir::Output, "y1", (dist + 20.0, 0.0));
        s.port("y2", PortDir::Output, "y2", (dist + 20.0, 5.0));
        s.inst("u0", &hd("buf_1"), &[("A", "a"), ("X", "n1")], (2.0, 0.0));
        s.inst(
            "u1",
            &hd("inv_1"),
            &[("A", "n1"), ("Y", "y1")],
            (2.0 + dist, 0.0),
        );
        s.inst(
            "u2",
            &hd("inv_1"),
            &[("A", "n1"), ("Y", "y2")],
            (2.0 + dist, 5.0),
        );
        let sdc = IO_SDC.replace("get_ports y]", "get_ports {y1 y2}]");
        s.db(libs, &format!("{sdc}set_load 2 [get_ports {{y1 y2}}]\n"))
    };
    // The load on the driver for edge `rf`, from the path through `u1`.
    let path_cap = |t: &mut Timer, rf: Rf| {
        let ep = vertex(t, "y1");
        let f = PathFilter {
            clock: None,
            endpoint: Some(ep),
            through: None,
            tag: None,
            el: El::Late,
        };
        let paths = t.critical_paths(sc_timing::Scenario(0), 2, &f).unwrap();
        let path = paths
            .iter()
            .find(|p| p.points.iter().any(|x| x.name == "u0/X" && x.rf == rf))
            .unwrap();
        path.points
            .iter()
            .find(|x| x.name == "u0/X")
            .unwrap()
            .cap
            .unwrap()
    };
    let pins = Rf::ALL.map(|rf| 2.0 * cap(&p, libs, &hd("inv_1"), "A", rf));
    let mut none = Vec::new();
    let mut placed = Vec::new();
    for dist in [5.0, 60.0] {
        let db = design(dist);
        let mut t = timer(&db, &knobs("correlate", "none"));
        let loads = Rf::ALL.map(|rf| path_cap(&mut t, rf));
        assert_bits(loads, pins, "no wire: the pins only");
        none.push(late(&mut t, "u0/X"));
        let mut t = timer(&db, &knobs("correlate", "steiner"));
        let loads = Rf::ALL.map(|rf| path_cap(&mut t, rf));
        for rf in Rf::ALL {
            assert!(
                loads[rf.idx()] > pins[rf.idx()],
                "{dist}: {loads:?} {pins:?}"
            );
        }
        placed.push((loads, late(&mut t, "u0/X")));
        // With the Ceff model the wire adds load too.
        let x = late(&mut t, "u0/X");
        assert!(x[0] > none[0][0] && x[1] > none[0][1], "{dist}: {x:?}");
    }
    assert_bits(
        none[1],
        none[0],
        "before placement the distance changes nothing",
    );
    for rf in Rf::ALL {
        let i = rf.idx();
        assert!(placed[1].0[i] > placed[0].0[i], "{placed:?}");
        assert!(placed[1].1[i] > placed[0].1[i], "{placed:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// Non-unate arcs and the related-pin capacitance
// ---------------------------------------------------------------------------------------------

/// A non-unate combinational arc (`nu_xor`, `A^B`) drives two `xor2_1` inputs, whose rise and
/// fall capacitances differ. Each input edge gives both output edges; each output edge sees
/// the capacitance of the sinks for its own edge; the gain divides by the plain capacitance of
/// the `from` pin, not its rise or fall capacitance. The
/// clock-to-output arc of `dfxtp_1` (both output edges from the rising clock) follows the same
/// rule.
#[test]
fn non_unate_arcs_and_the_edge_capacitance_of_the_sinks() {
    let libs = with_aux();
    let (p, _) = PackedLib::build(libs).unwrap();
    let nu = arcs(&p, libs, "nu_xor", "A", "Y");
    assert_eq!(nu.len(), 1);
    assert_eq!(nu[0].sense, Sense::Non);
    // The plain capacitance of `A` (3 fF), not its rise (3.5) or fall (2.5) capacitance.
    assert_eq!(nu[0].from_cap_ff, 3.0);
    assert_eq!(cap(&p, libs, "nu_xor", "A", Rf::Rise), 3.5);
    assert_eq!(cap(&p, libs, "nu_xor", "A", Rf::Fall), 2.5);
    let x2 = hd("xor2_1");
    let sink = Rf::ALL.map(|rf| cap(&p, libs, &x2, "A", rf));
    assert_ne!(sink[0], sink[1], "the sinks have edge capacitances");
    let load = sink.map(|c| 2.0 * c);

    let mut s = Spec::default();
    for port in ["a", "b", "clk"] {
        s.port(port, PortDir::Input, port, (0.0, 0.0));
    }
    s.inst(
        "u0",
        "nu_xor",
        &[("A", "a"), ("B", "b"), ("Y", "n1")],
        (5.0, 0.0),
    );
    s.inst(
        "ff",
        &hd("dfxtp_1"),
        &[("CLK", "clk"), ("D", "b"), ("Q", "n2")],
        (5.0, 20.0),
    );
    for i in 0..2 {
        s.inst(
            &format!("x{i}"),
            &x2,
            &[("A", "n1"), ("B", "n2"), ("X", &format!("o{i}"))],
            (10.0, f64::from(i) * 5.0),
        );
        s.port(
            &format!("o{i}"),
            PortDir::Output,
            &format!("o{i}"),
            (20.0, 0.0),
        );
    }
    // A rising input at 100 ps and a falling one at 400 ps with different slews; `b` well
    // before, so `a` sets the output.
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 4000 -waveform {0 2000} [get_ports clk]\n\
               set_input_delay -rise 100 -clock clk [get_ports a]\n\
               set_input_delay -fall 400 -clock clk [get_ports a]\n\
               set_input_delay -1000 -clock clk [get_ports b]\n\
               set_input_transition -rise 30 [get_ports {a b}]\n\
               set_input_transition -fall 90 [get_ports {a b}]\n\
               set_output_delay 0 -clock clk [get_ports o*]\n";
    let db = s.db(libs, sdc);
    let mut t = timer(&db, &knobs("correlate", "none"));
    let a = late(&mut t, "a");
    assert_bits(a, [100.0, 400.0], "a");
    let (want, want_s) = by_hand(&p, &nu, a, [30.0, 90.0], load, DelayMode::Correlate);
    // Both output edges come from the later input edge (the fall at 400 ps).
    let fall_only = by_hand(
        &p,
        &nu,
        [f64::NAN, 400.0],
        [30.0, 90.0],
        load,
        DelayMode::Correlate,
    );
    assert_bits(want, fall_only.0, "the fall of `a` sets both edges");
    assert_bits(late(&mut t, "u0/Y"), want, "u0/Y");
    assert_bits(slew(&mut t, "u0/Y"), want_s, "u0/Y slew");
    // The other edge's capacitance would give another value: the choice is seen.
    let swapped = by_hand(
        &p,
        &nu,
        a,
        [30.0, 90.0],
        [load[1], load[0]],
        DelayMode::Correlate,
    );
    assert!(swapped.0 != want, "{swapped:?} {want:?}");

    // The flop: the ideal clock rises at 0 with slew 0; Q rises and falls from it.
    let ck = arcs(&p, libs, &hd("dfxtp_1"), "CLK", "Q");
    assert!(ck.iter().any(|a| a.kind == ArcKind::RisingEdge));
    let ck: Vec<_> = ck
        .into_iter()
        .filter(|a| a.kind == ArcKind::RisingEdge)
        .collect();
    let qload = Rf::ALL.map(|rf| 2.0 * cap(&p, libs, &x2, "B", rf));
    let (q, _) = by_hand(
        &p,
        &ck,
        [0.0, f64::NAN],
        [0.0; 2],
        qload,
        DelayMode::Correlate,
    );
    assert!(
        q.iter().all(|x| x.is_finite()),
        "both edges from the rising clock: {q:?}"
    );
    let v = vertex(&t, "ff/Q");
    let arr = t.arrival(v, SC).unwrap();
    assert_eq!(arr.len(), 1);
    assert_bits(arr[0].1[El::Late.idx()], q, "ff/Q");
}

// ---------------------------------------------------------------------------------------------
// Rise and fall paths
// ---------------------------------------------------------------------------------------------

/// A chain of three inverters and a buffer from a port whose rising edge arrives at 100 ps with
/// a 20 ps slew and whose falling edge arrives at 400 ps with 200 ps: at every pin the rise and
/// the fall arrival and slew are those of their own edge of the input, through the inversions,
/// each from the shared fit with the inputs worked out in the test.
#[test]
fn rise_and_fall_paths_stay_separate() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let chain = ["inv_1", "inv_2", "inv_1", "buf_1"];
    let mut s = Spec::default();
    s.port("a", PortDir::Input, "a", (0.0, 0.0));
    s.port("y", PortDir::Output, "y", (50.0, 0.0));
    let net = |i: usize| {
        if i == 0 {
            "a".to_owned()
        } else if i == chain.len() {
            "y".to_owned()
        } else {
            format!("n{i}")
        }
    };
    for (i, c) in chain.iter().enumerate() {
        let out = if c.starts_with("buf") { "X" } else { "Y" };
        s.inst(
            &format!("u{i}"),
            &hd(c),
            &[("A", &net(i)), (out, &net(i + 1))],
            (5.0 * f64::from(u32::try_from(i).unwrap()) + 5.0, 0.0),
        );
    }
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 4000 -waveform {0 2000}\n\
               set_input_delay -rise 100 -clock clk [get_ports a]\n\
               set_input_delay -fall 400 -clock clk [get_ports a]\n\
               set_input_transition -rise 20 [get_ports a]\n\
               set_input_transition -fall 200 [get_ports a]\n\
               set_output_delay 0 -clock clk [get_ports y]\n\
               set_load 3 [get_ports y]\n";
    let db = s.db(libs, sdc);
    let mut t = timer(&db, &knobs("correlate", "none"));
    let (mut at, mut sl) = ([100.0, 400.0], [20.0, 200.0]);
    assert_bits(late(&mut t, "a"), at, "a");
    assert_bits(slew(&mut t, "a"), sl, "a slew");
    for (i, c) in chain.iter().enumerate() {
        let out = if c.starts_with("buf") { "X" } else { "Y" };
        let load = if i + 1 == chain.len() {
            [3.0; 2]
        } else {
            Rf::ALL.map(|rf| cap(&p, libs, &hd(chain[i + 1]), "A", rf))
        };
        let a = arcs(&p, libs, &hd(c), "A", out);
        (at, sl) = by_hand(&p, &a, at, sl, load, DelayMode::Correlate);
        let pin = format!("u{i}/{out}");
        assert_bits(late(&mut t, &pin), at, &pin);
        assert_bits(slew(&mut t, &pin), sl, &format!("{pin} slew"));
        assert_ne!(at[0], at[1], "{pin}");
    }
    // Three inversions: the output rises from the falling input (400 ps, slow) and falls from
    // the rising one.
    assert!(at[0] > at[1] + 200.0, "{at:?}");
}

// ---------------------------------------------------------------------------------------------
// Notes of the clock network timer
// ---------------------------------------------------------------------------------------------

/// The codes the update of a full timer shares with the timer of the clock network.
const CLOCK_NOTES: &[&str] = &[
    "TIM0286", "TIM0287", "TIM0405", "TIM0406", "TIM0407", "TIM0409", "TIM0410", "TIM0419",
    "TIM0420", "TIM0435", "TIM0437", "TIM0440",
];

/// Notes as code and message.
type NoteTexts = Vec<(String, String)>;

/// The notes of the update: `(full timer, clock network timer)`.
fn both_notes(db: &Db, k: &TimingKnobs) -> (NoteTexts, NoteTexts) {
    let w = WireKnobs::default();
    let job = Job::new(None);
    let (mut full, _) = crate::from_db(db, k, &w, &job).unwrap_or_else(|d| panic!("{d:?}"));
    full.update(&job).unwrap();
    let text = |d: &Diagnostic| (d.code().as_str().to_owned(), d.message.clone());
    let full: Vec<_> = full
        .notes()
        .unwrap()
        .iter()
        .filter(|d| CLOCK_NOTES.contains(&d.code().as_str()))
        .map(text)
        .collect();
    let snap = db.snapshot();
    let (mut c, _) = sc_timing::skew::ClockNetworkTimer::new(&snap, k, &w, &job).unwrap();
    c.latency(sc_timing::Scenario(0), &job).unwrap();
    (
        full,
        c.notes(sc_timing::Scenario(0))
            .unwrap()
            .iter()
            .map(text)
            .collect(),
    )
}

/// Two dividers in a row: `u_div` on the port clock drives the generated clock `div` and an
/// output port of `load` fF, and `u_ff` on `div` drives the generated clock `div2` and another
/// output port. A large `load` overloads the clock-to-output arc of `u_div` and gives
/// `u_ff` a slow clock.
fn overloaded_dividers(load: u32) -> Db {
    let libs = common::sky130();
    let mut s = Spec::default();
    s.port("clk", PortDir::Input, "clk", (0.0, 0.0));
    s.port("d", PortDir::Input, "d", (0.0, 20.0));
    s.port("o", PortDir::Output, "n_div", (60.0, 0.0));
    s.port("q", PortDir::Output, "n_div2", (60.0, 20.0));
    let ff = hd("dfxtp_1");
    for (name, ck, q, x) in [
        ("u_div", "clk", "n_div", 20.0),
        ("u_ff", "n_div", "n_div2", 40.0),
    ] {
        s.inst(name, &ff, &[("CLK", ck), ("D", "d"), ("Q", q)], (x, 0.0));
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 40000 -waveform {{0 20000}} [get_ports clk]\n\
         create_generated_clock -name div -source [get_pins u_div/CLK] -divide_by 2 \
         [get_pins u_div/Q]\n\
         create_generated_clock -name div2 -source [get_pins u_ff/CLK] -divide_by 2 \
         [get_pins u_ff/Q]\n\
         set_clock_latency 5 [get_clocks clk]\n\
         set_clock_latency -source 7 [get_clocks div]\n\
         set_input_transition 100 [get_ports {{clk d}}]\n\
         set_input_delay 0 -clock clk [get_ports d]\n\
         set_output_delay 0 -clock clk [get_ports {{o q}}]\n\
         set_load {load} [get_ports o]\n\
         set_load 2 [get_ports q]\n"
    );
    s.db(libs, &sdc)
}

/// The notes of the update of the timer of the clock network are those of a full timer, code and
/// message, on designs whose data pass has no finding of its own. The findings come from the
/// clock-to-output arcs of the source pins of the generated clocks, which the clock pre-pass
/// evaluates for their source latency, and from the wire model.
#[test]
fn the_clock_network_notes_are_those_of_the_full_timer() {
    let cases: [(&str, &str, u32); 2] =
        [("correlate", "none", 2000), ("correlate", "steiner", 2000)];
    for (mode, wire, load) in cases {
        let k = TimingKnobs {
            clocks: "propagated".to_owned(),
            ..knobs(mode, wire)
        };
        let (full, only) = both_notes(&overloaded_dividers(load), &k);
        for want in ["TIM0286", "TIM0287"] {
            assert!(full.iter().any(|n| n.0 == want), "{mode}: {want} {full:?}");
        }
        assert_eq!(only, full, "{mode} {wire}");
    }
}
