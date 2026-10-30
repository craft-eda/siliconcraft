//! Sequential mapping: the flops, latches and clock gates of the Bit IR go to library cells.
//!
//! [`map_seq`] runs before the combinational cover. It picks a cell for each element of a
//! module, adds the logic the cell does not have to the Bit IR (the enable multiplexer, the
//! synchronous set or reset), and returns the literal that drives each input pin of the cell.
//! The cover then maps all of it: [`SeqMap::demands`] lists the literals to cover, in place of
//! the control literals of the elements (see `cover_demands`). A complemented pin literal
//! is the inverter on a control, which the cover prices and places.
//!
//! The element itself is not changed. Its semantics are the reference of the tests:
//!
//! - a `dff` takes the value of its asynchronous control while that is active, else at the
//!   active clock edge the value of its synchronous control while that is active, else `d`
//!   when its enable is active, else it keeps its value;
//! - a `latch` takes `d` while its enable is active, else it keeps its value;
//! - a `clock_gate` gives `clk & latch(en | te)`, the latch transparent while `clk` is 0.
//!
//! A control is active while its literal is 1, so the polarity is the complement bit.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;

use sc_bit::{
    BIT0002, BModuleId, BitIr, CutPoint, Lit, MAX_NODES, NodeId, NodeKind, SeqId, SeqInfo, SetReset,
};
use sc_check::comb_cut;
use sc_core::id::{DpRegionId, LibCellId};
use sc_db::library::{ClockGate, FnVar, Function, GateEdge, GateTest};

use crate::codes::{SYN0402, SYN0403, SYN0404, SYN0406};
use crate::matchlib::{MatchLib, SeqCell};

/// The literal that drives one input pin of a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinBind {
    /// The index of the pin in `Master::pins`.
    pub pin: u16,
    /// The literal that drives it. A constant is a constant literal; the tie cell comes later.
    pub lit: Lit,
}

/// The cell of one element and what drives its pins.
#[derive(Clone, Debug, PartialEq)]
pub struct SeqBinding {
    /// The element.
    pub seq: SeqId,
    /// The cell.
    pub cell: LibCellId,
    /// The area of the cell in square microns.
    pub area: f64,
    /// The input pins with their literals, ascending by pin index. Every input pin of the cell
    /// that a function needs is here, also the ones tied to a constant.
    pub pins: Vec<PinBind>,
    /// The output pin that carries the stored value, the value of the node of the element.
    pub q: u16,
}

/// The cells of the elements of one module.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeqMap {
    /// One binding per element, ascending by element.
    pub bindings: Vec<SeqBinding>,
    /// The notes of the mapping (`SYN0402`).
    pub notes: Vec<Diagnostic>,
}

impl SeqMap {
    /// The binding of an element, if it is mapped.
    #[must_use]
    pub fn binding(&self, seq: SeqId) -> Option<&SeqBinding> {
        self.bindings
            .binary_search_by_key(&seq.raw(), |b| b.seq.raw())
            .ok()
            .map(|i| &self.bindings[i])
    }

    /// The total area of the cells, in square microns.
    #[must_use]
    pub fn area(&self) -> f64 {
        self.bindings.iter().map(|b| b.area).sum()
    }

    /// The literals the combinational cover must implement: the outputs of `comb_cut`, except
    /// the pins of the mapped elements, then the literal of every pin of every binding, in
    /// element order.
    #[must_use]
    pub fn demands(&self, ir: &BitIr, m: BModuleId) -> Vec<Lit> {
        self.demands_with(ir, m, |_, l| l)
    }

    /// As [`SeqMap::demands`], with `adjust` applied to every output of `comb_cut` that stays
    /// (the netlist uses it for the enable pin of a three-state cell that is active low).
    #[must_use]
    pub fn demands_with(
        &self,
        ir: &BitIr,
        m: BModuleId,
        adjust: impl Fn(&CutPoint, Lit) -> Lit,
    ) -> Vec<Lit> {
        let mut out: Vec<Lit> = comb_cut(ir, m)
            .outputs
            .into_iter()
            .filter(
                |(p, _)| !matches!(p, CutPoint::Seq { seq, .. } if self.binding(*seq).is_some()),
            )
            .map(|(p, l)| adjust(&p, l))
            .collect();
        out.extend(
            self.bindings
                .iter()
                .flat_map(|b| b.pins.iter().map(|p| p.lit)),
        );
        out
    }
}

// ---- what a cell is --------------------------------------------------------------------------

/// A one-pin condition: the pin is active at the level `high`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Level {
    pub(crate) pin: u16,
    pub(crate) high: bool,
}

/// The pin that is the only variable of `f`, and the level at which `f` is true.
fn level_of(f: &Function) -> Option<Level> {
    let Function::TruthTable { vars, bits } = f else {
        return None;
    };
    let [FnVar::Pin(pin)] = vars.as_slice() else {
        return None;
    };
    match bits & 3 {
        2 => Some(Level {
            pin: *pin,
            high: true,
        }),
        1 => Some(Level {
            pin: *pin,
            high: false,
        }),
        _ => None,
    }
}

/// How a flop loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Load {
    /// `d` at every active edge.
    Plain { d: u16 },
    /// `d` at an active edge while the enable pin is at `en.high`, else the stored value.
    Enable { d: u16, en: Level },
}

fn load_of(f: &Function) -> Option<Load> {
    let Function::TruthTable { vars, bits } = f else {
        return None;
    };
    match vars.as_slice() {
        [FnVar::Pin(d)] if bits & 3 == 2 => Some(Load::Plain { d: *d }),
        [_, _, _] => {
            let state = vars.iter().position(|v| *v == FnVar::State(0))?;
            let pins: Vec<(usize, u16)> = vars
                .iter()
                .enumerate()
                .filter_map(|(i, v)| match v {
                    FnVar::Pin(p) => Some((i, *p)),
                    FnVar::State(_) => None,
                })
                .collect();
            let [(di, d), (ei, e)] = pins.as_slice() else {
                return None;
            };
            for (di, d, ei, e) in [(*di, *d, *ei, *e), (*ei, *e, *di, *d)] {
                for high in [true, false] {
                    let ok = (0..8u32).all(|r| {
                        let bit = |i: usize| r >> i & 1 == 1;
                        let want = if bit(ei) == high { bit(di) } else { bit(state) };
                        bits >> r & 1 == u64::from(want)
                    });
                    if ok {
                        return Some(Load::Enable {
                            d,
                            en: Level { pin: e, high },
                        });
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FlopShape {
    pub(crate) cell: LibCellId,
    pub(crate) area: f64,
    pub(crate) q: u16,
    pub(crate) clk: Level,
    pub(crate) load: Load,
    pub(crate) clear: Option<Level>,
    pub(crate) preset: Option<Level>,
}

pub(crate) fn flop_shape(c: &SeqCell) -> Option<FlopShape> {
    let s = &c.seq;
    // A second clock condition (a two-stage flip-flop) is not read: no guess of one edge.
    if s.clocked_on_also.is_some() {
        return None;
    }
    let opt = |f: &Option<Function>| -> Option<Option<Level>> {
        match f {
            None => Some(None),
            Some(f) => level_of(f).map(Some),
        }
    };
    Some(FlopShape {
        cell: c.cell,
        area: c.area,
        q: c.q_pin?,
        clk: level_of(s.clocked_on.as_ref()?)?,
        load: load_of(s.next_state.as_ref()?)?,
        clear: opt(&s.clear)?,
        preset: opt(&s.preset)?,
    })
}

#[derive(Clone, Debug)]
pub(crate) struct LatchShape {
    pub(crate) cell: LibCellId,
    pub(crate) area: f64,
    pub(crate) q: u16,
    pub(crate) gate: Level,
    pub(crate) d: u16,
}

pub(crate) fn latch_shape(c: &SeqCell) -> Option<LatchShape> {
    let s = &c.seq;
    if s.clear.is_some() || s.preset.is_some() {
        return None;
    }
    let Load::Plain { d } = load_of(s.next_state.as_ref()?)? else {
        return None;
    };
    Some(LatchShape {
        cell: c.cell,
        area: c.area,
        q: c.q_pin?,
        gate: level_of(s.clocked_on.as_ref()?)?,
        d,
    })
}

#[derive(Clone, Debug)]
pub(crate) struct GateShape {
    pub(crate) cell: LibCellId,
    pub(crate) area: f64,
    pub(crate) cg: ClockGate,
}

pub(crate) fn gate_shape(c: &SeqCell) -> Option<GateShape> {
    let cg = c.seq.clock_gate?;
    (cg.latch_based && cg.edge == GateEdge::Rising).then_some(GateShape {
        cell: c.cell,
        area: c.area,
        cg,
    })
}

// ---- the plan --------------------------------------------------------------------------------

enum Plan {
    Dff { shape: usize },
    Latch { shape: usize },
    Gate { shape: usize, fold_test: bool },
}

/// The level at which a pin that is driven by `l` sees an active control: a control is active
/// while its literal is 1, so an active-high pin takes the literal and an active-low pin its
/// complement.
fn drive(l: Lit, high: bool) -> Lit {
    if high { l } else { l.not() }
}

/// One inverter when the literal is a complemented signal; a constant needs none.
fn inv_count(l: Lit) -> u32 {
    u32::from(l.is_compl() && l.node() != NodeId::new(0))
}

fn tie(c: Level) -> Lit {
    // The inactive level of the pin.
    if c.high { Lit::FALSE } else { Lit::TRUE }
}

/// The clock of a flop or clock gate. The Bit IR builder gives both a clock, so a missing one
/// is a broken Bit IR, which the verifier reports before the mapping runs.
#[allow(
    clippy::expect_used,
    reason = "a dff and a clock gate always have a clock; one place states the invariant"
)]
fn clock_of(info: &SeqInfo) -> Lit {
    info.clk.expect("a flop or a clock gate has a clock")
}

/// The price of a choice and the cell, which breaks a tie.
type Key = (f64, LibCellId);

fn better(a: Key, b: Key) -> bool {
    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).is_lt()
}

fn plan_dff(info: &SeqInfo, sh: &Shapes) -> Result<usize, String> {
    let clk = clock_of(info);
    let mut best: Option<(usize, Key)> = None;
    for (i, s) in sh.flops.iter().enumerate() {
        match info.async_ctrl {
            Some((_, SetReset::Reset)) if s.clear.is_none() => continue,
            Some((_, SetReset::Set)) if s.preset.is_none() => continue,
            _ => {}
        }
        let mut inv = inv_count(drive(clk, s.clk.high));
        if let Some((a, kind)) = info.async_ctrl {
            let ctl = if kind == SetReset::Reset {
                s.clear
            } else {
                s.preset
            };
            inv += ctl.map_or(0, |c| inv_count(drive(a, c.high)));
        }
        // The price of what the cell lacks: a plain flop needs the multiplexer of the enable;
        // a flop with an enable pin needs an OR for a synchronous control that opens it.
        let mut logic = 0.0;
        match (s.load, info.en) {
            (Load::Plain { .. }, Some(_)) => logic += sh.mux_area,
            (Load::Enable { en, .. }, Some(e)) => inv += inv_count(drive(e, en.high)),
            _ => {}
        }
        // `en | s` is a node only when there is an enable to OR with.
        if matches!(s.load, Load::Enable { .. }) && info.en.is_some() && info.sync_ctrl.is_some() {
            logic += sh.or_area;
        }
        let key = (s.area + logic + f64::from(inv) * sh.inv_area, s.cell);
        if best.as_ref().is_none_or(|(_, k)| better(key, *k)) {
            best = Some((i, key));
        }
    }
    if let Some((i, _)) = best {
        return Ok(i);
    }
    let n = sh.flops.len();
    Err(match info.async_ctrl {
        _ if n == 0 => "the libraries have no usable flop with a plain or enabled data input, a clock pin and an output for the stored value".into(),
        Some((_, SetReset::Reset)) => format!(
            "it resets asynchronously and none of the {n} usable flops has an asynchronous clear (the pin must be a single signal)"
        ),
        Some((_, SetReset::Set)) => format!(
            "it sets asynchronously and none of the {n} usable flops has an asynchronous preset (the pin must be a single signal)"
        ),
        None => format!("none of the {n} usable flops fits"),
    })
}

fn plan_latch(en: Lit, shapes: &[LatchShape], inv_area: f64) -> Option<usize> {
    let mut best: Option<(usize, Key)> = None;
    for (i, s) in shapes.iter().enumerate() {
        let key = (
            s.area + f64::from(inv_count(drive(en, s.gate.high))) * inv_area,
            s.cell,
        );
        if best.as_ref().is_none_or(|(_, k)| better(key, *k)) {
            best = Some((i, key));
        }
    }
    best.map(|(i, _)| i)
}

fn plan_gate(
    info: &SeqInfo,
    shapes: &[GateShape],
    inv_area: f64,
    or_area: f64,
) -> Option<(usize, bool)> {
    let clk = info.clk?;
    let mut best: Option<((usize, bool), Key)> = None;
    for (i, s) in shapes.iter().enumerate() {
        let native = s.cg.test_pin.is_some()
            && (info.data == Lit::FALSE || s.cg.test == GateTest::BeforeLatch);
        let fold = info.data != Lit::FALSE && !native;
        let cost = s.area + f64::from(inv_count(clk)) * inv_area + if fold { or_area } else { 0.0 };
        let key = (cost, s.cell);
        if best.as_ref().is_none_or(|(_, k)| better(key, *k)) {
            best = Some(((i, fold), key));
        }
    }
    best.map(|(p, _)| p)
}

// ---- the logic that a cell does not have -----------------------------------------------------

/// Builds the logic the cells lack. An AND of the same two literals in the same region is
/// made once for the whole call of `map_seq`, so `en | s` of a register with many bits is one
/// node.
struct Builder<'a> {
    ir: &'a mut BitIr,
    m: BModuleId,
    region: Option<DpRegionId>,
    made: BTreeMap<(Option<DpRegionId>, Lit, Lit), Lit>,
}

impl Builder<'_> {
    fn and(&mut self, a: Lit, b: Lit) -> Result<Lit, Diagnostic> {
        if a == Lit::FALSE || b == Lit::FALSE || a == b.not() {
            return Ok(Lit::FALSE);
        }
        if a == Lit::TRUE || a == b {
            return Ok(b);
        }
        if b == Lit::TRUE {
            return Ok(a);
        }
        let key = (self.region, a.min(b), a.max(b));
        if let Some(l) = self.made.get(&key) {
            return Ok(*l);
        }
        let l = self.ir.and(self.m, a, b, self.region)?;
        self.made.insert(key, l);
        Ok(l)
    }

    fn or(&mut self, a: Lit, b: Lit) -> Result<Lit, Diagnostic> {
        Ok(self.and(a.not(), b.not())?.not())
    }

    /// `sel ? hi : lo`.
    fn mux(&mut self, sel: Lit, hi: Lit, lo: Lit) -> Result<Lit, Diagnostic> {
        let taken = self.and(sel, hi)?;
        let kept = self.and(sel.not(), lo)?;
        self.or(taken, kept)
    }

    /// `x` forced to the value of a synchronous control while it is active.
    fn force(&mut self, x: Lit, ctl: (Lit, SetReset)) -> Result<Lit, Diagnostic> {
        match ctl.1 {
            SetReset::Reset => self.and(x, ctl.0.not()),
            SetReset::Set => self.or(x, ctl.0),
        }
    }
}

fn sort_pins(mut v: Vec<PinBind>) -> Vec<PinBind> {
    v.sort_by_key(|p| p.pin);
    v
}

fn bind_dff(
    b: &mut Builder<'_>,
    info: &SeqInfo,
    s: &FlopShape,
) -> Result<Vec<PinBind>, Diagnostic> {
    let clk = clock_of(info);
    let mut pins = vec![PinBind {
        pin: s.clk.pin,
        lit: drive(clk, s.clk.high),
    }];
    for (ctl, kind) in [(s.clear, SetReset::Reset), (s.preset, SetReset::Set)] {
        let Some(ctl) = ctl else { continue };
        let lit = match info.async_ctrl {
            Some((a, k)) if k == kind => drive(a, ctl.high),
            _ => tie(ctl),
        };
        pins.push(PinBind { pin: ctl.pin, lit });
    }
    match s.load {
        Load::Plain { d } => {
            // The enable and the synchronous control are logic before the data pin.
            let q = Lit::new(info.node, false);
            let mut x = info.data;
            if let Some(e) = info.en {
                x = b.mux(e, x, q)?;
            }
            if let Some(c) = info.sync_ctrl {
                x = b.force(x, c)?;
            }
            pins.push(PinBind { pin: d, lit: x });
        }
        Load::Enable { d, en } => {
            // The synchronous control wins over the enable, so it also opens the enable.
            let mut x = info.data;
            let mut e = info.en.unwrap_or(Lit::TRUE);
            if let Some(c) = info.sync_ctrl {
                x = b.force(x, c)?;
                e = b.or(e, c.0)?;
            }
            pins.push(PinBind { pin: d, lit: x });
            pins.push(PinBind {
                pin: en.pin,
                lit: drive(e, en.high),
            });
        }
    }
    Ok(sort_pins(pins))
}

fn bind_gate(
    b: &mut Builder<'_>,
    info: &SeqInfo,
    s: &GateShape,
    fold_test: bool,
) -> Result<Vec<PinBind>, Diagnostic> {
    let clk = clock_of(info);
    let en = info.en.unwrap_or(Lit::FALSE);
    let mut pins = vec![PinBind {
        pin: s.cg.clock,
        lit: clk,
    }];
    if fold_test {
        let e = b.or(en, info.data)?;
        pins.push(PinBind {
            pin: s.cg.enable,
            lit: e,
        });
        if let Some(t) = s.cg.test_pin {
            pins.push(PinBind {
                pin: t,
                lit: Lit::FALSE,
            });
        }
    } else {
        pins.push(PinBind {
            pin: s.cg.enable,
            lit: en,
        });
        if let Some(t) = s.cg.test_pin {
            pins.push(PinBind {
                pin: t,
                lit: info.data,
            });
        }
    }
    Ok(sort_pins(pins))
}

// ---- the pass --------------------------------------------------------------------------------

fn level_name(high: bool) -> &'static str {
    if high { "active-high" } else { "active-low" }
}

/// Maps the flops, latches and clock gates of module `m` to cells of `lib`.
///
/// - A `dff` goes to the smallest usable flop with the asynchronous control it needs (a cell
///   with a control it does not need ties it inactive). A register with an enable takes a flop
///   with an enable pin when the library has one, else a plain flop and a 2:1 multiplexer is
///   added to the Bit IR; a register without an enable takes a plain flop. A synchronous set
///   or reset is logic before the data pin (and the enable, which it opens). A control that
///   is the complement of the pin uses the pin of the other polarity when that is cheaper,
///   else its pin literal is complemented, which is the inverter.
/// - A `latch` goes to the smallest latch without asynchronous controls, an inverter on the
///   enable counted in the price. An inverter is the note `SYN0402`.
/// - A `clock_gate` goes to the smallest usable latch-based clock gate of the rising edge. A
///   test enable goes to the test pin when the cell has one that acts before the latch, else
///   it is OR-ed to the enable.
///
/// The element is left as it is; the logic is new nodes of the module, tagged with the data
/// path region of the element. Cover the module with `cover_demands` and
/// [`SeqMap::demands`] afterwards.
///
/// # Errors
/// `SYN0404` for a register with no flop, `SYN0406` for a latch with no latch and `SYN0403` for
/// a clock gate with no clock-gate cell, all reported together. The Bit IR is not changed.
/// `BIT0002` when the new logic does not fit in the node limit.
pub fn map_seq(ir: &mut BitIr, m: BModuleId, lib: &MatchLib) -> Result<SeqMap, Vec<Diagnostic>> {
    map_seq_within(ir, m, lib, MAX_NODES)
}

/// As [`map_seq`], with the Bit IR limited to `limit` nodes (at most `MAX_NODES`). The worst
/// case of the new nodes (`DFF_NODES` per register, `GATE_NODES` per clock gate) is checked
/// against `limit` before the first edit.
///
/// # Errors
/// As [`map_seq`]; `BIT0002` when the worst case does not fit in `limit`.
pub fn map_seq_within(
    ir: &mut BitIr,
    m: BModuleId,
    lib: &MatchLib,
    limit: u32,
) -> Result<SeqMap, Vec<Diagnostic>> {
    let shapes = Shapes {
        flops: lib.flops().iter().filter_map(flop_shape).collect(),
        latches: lib.latches().iter().filter_map(latch_shape).collect(),
        gates: lib.clock_gates().iter().filter_map(gate_shape).collect(),
        usable_gates: lib.clock_gates().len(),
        inv_area: lib.inverter().1,
        or_area: lib.estimate().and2_um2.unwrap_or(0.0),
        mux_area: mux_price(lib),
    };
    let module = ir.module_name(m).to_owned();
    let plans = plan_all(ir, m, &shapes, &module)?;
    reserve(ir.node_count(), &plans, limit.min(MAX_NODES)).map_err(|d| vec![d])?;
    let mut map = SeqMap::default();
    let mut made = BTreeMap::new();
    for (seq, plan) in plans {
        let info = ir.seq_info(seq);
        let region = ir.node_dp_region(info.node);
        let name = ir.str(ir.seq_name(seq)).to_owned();
        let mut b = Builder {
            ir,
            m,
            region,
            made,
        };
        let binding = bind_one(&mut b, seq, &info, &plan, &shapes).map_err(|d| vec![d])?;
        made = b.made;
        if let Some(note) = latch_note(&info, &plan, &shapes, &module, &name) {
            map.notes.push(note);
        }
        map.bindings.push(binding);
    }
    map.bindings.sort_by_key(|b| b.seq.raw());
    Ok(map)
}

/// The most nodes `map_seq` adds for one register: the multiplexer (three) and the synchronous
/// control (one).
pub const DFF_NODES: u32 = 4;
/// The most nodes `map_seq` adds for one clock gate: the OR of the test enable.
pub const GATE_NODES: u32 = 1;

/// Checks before the first edit that the worst case of all planned elements fits in `limit`
/// nodes, so `BIT0002` never leaves the Bit IR half edited. `count` is the number of nodes now.
fn reserve(count: u32, plans: &[(SeqId, Plan)], limit: u32) -> Result<(), Diagnostic> {
    let need = plans.iter().fold(0u64, |n, (_, p)| {
        n + u64::from(match p {
            Plan::Dff { .. } => DFF_NODES,
            Plan::Latch { .. } => 0,
            Plan::Gate { .. } => GATE_NODES,
        })
    });
    if u64::from(count) + need > u64::from(limit) {
        return Err(Diagnostic::new(
            BIT0002,
            format!(
                "mapping the sequential elements needs up to {need} more nodes, and a Bit IR holds at most {limit} nodes; it has {count}"
            ),
        ));
    }
    Ok(())
}

/// The shapes of the usable cells and the prices that choose among them.
struct Shapes {
    flops: Vec<FlopShape>,
    latches: Vec<LatchShape>,
    gates: Vec<GateShape>,
    /// The number of usable clock gates of any kind, for the message of `SYN0403`.
    usable_gates: usize,
    inv_area: f64,
    or_area: f64,
    /// The area of the cheapest usable cell that implements a 2:1 multiplexer, or three
    /// 2-input ANDs when there is none.
    mux_area: f64,
}

/// The 2:1 multiplexer `s ? b : a` over the leaves `a, b, s`.
const MUX_TABLE: u64 = 0xCA;

/// The price of a 2:1 multiplexer: the cheapest usable cell of its NPN class with an inverter
/// for each negated input and for a negated output, or three 2-input ANDs when the library has
/// no such cell.
fn mux_price(lib: &MatchLib) -> f64 {
    let inv = lib.inverter().1;
    lib.matches(MUX_TABLE, 3)
        .iter()
        .map(|m| m.area + inv * f64::from(m.in_neg.count_ones() + u32::from(m.out_neg)))
        .min_by(f64::total_cmp)
        .unwrap_or_else(|| 3.0 * lib.estimate().and2_um2.unwrap_or(0.0))
}

/// Chooses a cell for every element, or reports every element that has none.
fn plan_all(
    ir: &BitIr,
    m: BModuleId,
    sh: &Shapes,
    module: &str,
) -> Result<Vec<(SeqId, Plan)>, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut plans = Vec::new();
    for n in ir.nodes_of(m) {
        let Some(seq) = ir.seq_of(n) else { continue };
        let info = ir.seq_info(seq);
        let name = ir.str(ir.seq_name(seq));
        match info.kind {
            NodeKind::Dff => match plan_dff(&info, sh) {
                Ok(shape) => plans.push((seq, Plan::Dff { shape })),
                Err(why) => errors.push(Diagnostic::new(
                    SYN0404,
                    format!("module {module}: no usable flop for register {name}: {why}"),
                )),
            },
            NodeKind::Latch => {
                match plan_latch(info.en.unwrap_or(Lit::FALSE), &sh.latches, sh.inv_area) {
                    Some(shape) => plans.push((seq, Plan::Latch { shape })),
                    None => errors.push(Diagnostic::new(
                        SYN0406,
                        format!(
                            "module {module}: no usable latch for latch {name}: the libraries have {} usable latches without asynchronous controls and a plain data input",
                            sh.latches.len()
                        ),
                    )),
                }
            }
            _ => match plan_gate(&info, &sh.gates, sh.inv_area, sh.or_area) {
                Some((shape, fold_test)) => plans.push((seq, Plan::Gate { shape, fold_test })),
                None => errors.push(Diagnostic::new(
                    SYN0403,
                    format!(
                        "module {module}: no usable clock-gate cell for clock gate {name}: it needs a latch-based cell for rising-edge registers, and the libraries have {} usable clock gates, {} of them of that kind",
                        sh.usable_gates,
                        sh.gates.len()
                    ),
                )),
            },
        }
    }
    if errors.is_empty() {
        Ok(plans)
    } else {
        Err(errors)
    }
}

/// Adds the logic of one element and binds its pins.
fn bind_one(
    b: &mut Builder<'_>,
    seq: SeqId,
    info: &SeqInfo,
    plan: &Plan,
    sh: &Shapes,
) -> Result<SeqBinding, Diagnostic> {
    let (cell, area, pins, q) = match *plan {
        Plan::Dff { shape } => {
            let s = &sh.flops[shape];
            (s.cell, s.area, bind_dff(b, info, s)?, s.q)
        }
        Plan::Latch { shape } => {
            let s = &sh.latches[shape];
            let en = info.en.unwrap_or(Lit::FALSE);
            let pins = sort_pins(vec![
                PinBind {
                    pin: s.gate.pin,
                    lit: drive(en, s.gate.high),
                },
                PinBind {
                    pin: s.d,
                    lit: info.data,
                },
            ]);
            (s.cell, s.area, pins, s.q)
        }
        Plan::Gate { shape, fold_test } => {
            let s = &sh.gates[shape];
            (s.cell, s.area, bind_gate(b, info, s, fold_test)?, s.cg.out)
        }
    };
    Ok(SeqBinding {
        seq,
        cell,
        area,
        pins,
        q,
    })
}

/// `SYN0402` when the latch enable pin is driven by a complemented signal.
fn latch_note(
    info: &SeqInfo,
    plan: &Plan,
    sh: &Shapes,
    module: &str,
    name: &str,
) -> Option<Diagnostic> {
    let Plan::Latch { shape } = *plan else {
        return None;
    };
    let s = &sh.latches[shape];
    let en = info.en.unwrap_or(Lit::FALSE);
    (inv_count(drive(en, s.gate.high)) > 0).then(|| {
        Diagnostic::new(
            SYN0402,
            format!(
                "module {module}: latch {name} is transparent while its enable net is {}, the chosen latch cell {} is {}, so an inverter drives the enable pin",
                if en.is_compl() { "low" } else { "high" },
                s.cell,
                level_name(s.gate.high)
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_checks_the_node_limit_before_any_edit() {
        // Two registers, a latch and a clock gate need up to 4 + 4 + 0 + 1 nodes.
        let plans = [
            (SeqId::new(0), Plan::Dff { shape: 0 }),
            (SeqId::new(1), Plan::Dff { shape: 0 }),
            (SeqId::new(2), Plan::Latch { shape: 0 }),
            (
                SeqId::new(3),
                Plan::Gate {
                    shape: 0,
                    fold_test: true,
                },
            ),
        ];
        assert!(reserve(100, &plans, 109).is_ok());
        let e = reserve(100, &plans, 108).unwrap_err();
        assert_eq!(*e.code(), BIT0002);
        assert!(
            e.message.contains("up to 9 more nodes") && e.message.contains("it has 100"),
            "{}",
            e.message
        );
        // The sum does not wrap.
        assert!(reserve(u32::MAX, &plans, u32::MAX).is_err());
    }
}
