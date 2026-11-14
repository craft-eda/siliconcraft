//! Tests of `cells::functional_module`: Liberty cell functions blasted into model modules.
//!
//! The sky130 tests read the library from `SC_SKY130_HD` (set by `nix develop`). The truth
//! tables are checked against `Eval`, an evaluator of the Liberty function string written
//! here from the operator table of the Liberty Reference Manual R-2020.09, p. 248; it shares
//! no code with the crate under test (not even the expression parser).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::type_complexity,
    reason = "test code: a failed unwrap is the failure"
)]

mod latch;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::{Encoding, XLit};
use sc_equiv_model::cells::{CellLib, ModuleCache, from_liberty, functional_module};
use sc_equiv_model::ir::{Dir, Edge, Model, Module, ModuleId, Op};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
use sc_equiv_model::verify::verify;

// ---- the library --------------------------------------------------------------------------

fn sky() -> &'static (CellLib, Vec<(String, String)>) {
    static L: OnceLock<(CellLib, Vec<(String, String)>)> = OnceLock::new();
    L.get_or_init(|| {
        let dir = std::env::var_os("SC_SKY130_HD").expect("SC_SKY130_HD is set by nix develop");
        let path = std::path::PathBuf::from(dir).join("sky130_fd_sc_hd__tt_025C_1v80.lib");
        let bytes = std::fs::read(&path).unwrap();
        let (lib, _) = sc_io::liberty::read(&bytes, "sky130.lib").unwrap();
        // The function and three_state text of every output pin, by (cell, pin), for the
        // independent evaluator.
        let mut texts = Vec::new();
        for c in &lib.cells {
            for p in &c.pins {
                if let Some(f) = &p.function {
                    texts.push((format!("{}/{}", c.name, p.name), f.value.clone()));
                }
            }
        }
        (from_liberty(&lib).unwrap(), texts)
    })
}

fn lib_of(text: &str) -> CellLib {
    let (lib, _) = sc_io::liberty::read(text.as_bytes(), "t.lib").unwrap();
    from_liberty(&lib).unwrap()
}

fn codes(d: &[Diagnostic]) -> Vec<(&str, &str)> {
    d.iter()
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .collect()
}

fn refused(lib: &CellLib, cell: &str, code: &str, needle: &str) {
    let d = functional_module(lib, cell).expect_err(cell);
    assert!(
        d.len() == 1 && d[0].code().as_str() == code && d[0].message.contains(needle),
        "{cell}: expected {code} with `{needle}`, found {:?}",
        codes(&d)
    );
}

// ---- an independent evaluator of Liberty function strings ---------------------------------

/// Recursive descent over the text. Grammar from the operator table (p. 248): inversion first
/// (prefix `!`, postfix `'`), then `^`, then and (`&`, `*`, a space), then or (`+`, `|`).
struct Eval<'a> {
    s: &'a [u8],
    i: usize,
    env: &'a BTreeMap<String, bool>,
}

impl Eval<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i] == b' ' {
            self.i += 1;
        }
    }
    fn or(&mut self) -> bool {
        let mut v = self.and();
        loop {
            self.ws();
            match self.s.get(self.i) {
                Some(b'+' | b'|') => {
                    self.i += 1;
                    let r = self.and();
                    v |= r;
                }
                _ => return v,
            }
        }
    }
    fn and(&mut self) -> bool {
        let mut v = self.xor();
        loop {
            self.ws();
            match self.s.get(self.i) {
                Some(b'*' | b'&') => {
                    self.i += 1;
                    let r = self.xor();
                    v &= r;
                }
                // A space between operands is an and.
                Some(c) if c.is_ascii_alphanumeric() || matches!(c, b'!' | b'(' | b'_') => {
                    let r = self.xor();
                    v &= r;
                }
                _ => return v,
            }
        }
    }
    fn xor(&mut self) -> bool {
        let mut v = self.not();
        loop {
            self.ws();
            if self.s.get(self.i) == Some(&b'^') {
                self.i += 1;
                let r = self.not();
                v ^= r;
            } else {
                return v;
            }
        }
    }
    fn not(&mut self) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&b'!') {
            self.i += 1;
            return !self.not();
        }
        let mut v = self.atom();
        while self.s.get(self.i) == Some(&b'\'') {
            self.i += 1;
            v = !v;
        }
        v
    }
    fn atom(&mut self) -> bool {
        self.ws();
        if self.s[self.i] == b'(' {
            self.i += 1;
            let v = self.or();
            self.ws();
            assert_eq!(self.s[self.i], b')');
            self.i += 1;
            return v;
        }
        let st = self.i;
        while self.i < self.s.len()
            && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_')
        {
            self.i += 1;
        }
        let w = std::str::from_utf8(&self.s[st..self.i]).unwrap();
        match w {
            "0" => false,
            "1" => true,
            _ => *self
                .env
                .get(w)
                .unwrap_or_else(|| panic!("no value for `{w}`")),
        }
    }
}

fn liberty_eval(text: &str, env: &BTreeMap<String, bool>) -> bool {
    let mut e = Eval {
        s: text.as_bytes(),
        i: 0,
        env,
    };
    let v = e.or();
    e.ws();
    assert_eq!(e.i, text.len(), "trailing text in `{text}`");
    v
}

// ---- a harness over the AIG -------------------------------------------------------------

struct Sim {
    aig: sc_equiv_model::aig::Aig,
    outs: Vec<(String, Vec<XLit>)>,
    /// The drive literal of an output port, when a three-state driver drives it.
    drives: BTreeMap<String, XLit>,
    inputs: Vec<String>,
}

fn sim(m: &Module, clock: &ClockSpec, enc: Encoding) -> Result<Sim, String> {
    let model = Model {
        modules: vec![m.clone()],
        top: ModuleId(0),
        side_conditions: Vec::new(),
        wires: std::collections::BTreeMap::new(),
    };
    verify(&model).map_err(|d| format!("verify: {:?}", codes(&d)))?;
    let rules = Rules::exact();
    let fmt = |d: Vec<Diagnostic>| format!("{:?}", codes(&d));
    let nets = clock_nets_with(&model, clock, &rules).map_err(fmt)?;
    let mut b = AigBuilder::new();
    let blasted = one_clock(&model, &nets, enc, &rules, &mut b).map_err(fmt)?;
    let clk_name = match clock {
        ClockSpec::One { port, .. } => Some(port.as_str()),
        ClockSpec::None => None,
    };
    let inputs = m
        .ports
        .iter()
        .filter(|p| p.dir == Dir::In && Some(p.name.to_string().as_str()) != clk_name)
        .map(|p| p.name.to_string())
        .collect();
    let mut outs = Vec::new();
    let mut drives = BTreeMap::new();
    for p in m.ports.iter().filter(|p| p.dir == Dir::Out) {
        outs.push((p.name.to_string(), blasted.sigs[&p.sig].clone()));
        if let Some(d) = blasted.drives.get(&p.sig) {
            drives.insert(p.name.to_string(), d[0]);
        }
    }
    Ok(Sim {
        aig: b.finish().map_err(|e| e.to_string())?,
        outs,
        drives,
        inputs,
    })
}

/// Per step, per output: `Some(bit)` or `None` for x. `init` is the start value of every
/// free latch. The drive of a three-state output is in the entry `<pin>.drive`.
fn run(s: &Sim, init: bool, steps: &[BTreeMap<&str, bool>]) -> Vec<BTreeMap<String, Option<bool>>> {
    let init: Vec<bool> = s
        .aig
        .latches()
        .iter()
        .map(|l| match l.init {
            Init::One => true,
            Init::Zero => false,
            Init::Free => init,
        })
        .collect();
    let steps: Vec<Vec<bool>> = steps
        .iter()
        .map(|st| s.inputs.iter().map(|n| st[n.as_str()]).collect())
        .collect();
    let trace = Trace {
        init,
        steps: steps.clone(),
    };
    trace.check_shape(&s.aig).unwrap();
    let ev = eval(&s.aig, &trace);
    (0..steps.len())
        .map(|t| {
            let mut row = BTreeMap::new();
            for (n, bits) in &s.outs {
                let b = &bits[0];
                row.insert(n.clone(), (!ev.value(t, b.x)).then(|| ev.value(t, b.v)));
            }
            for (n, d) in &s.drives {
                row.insert(
                    format!("{n}.drive"),
                    (!ev.value(t, d.x)).then(|| ev.value(t, d.v)),
                );
            }
            row
        })
        .collect()
}

fn step<'a>(kv: &[(&'a str, bool)]) -> BTreeMap<&'a str, bool> {
    kv.iter().copied().collect()
}

// ---- every sky130 cell ----------------------------------------------------------------------

/// The ibex-small netlist (`out/designs/ibex-small/netlist.v`) is a build product and is not in
/// the repository, so the test covers every cell of the library, a superset of the cells that
/// the netlist uses (`bench/reference/synth.toml` lists the library and its `dont_use` cells).
#[test]
fn every_sky130_cell_builds_and_verifies_or_is_refused_for_a_stated_reason() {
    let (lib, _) = sky();
    let mut built = 0;
    let mut flops = 0;
    let mut gates_or_empty = 0;
    let mut latches = 0;
    let mut refused_both = Vec::new();
    let mut refused_other = Vec::new();
    for c in lib.cells() {
        match functional_module(lib, &c.name) {
            Ok(Some(m)) => {
                verify(&Model {
                    modules: vec![m.clone()],
                    top: ModuleId(0),
                    side_conditions: Vec::new(),
                    wires: std::collections::BTreeMap::new(),
                })
                .unwrap_or_else(|d| panic!("{}: {:?}", c.name, codes(&d)));
                assert_eq!(m.name, c.name);
                // One port per input or output pin, in file order, one bit each.
                let ports: Vec<_> = m
                    .ports
                    .iter()
                    .map(|p| (p.name.to_string(), p.dir))
                    .collect();
                let (mut ports, mut pins) = (ports, c.pins.clone());
                ports.sort();
                pins.sort();
                assert_eq!(ports, pins, "{}", c.name);
                flops += m.regs.len();
                latches += m.latches.len();
                built += 1;
            }
            Ok(None) => gates_or_empty += 1,
            Err(d) => {
                assert_eq!(d.len(), 1, "{}", c.name);
                let code = d[0].code().as_str();
                if code == "EQV0338" {
                    refused_both.push(c.name.clone());
                } else {
                    refused_other.push((c.name.clone(), code.to_owned()));
                }
            }
        }
    }
    eprintln!(
        "built {built}, flops {flops}, latches {latches}, none {gates_or_empty}, other {refused_other:?}"
    );
    // The cells that every synthesized netlist of the benchmark uses build.
    for name in [
        "inv_1", "nand2_1", "nor2_1", "xor2_1", "xnor2_1", "mux2_1", "a21oi_1", "o21ai_0",
        "a22o_1", "and3_1", "or4_1", "dfxtp_1", "dfrtp_1", "dfstp_1", "edfxtp_1", "buf_1",
        "conb_1", "ebufn_1", "einvp_1", "fa_1", "ha_1", "maj3_1", "mux4_1", "sdfxtp_1", "dlxtn_1",
        "dlxtp_1", "dlrtp_1",
    ] {
        let full = format!("sky130_fd_sc_hd__{name}");
        assert!(
            matches!(functional_module(lib, &full), Ok(Some(_))),
            "{full}: {:?}",
            functional_module(lib, &full).err().map(|d| codes(&d)
                .iter()
                .map(|(c, m)| format!("{c} {m}"))
                .collect::<Vec<_>>())
        );
    }
    // Every cell builds or is empty: `clear_preset_var1 : H` and `var2 : L` (Table 10, p. 158)
    // on the 6 flops with both `clear` and `preset` build per Table 11 (p. 161), so none is
    // refused. The 18 latch cells build, one model latch each. Counts read from a run of this
    // test (`built 410, flops 45, latches 18, none 18, other []`).
    assert!(
        refused_other.is_empty(),
        "refused for another reason: {refused_other:?}"
    );
    assert_eq!(refused_both.len(), 0, "{refused_both:?}");
    assert_eq!((built, flops, latches, gates_or_empty), (410, 45, 18, 18));
}

#[test]
fn clock_gates_and_fillers_need_no_module() {
    let (lib, _) = sky();
    for n in ["dlclkp_1", "sdlclkp_1", "decap_3", "diode_2"] {
        let full = format!("sky130_fd_sc_hd__{n}");
        assert!(matches!(functional_module(lib, &full), Ok(None)), "{full}");
    }
    refused(lib, "no_such_cell", "EQV0336", "has no cell");
}

#[test]
fn combinational_cells_match_an_independent_evaluation_of_their_function() {
    let (lib, texts) = sky();
    let texts: BTreeMap<&str, &str> = texts
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut cells = 0;
    let mut rows = 0;
    for c in lib.cells() {
        let logic = lib.logic(&c.name).unwrap();
        if logic.seq.is_some()
            || logic.outputs.is_empty()
            || logic
                .outputs
                .iter()
                .any(|o| o.three_state.is_some() || o.function.is_none())
            || c.clock_gate.is_some()
        {
            continue;
        }
        let Ok(Some(m)) = functional_module(lib, &c.name) else {
            continue;
        };
        let ins: Vec<&str> = c
            .pins
            .iter()
            .filter(|p| p.1 == Dir::In)
            .map(|p| p.0.as_str())
            .collect();
        assert!(ins.len() <= 8, "{}", c.name);
        for enc in [Encoding::Dual, Encoding::Two] {
            let s = sim(&m, &ClockSpec::None, enc).unwrap_or_else(|e| panic!("{}: {e}", c.name));
            let steps: Vec<_> = (0..1u32 << ins.len())
                .map(|a| {
                    ins.iter()
                        .enumerate()
                        .map(|(i, n)| (*n, a >> i & 1 == 1))
                        .collect::<Vec<_>>()
                })
                .collect();
            let got = run(
                &s,
                false,
                &steps.iter().map(|s| step(s)).collect::<Vec<_>>(),
            );
            for (st, row) in steps.iter().zip(&got) {
                let env: BTreeMap<String, bool> =
                    st.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect();
                for (pin, _) in c.pins.iter().filter(|p| p.1 == Dir::Out) {
                    let want = liberty_eval(texts[format!("{}/{pin}", c.name).as_str()], &env);
                    assert_eq!(
                        row[pin],
                        Some(want),
                        "{} pin {pin} inputs {st:?} ({enc:?})",
                        c.name
                    );
                    rows += 1;
                }
            }
        }
        cells += 1;
    }
    eprintln!("{cells} combinational cells, {rows} rows");
    assert!(cells > 250, "{cells}");
}

// ---- x --------------------------------------------------------------------------------------

#[test]
fn a_flop_starts_free_in_both_encodings() {
    let (lib, _) = sky();
    let m = functional_module(lib, "sky130_fd_sc_hd__dfxtp_1")
        .unwrap()
        .unwrap();
    let clk = ClockSpec::One {
        port: "CLK".into(),
        edge: Edge::Pos,
    };
    let steps = [
        step(&[("D", true)]),
        step(&[("D", false)]),
        step(&[("D", false)]),
    ];
    // Dual: the free start (x rail 0) is what the trace gives.
    let dual = sim(&m, &clk, Encoding::Dual).unwrap();
    for start in [false, true] {
        assert_eq!(
            run(&dual, start, &steps)
                .iter()
                .map(|r| r["Q"])
                .collect::<Vec<_>>(),
            [Some(start), Some(true), Some(false)]
        );
    }
    // Two-valued: the free initial value is what the trace gives.
    let two = sim(&m, &clk, Encoding::Two).unwrap();
    assert_eq!(run(&two, true, &steps)[0]["Q"], Some(true));
    assert_eq!(run(&two, false, &steps)[0]["Q"], Some(false));
}

// ---- flip-flops: clear, preset and next_state -------------------------------------------------

const FF: &str = r#"
library (t) {
  cell (DFF) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; }
  }
  cell (DFFR) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; }
  }
  cell (DFFS) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; preset : "!SB"; }
  }
  cell (DFFH) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : H; clear_preset_var2 : L; }
  }
  cell (DFFL) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : L; clear_preset_var2 : H; }
  }
  cell (DFFN) {
    pin (CLK_N) { direction : input; }
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "!CLK_N"; next_state : "D"; }
  }
  cell (DFFE) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (DE) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "(D&DE) | (IQ&!DE)"; }
  }
  cell (DFFQN) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQN, IQNN) { clocked_on : "CLK"; next_state : "!D"; }
  }
  cell (DFFLL) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : L; clear_preset_var2 : L; }
  }
  cell (DFFHH) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : H; clear_preset_var2 : H; }
  }
  cell (DFFXL) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : X; clear_preset_var2 : L; }
  }
  cell (DFFLX) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : L; clear_preset_var2 : X; }
  }
  cell (DFFHX) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : H; clear_preset_var2 : X; }
  }
  cell (DFFLLQ) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : L; clear_preset_var2 : L; }
  }
  cell (DFFXQ) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : X; }
  }
  cell (DFFHHQ) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : H; clear_preset_var2 : H; }
  }
  cell (DFFT) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : T; }
  }
  cell (DFFNOVAR1) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var2 : L; }
  }
  cell (DFFNOVAR2READ) {
    pin (CLK) { direction : input; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    pin (QN) { direction : output; function : "IQN"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : L; }
  }
}
"#;

fn pos() -> ClockSpec {
    ClockSpec::One {
        port: "CLK".into(),
        edge: Edge::Pos,
    }
}

/// The values of `out` after each step for the inputs `rows` (name, value) per step.
fn q_of(
    lib: &CellLib,
    cell: &str,
    clock: &ClockSpec,
    out: &str,
    rows: &[Vec<(&str, bool)>],
) -> Vec<Option<bool>> {
    let m = functional_module(lib, cell).unwrap().unwrap();
    let s = sim(&m, clock, Encoding::Two).unwrap_or_else(|e| panic!("{cell}: {e}"));
    let steps: Vec<_> = rows.iter().map(|r| step(r)).collect();
    run(&s, false, &steps).iter().map(|r| r[out]).collect()
}

#[test]
fn clear_gives_zero_at_once_and_the_state_is_kept_after_it() {
    // Table 11, p. 161: clear active gives 0 without a clock edge.
    let lib = lib_of(FF);
    let r = |d, rb| vec![("D", d), ("RB", rb)];
    let got = q_of(
        &lib,
        "DFFR",
        &pos(),
        "Q",
        &[
            r(true, true),
            r(true, true),
            r(true, false),
            r(true, true),
            r(true, true),
        ],
    );
    // Step 0: initial 0 (free = false). Step 1 shows the captured 1. Step 2: clear is active, Q
    // is 0 in that step. Step 3: the stored value is 0 (clear loaded it). Step 4: D = 1 is in.
    assert_eq!(
        got,
        [
            Some(false),
            Some(true),
            Some(false),
            Some(false),
            Some(true)
        ]
    );
}

#[test]
fn preset_gives_one_at_once() {
    let lib = lib_of(FF);
    let r = |d, sb| vec![("D", d), ("SB", sb)];
    let got = q_of(
        &lib,
        "DFFS",
        &pos(),
        "Q",
        &[
            r(false, true),
            r(false, true),
            r(false, false),
            r(false, true),
            r(false, true),
        ],
    );
    assert_eq!(
        got,
        [
            Some(false),
            Some(false),
            Some(true),
            Some(true),
            Some(false)
        ]
    );
}

#[test]
fn next_state_may_read_the_state_variable() {
    let lib = lib_of(FF);
    let r = |d, de| vec![("D", d), ("DE", de)];
    let got = q_of(
        &lib,
        "DFFE",
        &pos(),
        "Q",
        &[
            r(true, true),
            r(false, false),
            r(false, false),
            r(false, true),
            r(false, true),
        ],
    );
    // D = 1 loaded (visible at step 1), held while DE = 0, then D = 0 loaded.
    assert_eq!(
        got,
        [Some(false), Some(true), Some(true), Some(true), Some(false)]
    );
}

#[test]
fn the_inverted_clock_is_a_falling_edge() {
    let lib = lib_of(FF);
    let m = functional_module(&lib, "DFFN").unwrap().unwrap();
    assert_eq!(m.regs[0].edge, Edge::Neg);
    let m = functional_module(&lib, "DFF").unwrap().unwrap();
    assert_eq!(m.regs[0].edge, Edge::Pos);
    // One-clock mode follows T18: a falling-edge cell is refused on a rising clock, accepted
    // on a falling one.
    let m = functional_module(&lib, "DFFN").unwrap().unwrap();
    let model = Model {
        modules: vec![m],
        top: ModuleId(0),
        side_conditions: Vec::new(),
        wires: std::collections::BTreeMap::new(),
    };
    let pos_clk = ClockSpec::One {
        port: "CLK_N".into(),
        edge: Edge::Pos,
    };
    let d = clock_nets_with(&model, &pos_clk, &Rules::exact())
        .and_then(|n| {
            one_clock(
                &model,
                &n,
                Encoding::Two,
                &Rules::exact(),
                &mut AigBuilder::new(),
            )
            .map(|_| ())
        })
        .unwrap_err();
    assert!(
        d.iter().any(|d| d.code().as_str() == "EQV0317"),
        "{:?}",
        codes(&d)
    );
    let neg = ClockSpec::One {
        port: "CLK_N".into(),
        edge: Edge::Neg,
    };
    let got = q_of(
        &lib,
        "DFFN",
        &neg,
        "Q",
        &[vec![("D", true)], vec![("D", false)], vec![("D", false)]],
    );
    assert_eq!(got, [Some(false), Some(true), Some(false)]);
}

#[test]
fn flops_with_clear_and_preset_build_table_11_values() {
    // Table 11, p. 161: clear alone gives variable1 0 and variable2 1; preset alone gives 1
    // and 0; both active give `clear_preset_var1`/`var2` (Table 10, p. 158) independently.
    // DFFH (`H`/`L`) and DFFL (`L`/`H`) of the `FF` fixture build, as do the sky130 cells
    // with both pins.
    let flib = lib_of(FF);
    let r = |d, rb, sb| vec![("D", d), ("RB", rb), ("SB", sb)];
    let rows = [
        r(false, false, true),  // clear alone
        r(false, true, false),  // preset alone
        r(false, false, false), // both active
    ];
    assert_eq!(
        q_of(&flib, "DFFH", &pos(), "Q", &rows),
        [Some(false), Some(true), Some(true)]
    );
    assert_eq!(
        q_of(&flib, "DFFH", &pos(), "QN", &rows),
        [Some(true), Some(false), Some(false)]
    );
    assert_eq!(
        q_of(&flib, "DFFL", &pos(), "Q", &rows),
        [Some(false), Some(true), Some(false)]
    );
    assert_eq!(
        q_of(&flib, "DFFL", &pos(), "QN", &rows),
        [Some(true), Some(false), Some(true)]
    );

    // sky130: `clear_preset_var1 : "H"`, `var2 : "L"` on every cell with both pins.
    // `dfbbp_1` clocks on the rising edge of `CLK`; `dfbbn_1` on the falling edge of `CLK_N`
    // (`clocked_on : "!CLK_N"`): both clock forms reach the same Table 11 values.
    let (lib, _) = sky();
    let rs = |d, rb, sb| vec![("D", d), ("RESET_B", rb), ("SET_B", sb)];
    let rows = [
        rs(false, false, true),
        rs(false, true, false),
        rs(false, false, false),
    ];
    let q = q_of(lib, "sky130_fd_sc_hd__dfbbp_1", &pos(), "Q", &rows);
    let qn = q_of(lib, "sky130_fd_sc_hd__dfbbp_1", &pos(), "Q_N", &rows);
    assert_eq!(q, [Some(false), Some(true), Some(true)], "dfbbp_1 Q");
    assert_eq!(qn, [Some(true), Some(false), Some(false)], "dfbbp_1 QN");
    let neg_clk_n = ClockSpec::One {
        port: "CLK_N".into(),
        edge: Edge::Neg,
    };
    let q = q_of(lib, "sky130_fd_sc_hd__dfbbn_1", &neg_clk_n, "Q", &rows);
    let qn = q_of(lib, "sky130_fd_sc_hd__dfbbn_1", &neg_clk_n, "Q_N", &rows);
    assert_eq!(q, [Some(false), Some(true), Some(true)], "dfbbn_1 Q");
    assert_eq!(qn, [Some(true), Some(false), Some(false)], "dfbbn_1 QN");
}

#[test]
fn variable2_that_must_hold_its_own_value_is_refused() {
    // With both controls active the two state variables take `clear_preset_var1` and
    // `clear_preset_var2` (Table 11, p. 161). When both release with no clock edge nothing
    // assigns variable2 again, so it keeps its own value. The model stores only variable1 and
    // reads variable2 as its complement, which is the held value only for (H,L) and (L,H)
    // (Table 10, p. 158). Every other pair is refused when an output reads variable2.
    // `DFFLL` is the shape of Example 19 (p. 162) with `Q` and `QN` both read.
    let flib = lib_of(FF);
    for (cell, pair) in [
        ("DFFLL", "(L, L)"),
        ("DFFHH", "(H, H)"),
        ("DFFXL", "(X, L)"),
        ("DFFLX", "(L, X)"),
        ("DFFHX", "(H, X)"),
    ] {
        let d = functional_module(&flib, cell).expect_err(cell);
        assert_eq!(d.len(), 1, "{cell}");
        assert_eq!(d[0].code().as_str(), "EQV0343", "{cell}");
        let want = format!(
            "the cell `{cell}`: has both `clear` and `preset` and an output reads the second \
             state variable `IQN`, which must hold its own value {pair} after both release; \
             only (H, L) and (L, H) leave it the complement of the first state variable"
        );
        assert_eq!(d[0].message, want, "{cell}");
    }
}

#[test]
fn variable1_only_cells_build_for_any_buildable_pair() {
    // Outputs that read only variable1 do not depend on variable2, so any pair of `L`, `H`,
    // `X` builds, and a missing `clear_preset_var2` too (as the real ASAP7 cell shows).
    let flib = lib_of(FF);
    for cell in ["DFFLLQ", "DFFHHQ", "DFFXQ"] {
        assert!(
            matches!(functional_module(&flib, cell), Ok(Some(_))),
            "{cell} must build"
        );
    }
    let r = |d, rb, sb| vec![("D", d), ("RB", rb), ("SB", sb)];
    let rows = [
        r(false, false, true),
        r(false, true, false),
        r(false, false, false),
    ];
    assert_eq!(
        q_of(&flib, "DFFLLQ", &pos(), "Q", &rows),
        [Some(false), Some(true), Some(false)]
    );
    assert_eq!(
        q_of(&flib, "DFFHHQ", &pos(), "Q", &rows),
        [Some(false), Some(true), Some(true)]
    );
}

#[test]
fn complementary_pairs_keep_variable2_the_complement_after_release() {
    // (H,L) and (L,H): the held variable2 equals `!variable1`, so QN is right after the
    // controls release with no clock edge (step 3 below, one step after the override).
    let flib = lib_of(FF);
    let r = |d, rb, sb| vec![("D", d), ("RB", rb), ("SB", sb)];
    let rows = [
        r(false, true, true),
        r(false, true, true),
        r(false, false, false),
        r(false, true, true),
        r(false, true, true),
    ];
    assert_eq!(q_of(&flib, "DFFH", &pos(), "QN", &rows)[3], Some(false));
    assert_eq!(q_of(&flib, "DFFL", &pos(), "QN", &rows)[3], Some(true));
}

#[test]
fn flops_with_clear_and_preset_refuse_what_the_model_cannot_build() {
    // `clear_preset_var1 : T` (toggle) needs the register's own current value from inside its
    // own override, which the model cannot express (Table 10, p. 158).
    let flib = lib_of(FF);
    refused(
        &flib,
        "DFFT",
        "EQV0338",
        "clear_preset_var1` is `T`, which reads the register's own current value",
    );
    // `clear_preset_var1` missing: always refused, since variable1 is the register's own
    // stored output.
    refused(
        &flib,
        "DFFNOVAR1",
        "EQV0338",
        "`clear_preset_var1` is not given",
    );
    // `clear_preset_var2` missing, but `QN` (variable2) is read: refused. (`DFFQN`-style cells
    // without a `QN`/variable2-reading output, and the real ASAP7 cell below, show the same
    // missing attribute builds fine when nothing reads variable2.)
    refused(
        &flib,
        "DFFNOVAR2READ",
        "EQV0338",
        "an output reads the second state variable `IQN`, but `clear_preset_var2` is not given",
    );
}

/// 9.2.2.4: both controls act without a clock edge, and (like a single asynchronous control,
/// `clear_gives_zero_at_once_and_the_state_is_kept_after_it` above) the override persists once
/// they release until a clock edge actually loads a new value. This is the property that
/// forced `Reg::async_rst`'s value to become a signal (#953): a model that kept a constant
/// could not express the computed Table 11 value at all, but a signal-valued one must still be
/// sticky, not just correct the instant both controls are read.
#[test]
fn the_combined_override_stays_after_it_releases_with_no_clock_edge() {
    let lib = lib_of(FF);
    let r = |d, rb, sb| vec![("D", d), ("RB", rb), ("SB", sb)];
    let got = q_of(
        &lib,
        "DFFH",
        &pos(),
        "Q",
        &[
            r(false, true, true),
            r(false, true, true),
            r(false, false, false),
            r(true, true, true),
            r(true, true, true),
        ],
    );
    // Step 2: both active, Q shows the override (H = 1) at once. Step 3: released, with no
    // clock edge during the active window the stored value is still the override, so Q stays
    // 1 although D is now 1 too (coincides, but the point is it does not fall back to the
    // pre-override 0). Step 4: a clock edge has now happened with no override active, so the
    // freshly captured D is what q_of's next step would show; this fixture keeps D at 1
    // throughout step 3 and 4 so the two cannot be told apart by value, see the next test for
    // the distinguishing form.
    assert_eq!(
        got,
        [Some(false), Some(false), Some(true), Some(true), Some(true)]
    );
}

/// As the previous test, but `D` changes after the override releases, so a stale (reverted to
/// the pre-override value) output and a freshly captured `D` would show different bits: proof
/// that step 3 above is the override persisting (sticky), not a coincidence of equal values.
#[test]
fn the_combined_override_release_is_distinguishable_from_a_fresh_capture() {
    let lib = lib_of(FF);
    let r = |d, rb, sb| vec![("D", d), ("RB", rb), ("SB", sb)];
    let got = q_of(
        &lib,
        "DFFH",
        &pos(),
        "Q",
        &[
            r(false, true, true),
            r(false, true, true),
            r(false, false, false),
            r(false, true, true),
            r(false, true, true),
        ],
    );
    // Step 3 (just released, no edge during the active window): still the override, 1, not the
    // stale pre-override 0. Step 4 (a real edge has now happened with D = 0 and no override):
    // the freshly captured D, 0.
    assert_eq!(
        got,
        [
            Some(false),
            Some(false),
            Some(true),
            Some(true),
            Some(false)
        ]
    );
}

#[test]
fn asap7_dffasrhqnx1_builds_and_qn_reads_variable1() {
    // The real ASAP7 cell `DFFASRHQNx1_ASAP7_75t_R`: `ff (IQN, IQNN)`, so variable1 is named
    // `IQN` and variable2 `IQNN` (the manual's position rule, p. 160: the first name in
    // `ff(...)` is variable1). Its only output pin is `QN`, with `function : "IQN"`, i.e. the
    // literal name of variable1, not `IQNN`: QN reads variable1 directly, not its complement,
    // which is why this build cannot tell variable1 from variable2 by value alone (both
    // `clear_preset_var1` and `var2` are `L`) and the structural fact (the function string
    // names variable1's own name) is the proof. `clear_preset_var2` is missing and `IQNN` is read by no
    // output, so the cell still builds (unlike `DFFNOVAR2READ`, whose `QN` output does read
    // variable2).
    let dir = std::env::var_os("SC_ASAP7").expect("SC_ASAP7 is set by nix develop");
    let path = std::path::PathBuf::from(dir).join("asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib");
    let bytes = std::fs::read(&path).unwrap();
    let (raw, _) = sc_io::liberty::read(&bytes, "asap7_seq.lib").unwrap();
    let lib = from_liberty(&raw).unwrap();
    let cell = "DFFASRHQNx1_ASAP7_75t_R";
    let m = functional_module(&lib, cell).unwrap_or_else(|d| panic!("{cell}: {:?}", codes(&d)));
    assert!(m.is_some(), "{cell} must build");
    let clk = ClockSpec::One {
        port: "CLK".into(),
        edge: Edge::Pos,
    };
    let r = |d, setn, resetn| vec![("D", d), ("SETN", setn), ("RESETN", resetn)];
    let rows = [
        r(true, true, true),  // step 0: free initial value (q_of's convention), not yet D
        r(true, false, true), // clear active (!SETN): QN = 0
        r(true, true, false), // preset active (!RESETN): QN = 1
        r(true, false, false), // both active: clear_preset_var1 = L, QN = 0
    ];
    let got = q_of(&lib, cell, &clk, "QN", &rows);
    assert_eq!(got, [Some(false), Some(false), Some(true), Some(false)]);
}

#[test]
fn an_inverted_next_state_flop_with_a_qn_only_output_captures_not_d() {
    // DFFQN mirrors the real ASAP7 cell `DFFASRHQNx1_ASAP7_75t_R`'s shape without clear or
    // preset: `ff (IQN, IQNN)`, `next_state : "!D"`, only a `QN` output, reading the first
    // state variable. `Build::expr` already handles `Expr::Not` generically, so this is
    // coverage of the shape, not a new code path; seen to fail by flipping the
    // expected sequence below to the un-inverted one (`[Some(false), Some(true), Some(false)]`),
    // which fails against the real fixture.
    let flib = lib_of(FF);
    let got = q_of(
        &flib,
        "DFFQN",
        &pos(),
        "QN",
        &[vec![("D", true)], vec![("D", false)], vec![("D", true)]],
    );
    assert_eq!(got, [Some(false), Some(false), Some(true)]);
}

// ---- three-state ------------------------------------------------------------------------------

#[test]
fn three_state_output_drives_while_the_condition_is_false() {
    let (lib, _) = sky();
    let m = functional_module(lib, "sky130_fd_sc_hd__ebufn_1")
        .unwrap()
        .unwrap();
    assert!(m.nodes.iter().any(|n| matches!(n.op, Op::Tristate { .. })));
    let s = sim(&m, &ClockSpec::None, Encoding::Two).unwrap();
    let rows = run(
        &s,
        false,
        &[
            step(&[("A", true), ("TE_B", false)]),
            step(&[("A", false), ("TE_B", false)]),
            step(&[("A", true), ("TE_B", true)]),
        ],
    );
    let z: Vec<_> = rows.iter().map(|r| r["Z.drive"]).collect();
    assert_eq!(
        z,
        [Some(true), Some(true), Some(false)],
        "driven while TE_B is 0"
    );
    assert_eq!(rows[0]["Z"], Some(true));
    assert_eq!(rows[1]["Z"], Some(false));
    // einvp: three_state is TE' (postfix not), function !A.
    let m = functional_module(lib, "sky130_fd_sc_hd__einvp_1")
        .unwrap()
        .unwrap();
    let s = sim(&m, &ClockSpec::None, Encoding::Two).unwrap();
    let rows = run(
        &s,
        false,
        &[
            step(&[("A", true), ("TE", true)]),
            step(&[("A", true), ("TE", false)]),
        ],
    );
    assert_eq!(
        (rows[0]["Z.drive"], rows[0]["Z"]),
        (Some(true), Some(false))
    );
    assert_eq!(rows[1]["Z.drive"], Some(false));
}

// ---- refusals ---------------------------------------------------------------------------------

#[test]
fn unsupported_cells_are_refused_with_their_code() {
    let lib = lib_of(
        r#"
library (t) {
  cell (TWO) {
    pin (C1) { direction : input; } pin (C2) { direction : input; } pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "C1"; clocked_on_also : "C2"; next_state : "D"; }
  }
  cell (GCLK) {
    pin (C) { direction : input; } pin (E) { direction : input; } pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "C&E"; next_state : "D"; }
  }
  cell (NOCLK) {
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { next_state : "D"; }
  }
  cell (QNNEXT) {
    pin (C) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "C"; next_state : "IQN"; }
  }
  cell (NOVAR) {
    pin (C) { direction : input; } pin (D) { direction : input; } pin (R) { direction : input; } pin (S) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "C"; next_state : "D"; clear : "R"; preset : "S"; }
  }
  cell (INOUT) {
    pin (A) { direction : input; } pin (IO) { direction : inout; }
    pin (Z) { direction : output; function : "A"; }
  }
  cell (INTERNAL) {
    pin (A) { direction : input; } pin (N) { direction : internal; }
    pin (Z) { direction : output; function : "A"; }
  }
  cell (NODIR) {
    pin (A) { direction : input; } pin (P) { capacitance : 1; }
    pin (Z) { direction : output; function : "A"; }
  }
  cell (UNK) {
    pin (A) { direction : input; }
    pin (Z) { direction : output; function : "A & VPWR"; }
  }
  cell (BAD) {
    pin (A) { direction : input; }
    pin (Z) { direction : output; function : "A &"; }
  }
  cell (HALF) {
    pin (A) { direction : input; }
    pin (Z) { direction : output; function : "A"; }
    pin (Y) { direction : output; }
  }
  cell (BUS) {
    bus (D) { bus_type : t4; direction : input; }
    pin (Z) { direction : output; function : "D[0]"; }
  }
  cell (BUSF) {
    pin (A) { direction : input; }
    bus (Q) { bus_type : t4; direction : output; function : "A"; }
  }
  cell (STT) {
    pin (A) { direction : input; }
    pin (Z) { direction : output; function : "A"; }
    statetable ("A", "M") { table : "H : - : H"; }
  }
  cell (FILLER) { pin (A) { direction : input; } }
  cell (PADBOX) { pin (I) { direction : input; } pin (PAD) { direction : inout; } pin (C) { direction : output; } }
  cell (PADINT) { pin (I) { direction : input; } pin (N) { direction : internal; } }
  cell (CONST) { pin (HI) { direction : output; function : "1"; } pin (LO) { direction : output; function : "0"; } }
}
"#,
    );
    refused(&lib, "TWO", "EQV0337", "clocked_on_also");
    refused(&lib, "GCLK", "EQV0337", "not a pin or the inverse of a pin");
    refused(&lib, "NOCLK", "EQV0337", "without `clocked_on`");
    refused(&lib, "QNNEXT", "EQV0337", "second state variable `IQN`");
    refused(&lib, "NOVAR", "EQV0338", "has both `clear` and `preset`");
    refused(&lib, "INOUT", "EQV0336", "direction `inout`");
    refused(&lib, "INTERNAL", "EQV0336", "direction `internal`");
    refused(&lib, "NODIR", "EQV0336", "direction `(none)`");
    refused(&lib, "UNK", "EQV0336", "names `VPWR`");
    refused(&lib, "BAD", "EQV0336", "function of pin `Z`");
    refused(&lib, "HALF", "EQV0336", "pin `Y` has no function");
    refused(&lib, "BUS", "EQV0336", "bus");
    // A function on the bus itself: the cell is no black box either.
    refused(
        &lib,
        "BUSF",
        "EQV0336",
        "a function and a bus or bundle group",
    );
    refused(&lib, "STT", "EQV0336", "statetable");
    assert!(functional_module(&lib, "FILLER").unwrap().is_none());
    // An `inout` pin of a cell without a function makes it a black box with a wire pin; any
    // other direction that is not input or output still refuses.
    assert!(functional_module(&lib, "PADBOX").unwrap().is_none());
    assert_eq!(lib.get("PADBOX").unwrap().inouts, vec!["PAD".to_owned()]);
    assert!(lib.is_inout("PADBOX", "PAD") && !lib.is_inout("PADBOX", "I"));
    refused(&lib, "PADINT", "EQV0336", "direction `internal`");
    // Constants: no inputs, outputs from constant nodes.
    let m = functional_module(&lib, "CONST").unwrap().unwrap();
    let s = sim(&m, &ClockSpec::None, Encoding::Dual).unwrap();
    let rows = run(&s, false, &[BTreeMap::new()]);
    assert_eq!((rows[0]["HI"], rows[0]["LO"]), (Some(true), Some(false)));
}

#[test]
fn a_library_without_liberty_data_has_no_function() {
    let lib = CellLib::from_cells(vec![sc_equiv_model::cells::CellInfo {
        name: "X".into(),
        pins: vec![("A".into(), Dir::In)],
        inouts: Vec::new(),
        clock_gate: None,
    }]);
    assert!(functional_module(&lib, "X").unwrap().is_none());
}

// ---- the cache ----------------------------------------------------------------------------------

#[test]
fn the_cache_builds_each_cell_once() {
    let (lib, _) = sky();
    let mut cache = ModuleCache::new(lib);
    let a = std::ptr::from_ref(cache.get("sky130_fd_sc_hd__nand2_1").unwrap().unwrap());
    for _ in 0..1000 {
        let b = std::ptr::from_ref(cache.get("sky130_fd_sc_hd__nand2_1").unwrap().unwrap());
        assert_eq!(a, b);
    }
    assert_eq!(cache.built(), 1);
    assert!(cache.get("sky130_fd_sc_hd__no_such_cell").is_err());
    assert!(cache.get("sky130_fd_sc_hd__no_such_cell").is_err());
    assert_eq!(cache.built(), 2);
}

/// Every operator of Table 19 (p. 248), including the ones sky130 does not use (`^`, the
/// postfix `'`, `*`, `+`, a space), against the independent evaluator on all inputs.
#[test]
fn every_liberty_operator_matches_the_independent_evaluator() {
    let funcs = [
        "A ^ B",
        "(A ^ B)'",
        "A B + C'",
        "!A*B + C | D",
        "A ^ B & C",
        "A & B ^ C + D",
        "!(A + B) ^ C'",
        "A'B'",
        "A + 1",
        "B * 0 + A",
    ];
    for f in funcs {
        let text = format!(
            "library (t) {{ cell (X) {{ pin (A) {{ direction : input; }} pin (B) {{ direction : input; }} \
             pin (C) {{ direction : input; }} pin (D) {{ direction : input; }} \
             pin (Z) {{ direction : output; function : \"{f}\"; }} }} }}"
        );
        let lib = lib_of(&text);
        let m = functional_module(&lib, "X").unwrap().unwrap();
        let s = sim(&m, &ClockSpec::None, Encoding::Two).unwrap();
        let rows: Vec<Vec<(&str, bool)>> = (0..16u32)
            .map(|a| {
                ["A", "B", "C", "D"]
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (*n, a >> i & 1 == 1))
                    .collect()
            })
            .collect();
        let got = run(&s, false, &rows.iter().map(|r| step(r)).collect::<Vec<_>>());
        for (r, g) in rows.iter().zip(&got) {
            let env = r.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect();
            assert_eq!(g["Z"], Some(liberty_eval(f, &env)), "{f} at {r:?}");
        }
    }
}

#[test]
fn asap7_sequential_cells_all_build_and_none_needs_a_held_variable2() {
    // Every cell of the ASAP7 sequential library builds or has no function; none is refused
    // with `EQV0338` or `EQV0343`.
    let dir = std::env::var_os("SC_ASAP7").expect("SC_ASAP7 is set by nix develop");
    let path = std::path::PathBuf::from(dir).join("asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib");
    let bytes = std::fs::read(&path).unwrap();
    let (raw, _) = sc_io::liberty::read(&bytes, "asap7_seq.lib").unwrap();
    let lib = from_liberty(&raw).unwrap();
    let (mut built, mut flops, mut latches, mut empty) = (0, 0, 0, 0);
    let mut refused = Vec::new();
    for c in lib.cells() {
        match functional_module(&lib, &c.name) {
            Ok(Some(m)) => {
                built += 1;
                flops += m.regs.len();
                latches += m.latches.len();
            }
            Ok(None) => empty += 1,
            Err(d) => refused.push((c.name.clone(), d[0].code().as_str().to_owned())),
        }
    }
    eprintln!(
        "asap7 seq: built {built}, flops {flops}, latches {latches}, none {empty}, refused {refused:?}"
    );
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!((built, flops, latches, empty), (23, 17, 6, 10));
}
