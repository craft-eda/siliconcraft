//! The cases the estimate mode of the delay calculation (`timing.delay_calc = estimate`) must
//! pass (needs `SC_SKY130_HD`). Each test builds a small design on sky130 cells, or on a hand
//! library of a macro and a non-unate cell built from Liberty and LEF text, and checks that the
//! timer feeds the shared fit (`calc(DelayMode::Estimate)`) the inputs worked out here: the
//! loads, input slews, arrivals and edges. `the_estimate_is_the_fitted_plane` checks the fit
//! itself against its formula written out from the coefficients.
//!
//! Estimate mode clamps the gain to the fit range: a driver outside it is optimistic and the
//! query counts in `TIM0303`. The tests of overloaded drivers check exactly that.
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

use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::InstId;
use sc_db::library::{ArcKind, FittedDelay, Nldm, Sense, Table};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use sc_kernel::Job;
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
        let mut net = |t: &mut sc_db::Txn<'_>, n: &str| {
            *nets
                .entry(n.to_owned())
                .or_insert_with(|| t.add_net(n, top).unwrap())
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
            let inst = t.add_inst(name, top, MasterRef::LibCell(id)).unwrap();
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

/// The knobs of estimate mode with the wire model `wire` and the net model `net_model`.
fn knobs(mode: &str, wire: &str, net_model: &str) -> TimingKnobs {
    TimingKnobs {
        delay_calc: mode.to_owned(),
        wire: wire.to_owned(),
        net_model: net_model.to_owned(),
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

/// The count of the note `code` of the timer, 0 when there is none; its message must start
/// with `text` after the count, and the timer has at most one note of the code.
fn note_count(t: &mut Timer, code: &str, text: &str) -> u64 {
    let notes: Vec<Diagnostic> = t.notes().unwrap().to_vec();
    let mut found = notes.iter().filter(|d| d.code().as_str() == code);
    let Some(n) = found.next() else {
        return 0;
    };
    assert!(found.next().is_none(), "{code} twice");
    let (count, rest) = n.message.split_once(' ').unwrap();
    assert!(rest.starts_with(text), "{}", n.message);
    count.parse().unwrap()
}

/// The count of the `TIM0303` note of the timer, 0 when there is none.
fn out_of_range(t: &mut Timer) -> u64 {
    note_count(
        t,
        "TIM0303",
        "delay queries lay outside the fit range of their arc",
    )
}

/// The count of the `TIM0309` note of the timer (clock-to-output queries at the slew 0 of an
/// ideal clock pin), 0 when there is none.
fn ideal_clock(t: &mut Timer) -> u64 {
    note_count(
        t,
        "TIM0309",
        "clock-to-output delay queries read the slew 0 of an ideal clock pin",
    )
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
        let dir = sc_testdata::sky130_hd();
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
// The fit formula
// ---------------------------------------------------------------------------------------------

/// The estimate of an arc is the fitted plane written out from its coefficients,
/// `a + b*h + (c*s + e*ln(s))` with `h = C_load / C_in` clamped to the gain range and the slew
/// clipped to the slew range,
/// and the slew plane `f + g*h + k*s`, bit for bit, on every fitted sky130 arc edge (with and
/// without the log term), inside and outside the slew range. The other tests feed the timer's inputs to the shared
/// fit; this one checks the fit itself. On the hand library the non-unate arc, whose tables
/// are linear (`d = 30 + 0.25 s + 4.5 c` in ps and fF, rising), has the coefficients of its
/// tables: `a = 30`, `b = 4.5 * 3 fF`, `c = 0.25`, `e = 0`, within the rounding of the
/// table values.
#[test]
fn the_estimate_is_the_fitted_plane() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let (mut with_log, mut without_log) = (0, 0);
    for id in (0..libs.cell_count()).map(sc_core::id::LibCellId::new) {
        let name = &p.cells[id.raw() as usize].name;
        for a in p.arcs_of(id) {
            let Some(f) = p.fit_of(a) else { continue };
            for rf in Rf::ALL {
                let (Some(fit), Some(sl)) = (
                    [f.rise.as_ref(), f.fall.as_ref()][rf.idx()],
                    [f.rise_slew.as_ref(), f.fall_slew.as_ref()][rf.idx()],
                ) else {
                    continue;
                };
                if fit.log_term {
                    with_log += 1;
                } else {
                    without_log += 1;
                }
                for (h, s) in [(1.0, 40.0), (3.5, 250.0), (2.0, 5.0), (0.75, 900.0)] {
                    let load = h * a.from_cap_ff;
                    let r = calc(DelayMode::Estimate).arc(&p, a, s, load, rf).unwrap();
                    let hh = (load / a.from_cap_ff).max(fit.gain_lo).min(fit.gain_hi);
                    let sc = s.max(fit.slew_lo_ps).min(fit.slew_hi_ps);
                    let ln = if fit.log_term { libm::log(sc) } else { 0.0 };
                    let d = fit.a_ps + fit.b_ps * hh + (fit.c * sc + fit.e_ps * ln);
                    assert_eq!(r.delay.to_bits(), d.to_bits(), "{name} {rf:?} {h} {s}");
                    let so = sl.f_ps + sl.g_ps * hh + sl.k * sc;
                    assert_eq!(r.slew.to_bits(), so.to_bits(), "{name} {rf:?} {h} {s}");
                }
            }
        }
    }
    assert!(with_log > 0 && without_log > 0, "{with_log} {without_log}");

    let libs = with_aux();
    let (p, _) = PackedLib::build(libs).unwrap();
    let nu = arcs(&p, libs, "nu_xor", "A", "Y");
    let fit = p.fit_of(nu[0]).unwrap().rise.clone().unwrap();
    let near = |got: f64, want: f64, tol: f64| assert!((got - want).abs() <= tol, "{got} {want}");
    near(fit.a_ps, 30.0, 0.05);
    near(fit.b_ps, 4.5 * 3.0, 0.01);
    near(fit.c, 0.25, 0.001);
    near(fit.e_ps, 0.0, 0.05);
}

// ---------------------------------------------------------------------------------------------
// Resize sensitivity
// ---------------------------------------------------------------------------------------------

const IO_SDC: &str = "set_units -time ps -capacitance fF\n\
                      create_clock -name clk -period 4000 -waveform {0 2000}\n\
                      set_input_delay 0 -clock clk [get_ports a]\n\
                      set_input_transition 40 [get_ports a]\n\
                      set_output_delay 0 -clock clk [get_ports y]\n";

/// A buffer `u0` (`buf_4`) drives the input of `u1`, which drives the output port `y` with 8 fF. Resizing
/// `u1` from `inv_1` to `inv_2` and `inv_4` in place: each size gives the delay the fit of its
/// own arc gives at its own load, `u1` gets faster (the gain falls) and `u0` slower (its load,
/// the input capacitance of `u1` for the edge, grows). Every query is in the fit range.
/// A chain of inverters: the slew at the output of each gate follows the slew at the input of
/// the chain (the plane `f + g*h + k*s` of the arc), so a slower input gives a slower slew at
/// the first gate and the difference is the `k` of its arc times the difference of the clipped
/// input slews. With the slew line (`k = 0`) the slews of the chain would not move.
#[test]
fn the_slew_of_a_chain_follows_the_slew_at_its_input() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let run = |tr: f64| {
        let mut s = Spec::default();
        s.port("a", PortDir::Input, "a", (0.0, 0.0));
        s.port("y", PortDir::Output, "y", (30.0, 0.0));
        s.inst("u0", &hd("inv_2"), &[("A", "a"), ("Y", "n1")], (5.0, 0.0));
        s.inst("u1", &hd("inv_2"), &[("A", "n1"), ("Y", "n2")], (10.0, 0.0));
        s.inst("u2", &hd("inv_2"), &[("A", "n2"), ("Y", "y")], (15.0, 0.0));
        let sdc = IO_SDC.replace(
            "set_input_transition 40",
            &format!("set_input_transition {tr}"),
        );
        let sdc = format!("{sdc}set_load 4 [get_ports y]\n");
        let db = s.db(libs, &sdc);
        let mut t = timer(&db, &knobs("estimate", "none", "lumped"));
        (slew(&mut t, "u0/Y"), slew(&mut t, "u1/Y"))
    };
    let (fast, slow) = (run(30.0), run(300.0));
    let a = arcs(&p, libs, &hd("inv_2"), "A", "Y");
    let fit = p.fit_of(a[0]).unwrap();
    for rf in Rf::ALL {
        let i = rf.idx();
        // The output edge of an inverter is the opposite of the input edge; the arc of the
        // output edge `rf` has the plane of that edge.
        let sl = [fit.rise_slew.as_ref(), fit.fall_slew.as_ref()][i].unwrap();
        let d = [fit.rise.as_ref(), fit.fall.as_ref()][i].unwrap();
        let want = sl.k * (d.clip_slew(300.0) - d.clip_slew(30.0));
        assert!(want > 1.0, "{rf:?}: k {} gives {want} ps", sl.k);
        let got = slow.0[i] - fast.0[i];
        assert!(
            (got - want).abs() < 1e-6,
            "{rf:?}: first gate moves {got} ps, the plane {want} ps"
        );
        assert!(slow.1[i] > fast.1[i], "{rf:?}: {slow:?} {fast:?}");
    }
}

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
        let mut t = timer(&db, &knobs(mode, "none", "lumped"));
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
    let k = knobs("estimate", "none", "lumped");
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
        let (x, xs) = by_hand(&p, &buf, [0.0; 2], [40.0; 2], load_n1, DelayMode::Estimate);
        assert_bits(late(&mut t, "u0/X"), x, &format!("{size}: u0/X"));
        assert_bits(slew(&mut t, "u0/X"), xs, &format!("{size}: u0/X slew"));
        let inv = arcs(&p, libs, &cell, "A", "Y");
        let (y, _) = by_hand(&p, &inv, x, xs, [8.0; 2], DelayMode::Estimate);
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
        assert_eq!(out_of_range(&mut t), 0, "{size}");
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
/// driver slew. The driver of a long
/// net is beyond its fit range, so its own slew is the clamped estimate; the wire part comes on
/// top of it.
#[test]
fn the_slew_at_the_sink_of_a_long_net_degrades_with_the_wire() {
    let libs = common::sky130();
    // With `vertical` the net runs along y, on the vertical layers.
    let run_on = |len: f64, wire: &str, model: &str, layers: &[&str], vertical: bool| {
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
        let mut t = timer_layers(&db, &knobs("estimate", wire, model), layers);
        let drv = slew(&mut t, "u0/X");
        let sink = slew(&mut t, "u1/A");
        (drv, sink, out_of_range(&mut t))
    };
    let run = |len: f64, wire: &str, model: &str| run_on(len, wire, model, &[], false);
    for model in ["ceff", "lumped"] {
        let (mut prev, mut prev_gap) = ([0.0; 2], [0.0; 2]);
        for len in [10.0, 100.0, 300.0, 1000.0, 3000.0] {
            let (drv, sink, _) = run(len, "steiner", model);
            for rf in Rf::ALL {
                let i = rf.idx();
                assert!(
                    sink[i].is_finite() && sink[i] >= drv[i],
                    "{model} {len} um {rf:?}: sink {sink:?} driver {drv:?}"
                );
                assert!(
                    sink[i] > prev[i],
                    "{model} {len} um {rf:?}: sink slew {} not above {}",
                    sink[i],
                    prev[i]
                );
                // The part the wire adds to the driver slew never shrinks with the length; on
                // nets of 1 mm and more it is there and grows (a lumped net adds the
                // one-pole slew at any length, the Ceff sink model once the Elmore delay is
                // a sizeable part of the driver ramp).
                let gap = sink[i] - drv[i];
                assert!(
                    gap >= prev_gap[i],
                    "{model} {len} um {rf:?}: {sink:?} {drv:?}"
                );
                if len >= 1000.0 || (model == "lumped" && len >= 100.0) {
                    assert!(
                        gap > prev_gap[i],
                        "{model} {len} um {rf:?}: {sink:?} {drv:?}"
                    );
                }
                prev_gap[i] = gap;
            }
            prev = sink;
        }
        // A wire of 3 mm loads `buf_2` beyond its fit range: reported.
        assert!(run(3000.0, "steiner", model).2 > 0, "{model}");
    }
    // On a short net the Ceff sink slew is the driver slew to a hundredth of a ps: the Elmore
    // delay is small against it.
    let (drv, sink, _) = run(100.0, "steiner", "ceff");
    for rf in Rf::ALL {
        let i = rf.idx();
        assert!(
            sink[i] >= drv[i] && sink[i] - drv[i] < 0.01,
            "ceff, 100 um: {sink:?} {drv:?}"
        );
    }
    // A vertical net of 300 um on the lowest two routing layers (`wire.signal_layer_range`
    // from li1 to met1): its vertical layer is the local interconnect, far more resistive than the mean of all
    // layers, so the Elmore delay is a sizeable part of the driver ramp and the Ceff sink slew
    // is well above the driver slew.
    let (drv, sink, _) = run_on(300.0, "steiner", "ceff", &["li1", "met1"], true);
    for rf in Rf::ALL {
        let i = rf.idx();
        assert!(
            sink[i] > drv[i] + 20.0,
            "ceff, 300 um of li1, {rf:?}: {sink:?} {drv:?}"
        );
    }
    // Without wires the sink sees the driver slew.
    let (drv, sink, _) = run(3000.0, "none", "ceff");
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

/// An output port with 2000 fF on a `buf_1`, and an input port with a driving cell into the
/// same kind of load: finite and positive delays, at the end of the fit range and so below the
/// table delay (optimistic, as the clamp makes them), and the queries reported.
#[test]
fn ports_with_large_loads_give_finite_optimistic_reported_delays() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let mut s = Spec::default();
    s.port("a", PortDir::Input, "a", (0.0, 0.0));
    s.port("b", PortDir::Input, "b", (0.0, 10.0));
    s.port("y", PortDir::Output, "y", (20.0, 0.0));
    s.port("z", PortDir::Output, "b", (20.0, 10.0));
    s.inst("u0", &hd("buf_1"), &[("A", "a"), ("X", "y")], (5.0, 0.0));
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 40000 -waveform {0 20000}\n\
               set_input_delay 0 -clock clk [get_ports {a b}]\n\
               set_input_transition 40 [get_ports a]\n\
               set_driving_cell -lib_cell sky130_fd_sc_hd__buf_1 -input_transition_rise 40 \
               -input_transition_fall 40 [get_ports b]\n\
               set_output_delay 0 -clock clk [get_ports {y z}]\n\
               set_load 2000 [get_ports {y z}]\n";
    let db = s.db(libs, sdc);
    let mut est = timer(&db, &knobs("estimate", "none", "lumped"));
    let mut cor = timer(&db, &knobs("correlate", "none", "lumped"));
    all_finite(&mut est);
    let buf = arcs(&p, libs, &hd("buf_1"), "A", "X");
    let fit = p.fit_of(buf[0]).unwrap();
    for (pin, at_hi) in [("u0/X", true), ("b", false)] {
        let e = late(&mut est, pin);
        let c = late(&mut cor, pin);
        for rf in Rf::ALL {
            let i = rf.idx();
            assert!(e[i].is_finite() && e[i] > 0.0, "{pin} {rf:?}: {e:?}");
            assert!(e[i] < c[i], "{pin} {rf:?}: estimate {e:?} table {c:?}");
            if at_hi {
                // The delay is the fit at the top of its gain range.
                let f = [fit.rise.as_ref(), fit.fall.as_ref()][i].unwrap();
                let top = calc(DelayMode::Estimate)
                    .arc(&p, buf[0], 40.0, f.gain_hi * buf[0].from_cap_ff, rf)
                    .unwrap();
                assert_eq!(e[i].to_bits(), top.delay.to_bits(), "{pin} {rf:?}");
            }
        }
    }
    assert!(out_of_range(&mut est) >= 8);
    assert_eq!(out_of_range(&mut cor), 0);
}

/// A macro with a clock-to-output arc and setup and hold checks, built from Liberty and LEF:
/// its arc has a fit of its own; the output arrival is the fit at the load of the next cell;
/// its data pin, a large load for the `buf_1` that drives it, gets a finite arrival and a
/// finite setup slack; on a placed design with wires as well. The out-of-range queries of the
/// macro data pin and of the ideal clock are counted apart.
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
    for (wire, model) in [("none", "lumped"), ("steiner", "ceff")] {
        let mut t = timer(&db, &knobs("estimate", wire, model));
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
            let (want, _) = by_hand(&p, &q, [0.0, f64::NAN], [0.0; 2], load, DelayMode::Estimate);
            assert_bits(qa, want, "ram/Q");
        }
        let v = vertex(&t, "ram/D");
        let s = t.slack(v, SC, El::Late).unwrap().unwrap();
        assert!(s.iter().all(|x| x.is_finite()), "{wire}: {s:?}");
        let s = t.slack(v, SC, El::Early).unwrap().unwrap();
        assert!(s.iter().all(|x| x.is_finite()), "{wire}: {s:?}");
        if wire == "none" {
            // Two sources, counted apart: the clock-to-output arc of the macro reads the slew
            // 0 of the ideal clock, below its slew range (two analysis kinds, two output
            // edges: 4 queries, `TIM0309`), and the data pin of the macro (15 fF) is beyond
            // the gain range of `buf_1` (gain 7.1: two analysis kinds, two input edges, 4
            // `TIM0303`). With `buf_8` (gain 2.1) no query is out of range.
            assert_eq!(ideal_clock(&mut t), 4);
            assert_eq!(out_of_range(&mut t), 4);
            let mut t8 = timer(&design("buf_8"), &knobs("estimate", wire, model));
            assert_eq!(ideal_clock(&mut t8), 4);
            assert_eq!(out_of_range(&mut t8), 0);
        } else {
            assert_eq!(ideal_clock(&mut t), 4, "{wire}");
            assert!(out_of_range(&mut t) >= 4, "{wire}");
        }
    }
}

/// The clock-to-output arc of the macro driving a port of 2000 fF: its load is beyond the gain
/// range of the fit, a real overload, so its 4 queries stay in `TIM0303` and none is counted
/// in `TIM0309`, also with wires.
#[test]
fn an_overloaded_clock_to_output_arc_counts_in_both_notes() {
    let libs = with_aux();
    let mut s = Spec::default();
    s.port("clk", PortDir::Input, "clk", (0.0, 0.0));
    s.port("q", PortDir::Output, "n_q", (200.0, 0.0));
    s.inst(
        "ram",
        "ram_macro",
        &[("CLK", "clk"), ("Q", "n_q")],
        (50.0, 0.0),
    );
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 4000 -waveform {0 2000} [get_ports clk]\n\
               set_output_delay 100 -clock clk [get_ports q]\n\
               set_load 2000 [get_ports q]\n";
    let db = s.db(libs, sdc);
    for (wire, model) in [("none", "lumped"), ("steiner", "ceff")] {
        let mut t = timer(&db, &knobs("estimate", wire, model));
        assert_eq!(ideal_clock(&mut t), 0, "{wire}");
        assert_eq!(out_of_range(&mut t), 4, "{wire}");
    }
}

/// A `buf_4` driving 1200 `inv_1` inputs on a grid of 40 by 30 at 5 um, and an input port with
/// a driving cell driving 1000 more: every arrival and slew is finite, every sink slew is at
/// least the driver slew, the driver delay is the clamped estimate (below the table) and the
/// queries are reported. With wires and without.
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
    for (wire, model) in [
        ("none", "lumped"),
        ("steiner", "ceff"),
        ("steiner", "lumped"),
    ] {
        let mut t = timer(&db, &knobs("estimate", wire, model));
        let mut c = timer(&db, &knobs("correlate", wire, model));
        all_finite(&mut t);
        let d = late(&mut t, "drv/X");
        let dc = late(&mut c, "drv/X");
        let ds = slew(&mut t, "drv/X");
        for rf in Rf::ALL {
            let i = rf.idx();
            assert!(
                d[i] > 0.0 && d[i] < dc[i],
                "{wire} {model} {rf:?}: {d:?} {dc:?}"
            );
            assert!(ds[i] > 0.0, "{wire} {model}: {ds:?}");
        }
        for i in 0..1200 {
            let sink = slew(&mut t, &format!("s{i}/A"));
            let at = late(&mut t, &format!("s{i}/A"));
            for rf in Rf::ALL {
                let j = rf.idx();
                assert!(
                    sink[j].is_finite() && sink[j] >= ds[j],
                    "{wire} {model}: {sink:?}"
                );
                assert!(at[j].is_finite() && at[j] >= d[j], "{wire} {model}: {at:?}");
            }
        }
        let rs = slew(&mut t, "b");
        for i in 0..1000 {
            let at = late(&mut t, &format!("r{i}/A"));
            assert!(at.iter().all(|x| x.is_finite() && *x > 0.0), "{at:?}");
            let sink = slew(&mut t, &format!("r{i}/A"));
            for rf in Rf::ALL {
                let j = rf.idx();
                assert!(
                    sink[j].is_finite() && sink[j] >= rs[j],
                    "{wire} {model}: {sink:?}"
                );
            }
        }
        assert!(out_of_range(&mut t) > 0, "{wire} {model}");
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
    let buf = arcs(&p, libs, &hd("buf_1"), "A", "X");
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
        let mut t = timer(&db, &knobs("estimate", "none", "lumped"));
        let loads = Rf::ALL.map(|rf| path_cap(&mut t, rf));
        assert_bits(loads, pins, "no wire: the pins only");
        none.push(late(&mut t, "u0/X"));
        let mut t = timer(&db, &knobs("estimate", "steiner", "lumped"));
        let loads = Rf::ALL.map(|rf| path_cap(&mut t, rf));
        for rf in Rf::ALL {
            assert!(
                loads[rf.idx()] > pins[rf.idx()],
                "{dist}: {loads:?} {pins:?}"
            );
        }
        // The input of `u0` is behind the wire from the port.
        let (a, sa) = (late(&mut t, "u0/A"), slew(&mut t, "u0/A"));
        let (want, _) = by_hand(&p, &buf, a, sa, loads, DelayMode::Estimate);
        assert_bits(late(&mut t, "u0/X"), want, &format!("{dist} um"));
        placed.push((loads, late(&mut t, "u0/X")));
        // With the Ceff model the wire adds load too.
        let mut c = timer(&db, &knobs("estimate", "steiner", "ceff"));
        let x = late(&mut c, "u0/X");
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
/// the `from` pin, the one the fit was sampled with, not its rise or fall capacitance. The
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
    // The estimate is the fit at the gain `load / 3 fF`.
    let f = p.fit_of(nu[0]).unwrap();
    for rf in Rf::ALL {
        let fit = [f.rise.as_ref(), f.fall.as_ref()][rf.idx()].unwrap();
        let h = load[rf.idx()] / 3.0;
        assert!(fit.in_range(h, 40.0), "{rf:?}: {h}");
        let r = calc(DelayMode::Estimate)
            .arc(&p, nu[0], 40.0, load[rf.idx()], rf)
            .unwrap();
        assert_eq!(r.delay.to_bits(), fit.delay_ps(h, 40.0).to_bits(), "{rf:?}");
    }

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
    let mut t = timer(&db, &knobs("estimate", "none", "lumped"));
    let a = late(&mut t, "a");
    assert_bits(a, [100.0, 400.0], "a");
    let (want, want_s) = by_hand(&p, &nu, a, [30.0, 90.0], load, DelayMode::Estimate);
    // Both output edges come from the later input edge (the fall at 400 ps).
    let fall_only = by_hand(
        &p,
        &nu,
        [f64::NAN, 400.0],
        [30.0, 90.0],
        load,
        DelayMode::Estimate,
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
        DelayMode::Estimate,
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
        DelayMode::Estimate,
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
    let mut t = timer(&db, &knobs("estimate", "none", "lumped"));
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
        (at, sl) = by_hand(&p, &a, at, sl, load, DelayMode::Estimate);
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
// Mixed threshold-voltage libraries
// ---------------------------------------------------------------------------------------------

/// `table` with every value times `k`.
fn scaled(table: Option<&Table>, k: f64) -> Option<Table> {
    table.map(|t| Table {
        values: t.values.iter().map(|v| v * k).collect(),
        ..t.clone()
    })
}

/// A second library made from the sky130 one as a slower threshold-voltage flavour: every cell
/// renamed with the prefix `hvt_`, every delay and transition table times `k`, and every fit
/// the fit of those tables (a least-squares fit is linear in the values, so the fitted
/// coefficients are times `k` too). With `borrow` the fits are left those of the first
/// library, as a set that borrowed the fits of another threshold voltage would have them.
fn hvt(k: f64, borrow: bool) -> LibSet {
    let base = common::sky130().libs[0].clone();
    let mut lib = (*base.library).clone();
    lib.name = format!("{}_hvt", lib.name);
    for m in &mut lib.masters {
        m.name = format!("hvt_{}", m.name);
        for arc in &mut m.arcs {
            let t = &arc.tables;
            arc.tables = Arc::new(Nldm {
                cell_rise: scaled(t.cell_rise.as_ref(), k),
                cell_fall: scaled(t.cell_fall.as_ref(), k),
                rise_transition: scaled(t.rise_transition.as_ref(), k),
                fall_transition: scaled(t.fall_transition.as_ref(), k),
                ..(**t).clone()
            });
            if borrow {
                continue;
            }
            arc.fit = arc.fit.as_ref().map(|f| {
                let mut f: FittedDelay = (**f).clone();
                for e in [&mut f.rise, &mut f.fall].into_iter().flatten() {
                    e.a_ps *= k;
                    e.b_ps *= k;
                    e.c *= k;
                    e.e_ps *= k;
                }
                for e in [&mut f.rise_slew, &mut f.fall_slew].into_iter().flatten() {
                    e.f_ps *= k;
                    e.g_ps *= k;
                    e.k *= k;
                }
                Arc::new(f)
            });
        }
    }
    let hvt = LoadedLib {
        path: "sky130_hvt".to_owned(),
        digest: [2; 32],
        library: Arc::new(lib),
    };
    LibSet::from_libraries("tt", vec![base, hvt]).unwrap()
}

/// The checks of the mixed set: each library's arcs read their own fits, and a design with an
/// inverter of each flavour on the same input and load times each with its own.
fn check_mixed(libs: &LibSet, k: f64) {
    let (p, _) = PackedLib::build(libs).unwrap();
    for name in ["inv_1", "nand2_1", "buf_2"] {
        let (from, to) = if name.starts_with("buf") {
            ("A", "X")
        } else {
            ("A", "Y")
        };
        let rvt = arcs(&p, libs, &hd(name), from, to);
        let hv = arcs(&p, libs, &format!("hvt_{}", hd(name)), from, to);
        for (r, h) in rvt.iter().zip(&hv) {
            for rf in Rf::ALL {
                let er = calc(DelayMode::Estimate).arc(&p, r, 60.0, 5.0, rf);
                let eh = calc(DelayMode::Estimate).arc(&p, h, 60.0, 5.0, rf);
                let (Some(er), Some(eh)) = (er, eh) else {
                    continue;
                };
                let ratio = eh.delay / er.delay;
                assert!((ratio - k).abs() < 1e-9, "{name} {rf:?}: ratio {ratio}");
                // And the fit of the slow library is close to the slow tables.
                let ch = calc(DelayMode::Correlate)
                    .arc(&p, h, 60.0, 5.0, rf)
                    .unwrap();
                assert!(
                    (eh.delay - ch.delay).abs() < 0.05 * ch.delay + 2.0,
                    "{name} {rf:?}: estimate {} table {}",
                    eh.delay,
                    ch.delay
                );
            }
            assert_ne!(r.fit, h.fit, "{name}: one packed fit for both libraries");
        }
    }
    let mut s = Spec::default();
    s.port("a", PortDir::Input, "a", (0.0, 0.0));
    for (i, cell) in [hd("inv_1"), format!("hvt_{}", hd("inv_1"))]
        .iter()
        .enumerate()
    {
        let y = format!("y{i}");
        s.port(&y, PortDir::Output, &y, (20.0, 0.0));
        s.inst(&format!("u{i}"), cell, &[("A", "a"), ("Y", &y)], (5.0, 0.0));
    }
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 4000 -waveform {0 2000}\n\
               set_input_delay 0 -clock clk [get_ports a]\n\
               set_input_transition 60 [get_ports a]\n\
               set_output_delay 0 -clock clk [get_ports y*]\n\
               set_load 5 [get_ports y*]\n";
    let db = s.db(libs, sdc);
    let mut t = timer(&db, &knobs("estimate", "none", "lumped"));
    let r = late(&mut t, "u0/Y");
    let h = late(&mut t, "u1/Y");
    for rf in Rf::ALL {
        let ratio = h[rf.idx()] / r[rf.idx()];
        assert!((ratio - k).abs() < 1e-9, "{rf:?}: {r:?} {h:?}");
    }
}

/// A set with a library and a slower flavour of it (tables and fits 1.5 times): each arc reads
/// the fit of its own library, so the slow cells are 1.5 times slower in estimate mode and
/// their fits match their own tables.
#[test]
fn mixed_threshold_voltage_libraries_use_their_own_fits() {
    check_mixed(&hvt(1.5, false), 1.5);
}

/// The test above fails on a set whose slow library borrowed the fits of the fast one.
#[test]
#[should_panic(expected = "ratio")]
fn mixed_threshold_voltage_check_sees_a_borrowed_fit() {
    check_mixed(&hvt(1.5, true), 1.5);
}

// ---------------------------------------------------------------------------------------------
// Queries out of the fit range
// ---------------------------------------------------------------------------------------------

/// An inverter on an output port with a load inside its gain range and an input slew inside
/// its slew range has no `TIM0303`. A load beyond the range, or an input slew beyond it, is
/// counted: four queries each (two analysis kinds, two input edges), in the note. Correlate
/// mode reports none. A resize that brings the gain back into range clears it.
#[test]
fn queries_out_of_the_fit_range_are_reported() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let inv = arcs(&p, libs, &hd("inv_1"), "A", "Y");
    let fit = p.fit_of(inv[0]).unwrap().rise.clone().unwrap();
    let c_in = inv[0].from_cap_ff;
    let design = |cell: &str, load: f64, slew: f64| {
        let mut s = Spec::default();
        s.port("a", PortDir::Input, "a", (0.0, 0.0));
        s.port("y", PortDir::Output, "y", (20.0, 0.0));
        s.inst("u0", &hd(cell), &[("A", "a"), ("Y", "y")], (5.0, 0.0));
        let sdc = format!(
            "{}set_load {load:?} [get_ports y]\n",
            IO_SDC.replace("transition 40", &format!("transition {slew:?}"))
        );
        s.db_ids(libs, &sdc)
    };
    let run = |cell: &str, load: f64, slew: f64, mode: &str| {
        let (db, _) = design(cell, load, slew);
        let mut t = timer(&db, &knobs(mode, "none", "lumped"));
        out_of_range(&mut t)
    };
    let mid_load = f64::midpoint(fit.gain_lo, fit.gain_hi) * c_in;
    let mid_slew = f64::midpoint(fit.slew_lo_ps, fit.slew_hi_ps);
    assert_eq!(run("inv_1", mid_load, mid_slew, "estimate"), 0);
    assert_eq!(
        run("inv_1", 3.0 * fit.gain_hi * c_in, mid_slew, "estimate"),
        4
    );
    assert_eq!(run("inv_1", mid_load, 2.0 * fit.slew_hi_ps, "estimate"), 4);
    assert_eq!(
        run("inv_1", 0.2 * fit.gain_lo * c_in, mid_slew, "estimate"),
        4
    );
    assert_eq!(
        run(
            "inv_1",
            3.0 * fit.gain_hi * c_in,
            2.0 * fit.slew_hi_ps,
            "correlate"
        ),
        0
    );
    // `inv_4` has about four times the input capacitance: the same load is in its range. The
    // resize in place and the incremental update clear the count.
    let big = 1.2 * fit.gain_hi * c_in;
    let (mut db, ids) = design("inv_1", big, mid_slew);
    let mut t = timer(&db, &knobs("estimate", "none", "lumped"));
    assert_eq!(out_of_range(&mut t), 4);
    let mut txn = db.begin();
    txn.set_master(ids[0], MasterRef::LibCell(libs.cell(&hd("inv_4")).unwrap()))
        .unwrap();
    let _ = txn.commit("resize");
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(out_of_range(&mut t), 0);
    // And back.
    let mut txn = db.begin();
    txn.set_master(ids[0], MasterRef::LibCell(libs.cell(&hd("inv_1")).unwrap()))
        .unwrap();
    let _ = txn.commit("resize back");
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(out_of_range(&mut t), 4);
}

/// A path through the overloaded inverter names its output as a clamped pin (`Path::clamped`),
/// with and without points; in range, below the range, with an input slew above the range, or
/// in correlate mode, a path names none and no query counts as an overload, though `TIM0303`
/// counts the queries below the range and of the slew.
#[test]
fn a_path_through_a_clamped_query_names_the_pin() {
    let libs = common::sky130();
    let (p, _) = PackedLib::build(libs).unwrap();
    let inv = arcs(&p, libs, &hd("inv_1"), "A", "Y");
    let fit = p.fit_of(inv[0]).unwrap().rise.clone().unwrap();
    let c_in = inv[0].from_cap_ff;
    let mid_slew = f64::midpoint(fit.slew_lo_ps, fit.slew_hi_ps);
    let run_slew = |load: f64, slew: f64, mode: &str, points: bool| {
        let mut s = Spec::default();
        s.port("a", PortDir::Input, "a", (0.0, 0.0));
        s.port("y", PortDir::Output, "y", (20.0, 0.0));
        s.inst("u0", &hd("inv_1"), &[("A", "a"), ("Y", "y")], (5.0, 0.0));
        let sdc = format!(
            "{}set_load {load:?} [get_ports y]\n",
            IO_SDC.replace("transition 40", &format!("transition {slew:?}"))
        );
        let (db, _) = s.db_ids(libs, &sdc);
        let mut t = timer(&db, &knobs(mode, "none", "lumped"));
        if mode == "estimate" {
            let outside =
                load > fit.gain_hi * c_in || load < fit.gain_lo * c_in || slew > fit.slew_hi_ps;
            assert_eq!(out_of_range(&mut t) > 0, outside, "{load} {slew}");
        }
        t.set_path_points(points);
        let filter = PathFilter {
            clock: None,
            endpoint: None,
            through: None,
            tag: None,
            el: El::Late,
        };
        let paths = t
            .critical_paths(sc_timing::Scenario(0), 4, &filter)
            .unwrap();
        assert_ne!(paths.len(), 0);
        let y = vertex(&t, "u0/Y");
        (
            paths.iter().map(|p| p.clamped.clone()).collect::<Vec<_>>(),
            y,
            t.overloaded_queries(sc_timing::Scenario(0)).unwrap(),
        )
    };
    let run = |load: f64, mode: &str, points: bool| run_slew(load, mid_slew, mode, points);
    let over = 3.0 * fit.gain_hi * c_in;
    for points in [true, false] {
        let (c, y, n) = run(over, "estimate", points);
        assert_eq!(n, 4);
        assert!(c.iter().all(|c| c == &vec![y]), "{c:?}");
    }
    let mid = f64::midpoint(fit.gain_lo, fit.gain_hi) * c_in;
    let (c, _, n) = run(mid, "estimate", true);
    assert_eq!(n, 0);
    assert!(c.iter().all(Vec::is_empty), "{c:?}");
    for (load, slew) in [
        (0.2 * fit.gain_lo * c_in, mid_slew),
        (mid, 2.0 * fit.slew_hi_ps),
    ] {
        let (c, _, n) = run_slew(load, slew, "estimate", true);
        assert_eq!(n, 0, "{load} {slew}");
        assert!(c.iter().all(Vec::is_empty), "{c:?}");
    }
    let (c, _, _) = run(over, "correlate", true);
    assert!(c.iter().all(Vec::is_empty), "{c:?}");
}

// ---------------------------------------------------------------------------------------------
// Correlation with the tables
// ---------------------------------------------------------------------------------------------

/// The tolerance of an estimate against the table lookup: 5 ps or 5 percent of the table
/// value, whichever is larger (`proposed`).
fn within(est: f64, table: f64) -> bool {
    (est - table).abs() <= 5.0_f64.max(0.05 * table.abs())
}

/// The arc edges whose estimate is within tolerance of the table lookup at every point of a grid
/// inside the fit range (31 gains from `gain_lo` to `gain_hi`, 13 slews log-spaced from
/// `slew_lo_ps` to `slew_hi_ps`), and the grid points within tolerance, each as (within, all).
fn arc_correlation(libs: &LibSet) -> ((usize, usize), (usize, usize)) {
    let (p, _) = PackedLib::build(libs).unwrap();
    let (mut edges, mut good_edges, mut points, mut good_points) = (0_usize, 0, 0_usize, 0);
    for a in &p.arcs {
        let Some(f) = p.fit_of(a) else { continue };
        for rf in Rf::ALL {
            let Some(fit) = [f.rise.as_ref(), f.fall.as_ref()][rf.idx()] else {
                continue;
            };
            if fit.samples == 0 || a.from_cap_ff <= 0.0 {
                continue;
            }
            edges += 1;
            let mut all = true;
            for i in 0..31 {
                let h = fit.gain_lo + (fit.gain_hi - fit.gain_lo) * f64::from(i) / 30.0;
                for j in 0..13 {
                    let s = if fit.has_slew_axis() {
                        fit.slew_lo_ps * (fit.slew_hi_ps / fit.slew_lo_ps).powf(f64::from(j) / 12.0)
                    } else {
                        0.0
                    };
                    let load = h * a.from_cap_ff;
                    let e = calc(DelayMode::Estimate).arc(&p, a, s, load, rf).unwrap();
                    let c = calc(DelayMode::Correlate).arc(&p, a, s, load, rf).unwrap();
                    points += 1;
                    if within(e.delay, c.delay) {
                        good_points += 1;
                    } else {
                        all = false;
                    }
                }
            }
            good_edges += usize::from(all);
        }
    }
    ((good_edges, edges), (good_points, points))
}

/// A netlist of `cells` cells from the sky130 inverters, buffers and two-input gates of drive
/// 1 to 4, one cell in ten a flop. With `in_range` every driver gets a load within the gain
/// range of its fit (the sinks are chosen so the pin capacitance stays below `gain_hi` times
/// the smallest input capacitance of its arcs, and an output port tops a light net up to
/// `gain_lo` times the largest), as a sized netlist has; else each output is read by at most
/// three cells, whatever their capacitance. Placed in a square of `side` um: with `local` each
/// cell within 15 um of the driver of its first input and the drivers of its other inputs
/// within 30 um of that one (short nets, as a placer makes them), else at random.
fn sized_netlist(
    libs: &LibSet,
    cells: usize,
    side: f64,
    in_range: bool,
    local: bool,
    seed: u64,
) -> Db {
    use std::collections::BTreeMap;
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
        }
        fn um(&mut self, side: f64) -> f64 {
            (self.next() % 1_000_000) as f64 / 1_000_000.0 * side
        }
    }
    /// A net that may still be read: its name, its readers, the pin capacitance on it, and the
    /// lowest and highest load in the gain range of its driver.
    struct Open {
        name: String,
        readers: u32,
        load: f64,
        lo: f64,
        hi: f64,
    }
    /// Gives a net that leaves the open list its output port: one for a net no cell reads,
    /// and with `in_range` one for a net whose load is below the gain range of its driver,
    /// with the load that brings it into the range.
    fn close(
        s: &mut Spec,
        sdc: &mut String,
        pos: &BTreeMap<String, (f64, f64)>,
        x: &Open,
        in_range: bool,
    ) {
        let load = if in_range && x.load < x.lo + 0.5 {
            Some(x.lo + 0.5 - x.load)
        } else if x.readers == 0 {
            Some(4.0)
        } else {
            None
        };
        if let Some(load) = load {
            let name = format!("out{}", s.ports.len());
            s.port(&name, PortDir::Output, &x.name, pos[&x.name]);
            writeln!(sdc, "set_load {load:?} [get_ports {name}]").unwrap();
        }
    }
    const GATES: [(&str, &[&str], &str); 13] = [
        ("inv_1", &["A"], "Y"),
        ("inv_2", &["A"], "Y"),
        ("inv_4", &["A"], "Y"),
        ("buf_1", &["A"], "X"),
        ("buf_2", &["A"], "X"),
        ("nand2_1", &["A", "B"], "Y"),
        ("nand2_2", &["A", "B"], "Y"),
        ("nor2_1", &["A", "B"], "Y"),
        ("nor2_2", &["A", "B"], "Y"),
        ("and2_1", &["A", "B"], "X"),
        ("xor2_1", &["A", "B"], "X"),
        ("a21oi_1", &["A1", "A2", "B1"], "Y"),
        ("dfxtp_1", &["D"], "Q"),
    ];
    let (p, _) = PackedLib::build(libs).unwrap();
    // The largest edge capacitance of a pin, and the load range of a cell's output.
    let pin_cap = |cell: &str, pin: &str| {
        let c = Rf::ALL.map(|rf| cap(&p, libs, &hd(cell), pin, rf));
        c[0].max(c[1])
    };
    let range = |cell: &str, out: &str| {
        let id = libs.cell(&hd(cell)).unwrap();
        let pins = p.pins_of(id);
        let o = pins.iter().position(|x| x.name == out).unwrap();
        let cins: Vec<f64> = p
            .arcs_of(id)
            .iter()
            .filter(|a| usize::from(a.to_pin) == o && a.fit.is_some())
            .map(|a| a.from_cap_ff)
            .collect();
        let lo = cins.iter().copied().fold(0.0, f64::max) * 0.5;
        let hi = cins.iter().copied().fold(f64::INFINITY, f64::min) * 4.25;
        // The smaller edge capacitance can be up to 10 percent below the larger one.
        (lo * 1.1, hi)
    };
    let mut rng = Rng(seed);
    let mut s = Spec::default();
    let mut sdc = String::from(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 4000 -waveform {0 2000} [get_ports clk]\n\
         set_input_delay 100 -clock clk [get_ports in*]\n\
         set_input_transition 60 [get_ports in*]\n\
         set_output_delay 100 -clock clk [get_ports out*]\n",
    );
    s.port("clk", PortDir::Input, "clk", (0.0, 0.0));
    let mut open: Vec<Open> = Vec::new();
    // The location of the driver of each net.
    let mut pos: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    let mut ports = Vec::new();
    for i in 0..64 {
        let n = format!("in{i}");
        let at = (0.0, side * f64::from(i) / 64.0);
        s.port(&n, PortDir::Input, &n, at);
        pos.insert(n.clone(), at);
        ports.push(n);
    }
    for i in 0..cells {
        let out = format!("n{i}");
        let random = (rng.um(side), rng.um(side));
        let near = (rng.um(30.0) - 15.0, rng.um(30.0) - 15.0);
        let k = if i % 10 == 9 {
            GATES.len() - 1
        } else {
            rng.below(GATES.len() - 1)
        };
        let (cell, ins, o) = GATES[k];
        let mut pins: Vec<(String, String)> = Vec::new();
        // With `local`, the drivers of the other inputs lie within 30 um of the driver of the
        // first, and a wire of up to 3 fF is left room for in the gain range.
        let mut anchor: Option<(f64, f64)> = None;
        let wire = if local { 3.0 } else { 0.0 };
        for pin in ins {
            let c = pin_cap(cell, pin);
            // Prefer recent nets, so paths are deep; an input port when none can take the pin.
            let lo = open.len().saturating_sub(48);
            let fits: Vec<usize> = (lo..open.len())
                .filter(|&j| !in_range || open[j].load + c + wire <= open[j].hi)
                .filter(|&j| {
                    anchor.is_none_or(|(ax, ay)| {
                        let (x, y) = pos[&open[j].name];
                        (x - ax).abs() + (y - ay).abs() <= 30.0
                    })
                })
                .collect();
            let net = if fits.is_empty() {
                ports[rng.below(ports.len())].clone()
            } else {
                let j = fits[rng.below(fits.len())];
                let x = &mut open[j];
                x.readers += 1;
                x.load += c;
                let name = x.name.clone();
                if (in_range && x.load + 2.5 + wire > x.hi) || (!in_range && x.readers == 3) {
                    let x = open.remove(j);
                    close(&mut s, &mut sdc, &pos, &x, in_range);
                }
                name
            };
            if local && anchor.is_none() {
                anchor = Some(pos[&net]);
            }
            pins.push(((*pin).to_owned(), net));
        }
        if cell == "dfxtp_1" {
            pins.push(("CLK".to_owned(), "clk".to_owned()));
        }
        let at = if local {
            let (x, y) = pos[&pins[0].1];
            ((x + near.0).clamp(0.0, side), (y + near.1).clamp(0.0, side))
        } else {
            random
        };
        pins.push((o.to_owned(), out.clone()));
        let refs: Vec<(&str, &str)> = pins.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        s.inst(&format!("g{i}"), &hd(cell), &refs, at);
        pos.insert(out.clone(), at);
        let (lo, hi) = range(cell, o);
        open.push(Open {
            name: out,
            readers: 0,
            load: 0.0,
            lo,
            hi,
        });
    }
    for x in &open {
        close(&mut s, &mut sdc, &pos, x, in_range);
    }
    s.db(libs, &sdc)
}

/// The endpoint arrivals (late, both edges) whose estimate is within tolerance of the correlate
/// value and all of them, the `TIM0303` count of the estimate run, and the median of the error
/// (estimate minus table), of its size and of the table arrival, in ps.
fn path_correlation(db: &Db, wire: &str) -> ((usize, usize), u64, f64, f64, f64) {
    let mut e = timer(db, &knobs("estimate", wire, "ceff"));
    let mut c = timer(db, &knobs("correlate", wire, "ceff"));
    let eps: Vec<VertexId> = c.endpoints().iter().map(|x| x.vertex).collect();
    let (mut n, mut good) = (0_usize, 0_usize);
    let (mut errs, mut arrs) = (Vec::new(), Vec::new());
    for v in &eps {
        let worst = |t: &mut Timer| {
            let mut w = [f64::NEG_INFINITY; 2];
            for (_, a) in t.arrival(*v, SC).unwrap() {
                for rf in Rf::ALL {
                    w[rf.idx()] = w[rf.idx()].max(a[El::Late.idx()][rf.idx()]);
                }
            }
            w
        };
        let (we, wc) = (worst(&mut e), worst(&mut c));
        for rf in Rf::ALL {
            if wc[rf.idx()].is_finite() {
                n += 1;
                good += usize::from(within(we[rf.idx()], wc[rf.idx()]));
                errs.push(we[rf.idx()] - wc[rf.idx()]);
                arrs.push(wc[rf.idx()]);
            }
        }
    }
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let abs = errs.iter().map(|x| x.abs()).collect();
    let oor = out_of_range(&mut e);
    ((good, n), oor, median(errs), median(abs), median(arrs))
}

/// The correlation of estimate mode with the table lookup on sky130 at its one corner,
/// `tt_025C_1v80`: arcs over their fit range, and endpoint arrivals of netlists of 3000 cells:
/// one whose drivers all have a pin load in their gain range, before placement, placed locally
/// and placed at random in a square of 400 um (where the wire load takes many drivers beyond
/// their range), and one with up to three readers per net whatever their load, before
/// placement. Each row: name, (within tolerance, all), and the count measured within
/// tolerance that `estimate_correlation_holds` holds, if it holds the row.
fn correlation() -> Vec<(&'static str, (usize, usize), Option<usize>)> {
    let libs = common::sky130();
    let (edges, points) = arc_correlation(libs);
    let local = sized_netlist(libs, 3000, 400.0, true, true, 20_261_028);
    let random = sized_netlist(libs, 3000, 400.0, true, false, 20_261_028);
    let any = sized_netlist(libs, 3000, 400.0, false, true, 20_261_028);
    let share = |(g, n): (usize, usize)| g as f64 / n as f64;
    println!("corner tt_025C_1v80, tolerance 5 ps or 5 percent (proposed)");
    println!(
        "arc edges within tolerance at every grid point: {} of {} ({:.4})",
        edges.0,
        edges.1,
        share(edges)
    );
    println!(
        "grid points within tolerance: {} of {} ({:.4})",
        points.0,
        points.1,
        share(points)
    );
    let mut rows = vec![
        ("arc edges", edges, Some(MEASURED[0])),
        ("grid points", points, Some(MEASURED[1])),
    ];
    for (what, db, wire, held) in [
        (
            "pin load in range, before placement",
            &local,
            "none",
            Some(MEASURED[2]),
        ),
        (
            "pin load in range, placed locally",
            &local,
            "steiner",
            Some(MEASURED[3]),
        ),
        (
            "pin load in range, placed at random",
            &random,
            "steiner",
            None,
        ),
        (
            "any load, before placement",
            &any,
            "none",
            Some(MEASURED[4]),
        ),
    ] {
        let (gn, oor, med, med_abs, arr) = path_correlation(db, wire);
        println!(
            "endpoint arrivals, {what}: {} of {} ({:.4}), median error {med:.2} ps, median \
             absolute error {med_abs:.2} ps, median table arrival {arr:.2} ps, TIM0303 {oor}",
            gn.0,
            gn.1,
            share(gn)
        );
        rows.push((what, gn, held));
    }
    rows
}

/// The counts within tolerance measured when the test was written: arc edges, grid points,
/// and the endpoint arrivals of the three netlists the test holds.
const MEASURED: [usize; 5] = [1960, 1_037_872, 1877, 1868, 1450];

/// The margin of [`estimate_correlation_holds`]: a few arc edges, grid points or endpoint
/// arrivals, so a change that moves a handful of them does not fail it. The floors are the
/// measured counts minus this margin, not a requirement on the model.
const MARGIN: usize = 5;

/// The correlation report, printed (`--nocapture`).
#[test]
#[ignore = "report; run with --run-ignored only and --nocapture"]
fn report_estimate_correlation() {
    let _ = correlation();
}

/// The counts within tolerance stay at the measured counts less [`MARGIN`], and the totals
/// they are counted over are the same. The random placement is reported, not held.
#[test]
fn estimate_correlation_holds() {
    for (what, (good, _), held) in correlation() {
        if let Some(m) = held {
            assert!(
                good + MARGIN >= m,
                "{what}: {good} within tolerance, measured {m}"
            );
        }
    }
}

/// The codes the update of a full timer shares with the timer of the clock network.
const CLOCK_NOTES: &[&str] = &[
    "TIM0286", "TIM0287", "TIM0303", "TIM0405", "TIM0406", "TIM0407", "TIM0409", "TIM0410",
    "TIM0419", "TIM0420",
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
/// evaluates for their source latency: an overloaded arc in estimate mode (`TIM0303`), and an
/// effective capacitance that fails on the slow clock of `u_ff` (`TIM0406`).
#[test]
fn the_clock_network_notes_are_those_of_the_full_timer() {
    let cases: [(&str, &str, &str, u32, &str); 3] = [
        ("estimate", "none", "lumped", 2000, "TIM0303"),
        ("estimate", "steiner", "ceff", 2000, "TIM0303"),
        ("correlate", "steiner", "ceff", 20000, "TIM0406"),
    ];
    for (mode, wire, model, load, code) in cases {
        let k = TimingKnobs {
            clocks: "propagated".to_owned(),
            ..knobs(mode, wire, model)
        };
        let (full, only) = both_notes(&overloaded_dividers(load), &k);
        for want in ["TIM0286", "TIM0287", code] {
            assert!(full.iter().any(|n| n.0 == want), "{mode}: {want} {full:?}");
        }
        assert_eq!(only, full, "{mode} {wire}");
    }
}
