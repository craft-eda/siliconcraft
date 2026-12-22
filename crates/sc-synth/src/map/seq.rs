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
//!
//! A register is matched by function. The next-state function of each library flop is split
//! into its synchronous part (data, enable, synchronous set or reset and their priority:
//! `SyncFn`) and its asynchronous part (clear and preset). A register has a synchronous view
//! (its data, enable and synchronous control) and, when its synchronous control is `x & en`, a
//! second view in which `x` acts under the enable; its asynchronous control is the
//! asynchronous view. Every view is tried against every flop whose asynchronous part fits,
//! with a fixed ladder of relaxations where the synchronous part does not match: a pin of the
//! other level takes the complement (an inverter), the two priorities of an enable and a
//! synchronous control are exchanged with an OR on the enable or the AND of the control, the
//! enable goes out of the flop as a multiplexer in front of `d`, the synchronous control goes
//! out as an AND or OR on `d`. Each build is priced by area (the cell, its inverters and the
//! area flow that its logic adds on the cuts of the module) and by the delay of its data path
//! (the depth of its inputs on the best cuts, the logic it adds and the setup time of the pin),
//! and the cheapest build that does not make the register the longest path of the module wins.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;

use sc_bit::{
    BIT0002, BModuleId, BitIr, CutPoint, Lit, MAX_NODES, NodeId, NodeKind, SeqId, SeqInfo, SetReset,
};
use sc_check::comb_cut;
use sc_core::id::{DpRegionId, LibCellId};
use sc_db::library::{ClockGate, FnVar, Function, GateEdge, GateTest};
use sc_kernel::{TASK_COST, cost_ranges_by, map_range, row_offsets};

use super::cost::{CostModel, MinArea};
use super::engine::body::Body;
use super::engine::cands::Matchers;
use super::engine::cuts::{Cuts, enumerate_priced_with, priced_in};
use super::engine::pass::forward;
use super::scan::{MuxBind, NoScanTwin, ScanCounts, ScanMap, ScanMode, ScanNames, ScanPins};
use crate::codes::{SYN0402, SYN0403, SYN0404, SYN0406, SYN0409, SYN0438};
use crate::matchlib::{FlopTwin, MatchLib, ScanMux, SeqCell};

/// The literal that drives one input pin of a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinBind {
    /// The index of the pin in `Master::pins`.
    pub pin: u16,
    /// The literal that drives it. A constant is a constant literal; the tie cell comes later.
    pub lit: Lit,
}

/// The flops of module `m` that have a twin cell with an output for the complement of the stored
/// value, as (node, area the twin costs more than the flop), ascending by node.
pub(crate) fn flop_twins(
    ir: &BitIr,
    m: BModuleId,
    map: &SeqMap,
    lib: &MatchLib,
) -> Vec<(u32, FlopTwin)> {
    let mut v: Vec<(u32, FlopTwin)> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_kind(n) == NodeKind::Dff)
        .filter_map(|n| {
            let b = map.binding(ir.seq_of(n)?)?;
            Some((n.raw(), lib.flop_twin(b.cell)?))
        })
        .collect();
    v.sort_by_key(|x| x.0);
    v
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
    /// The multiplexer the test-ready mapping puts in front of the data pin (`pins` has the
    /// literal of the data pin, which the multiplexer takes in). `None` for every cell without
    /// one.
    pub mux: Option<MuxBind>,
}

/// How the flops of a module with an enable or a synchronous control were built, in bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BuildCounts {
    /// Flops with an enable whose enable is on a pin of the cell.
    pub enable_pin: u32,
    /// Flops with an enable whose enable is a multiplexer in front of `d`.
    pub enable_data: u32,
    /// Flops with a synchronous control whose control is on a pin of the cell.
    pub sync_pin: u32,
    /// Flops with a synchronous control whose control is logic in front of `d`.
    pub sync_data: u32,
    /// Flops with a choice of builds where the delay and not the area decided.
    pub by_delay: u32,
}

impl BuildCounts {
    /// Adds `o` to these counts.
    pub fn add(&mut self, o: &BuildCounts) {
        self.enable_pin += o.enable_pin;
        self.enable_data += o.enable_data;
        self.sync_pin += o.sync_pin;
        self.sync_data += o.sync_data;
        self.by_delay += o.by_delay;
    }

    fn is_empty(&self) -> bool {
        *self == BuildCounts::default()
    }
}

/// The cells of the elements of one module.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeqMap {
    /// One binding per element, ascending by element.
    pub bindings: Vec<SeqBinding>,
    /// The notes of the mapping (`SYN0402`, `SYN0409`).
    pub notes: Vec<Diagnostic>,
    /// How the flops with controls were built.
    pub builds: BuildCounts,
    /// What the test-ready mapping did to the flops of the module.
    pub scan: ScanCounts,
    /// The patterns of `dft.exclude` that matched a flop of the module, one entry per pattern
    /// (empty without the test-ready mapping).
    pub exclude_hits: Vec<bool>,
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
        self.demand_sinks(ir, m)
            .into_iter()
            .map(|(s, l)| match s {
                DemandSink::Point(p) => adjust(&p, l),
                DemandSink::Pin { .. } => l,
            })
            .collect()
    }

    /// The sink of each literal of [`SeqMap::demands`], in the same order, with the literal.
    #[must_use]
    pub fn demand_sinks(&self, ir: &BitIr, m: BModuleId) -> Vec<(DemandSink, Lit)> {
        let mut out: Vec<(DemandSink, Lit)> = comb_cut(ir, m)
            .outputs
            .into_iter()
            .filter(
                |(p, _)| !matches!(p, CutPoint::Seq { seq, .. } if self.binding(*seq).is_some()),
            )
            .map(|(p, l)| (DemandSink::Point(p), l))
            .collect();
        out.extend(self.bindings.iter().flat_map(|b| {
            b.pins.iter().map(|p| {
                (
                    DemandSink::Pin {
                        cell: b.cell,
                        pin: p.pin,
                    },
                    p.lit,
                )
            })
        }));
        out
    }
}

/// What reads a literal of [`SeqMap::demands`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemandSink {
    /// An output of `comb_cut` that no binding replaces.
    Point(CutPoint),
    /// Input pin `pin` (index in `Master::pins`) of the cell of a binding.
    Pin {
        /// The cell.
        cell: LibCellId,
        /// The pin.
        pin: u16,
    },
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

/// The synchronous control of a flop: its pin and level, what it does and its priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SyncCtl {
    pub(crate) level: Level,
    pub(crate) kind: SetReset,
    /// The control acts only while the enable is active (the enable has priority); else it
    /// wins over the enable.
    pub(crate) en_first: bool,
}

/// The synchronous part of the next-state function of a flop: what it takes at the active
/// edge. Without an enable and a control it is the data pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SyncFn {
    pub(crate) d: u16,
    /// The stored value is the data pin (`true`) or its complement (`false`: a `next_state` of
    /// `!D`, the form of the ASAP7 flops, whose state variable is the inverted output).
    pub(crate) d_high: bool,
    pub(crate) en: Option<Level>,
    pub(crate) ctl: Option<SyncCtl>,
}

impl SyncFn {
    /// The next state of this function for the pin values `pin` and the stored value
    /// `state`.
    fn eval(&self, pin: impl Fn(u16) -> bool, state: bool) -> bool {
        let en = self.en.is_none_or(|e| pin(e.pin) == e.high);
        let ctl = self.ctl.filter(|c| pin(c.level.pin) == c.level.high);
        let forced = |c: SyncCtl| c.kind == SetReset::Set;
        match ctl {
            Some(c) if !c.en_first => forced(c),
            Some(c) if en => forced(c),
            _ if en => pin(self.d) == self.d_high,
            _ => state,
        }
    }
}

/// The synchronous function of a flop from its `next_state`: the first assignment of its pins
/// to data, enable and control, in a fixed order, whose function equals the table on every
/// row. At most three pins and the stored value; any other next state (a scan flop) is `None`.
pub(crate) fn sync_fn_of(f: &Function) -> Option<SyncFn> {
    let Function::TruthTable { vars, bits } = f else {
        return None;
    };
    let mut pins = Vec::new();
    let mut state = None;
    for (i, v) in vars.iter().enumerate() {
        match v {
            FnVar::Pin(p) => pins.push((i, *p)),
            FnVar::State(0) if state.is_none() => state = Some(i),
            FnVar::State(_) => return None,
        }
    }
    if pins.is_empty() || pins.len() > 3 {
        return None;
    }
    let rows = 1u32 << vars.len();
    let fits = |c: &SyncFn| {
        (0..rows).all(|r| {
            let pin = |p: u16| {
                pins.iter()
                    .find(|(_, q)| *q == p)
                    .is_some_and(|(i, _)| r >> i & 1 == 1)
            };
            let want = bits >> r & 1 == 1;
            match state {
                Some(s) => c.eval(pin, r >> s & 1 == 1) == want,
                None => c.eval(pin, false) == want && c.eval(pin, true) == want,
            }
        })
    };
    let rest = |used: &[u16]| -> Vec<Option<u16>> {
        std::iter::once(None)
            .chain(
                pins.iter()
                    .map(|(_, p)| *p)
                    .filter(|p| !used.contains(p))
                    .map(Some),
            )
            .collect()
    };
    for (_, d) in &pins {
        for en_pin in rest(&[*d]) {
            let used: Vec<u16> = [Some(*d), en_pin].into_iter().flatten().collect();
            for ctl_pin in rest(&used) {
                let n = 1 + usize::from(en_pin.is_some()) + usize::from(ctl_pin.is_some());
                if n != pins.len() {
                    continue;
                }
                for en_high in [true, false] {
                    let en = en_pin.map(|pin| Level { pin, high: en_high });
                    if en_pin.is_none() && !en_high {
                        continue;
                    }
                    let ctls: Vec<Option<SyncCtl>> = match ctl_pin {
                        None => vec![None],
                        Some(pin) => {
                            let mut v = Vec::new();
                            for high in [true, false] {
                                for kind in [SetReset::Reset, SetReset::Set] {
                                    for en_first in [false, true] {
                                        if en_first && en.is_none() {
                                            continue;
                                        }
                                        v.push(Some(SyncCtl {
                                            level: Level { pin, high },
                                            kind,
                                            en_first,
                                        }));
                                    }
                                }
                            }
                            v
                        }
                    };
                    for ctl in ctls {
                        for d_high in [true, false] {
                            let c = SyncFn {
                                d: *d,
                                d_high,
                                en,
                                ctl,
                            };
                            if fits(&c) {
                                return Some(c);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// The data pin of a next state that is the data alone (a latch).
fn plain_d(f: &Function) -> Option<u16> {
    let Function::TruthTable { vars, bits } = f else {
        return None;
    };
    match vars.as_slice() {
        [FnVar::Pin(d)] if bits & 3 == 2 => Some(*d),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FlopShape {
    pub(crate) cell: LibCellId,
    pub(crate) area: f64,
    pub(crate) q: u16,
    /// The output of the complement of the stored value, if the cell has one.
    pub(crate) qn: Option<u16>,
    pub(crate) clk: Level,
    pub(crate) sync: SyncFn,
    pub(crate) clear: Option<Level>,
    pub(crate) preset: Option<Level>,
    /// The setup time of each input pin, in ps.
    pub(crate) setup_ps: Vec<(u16, f64)>,
    /// For a scan cell, its scan pins: `sync` and the controls are those of the cell as a plain
    /// flop (its next state with the scan enable inactive).
    pub(crate) scan: Option<ScanPins>,
}

impl FlopShape {
    fn setup(&self, pin: u16) -> f64 {
        self.setup_ps
            .iter()
            .find(|(p, _)| *p == pin)
            .map_or(0.0, |(_, s)| *s)
    }
}

/// The shape of a plain flop. A scan cell has none: its next state is a scan multiplexer
/// ([`scan_shape`] reads it as the flop it is when it does not shift).
pub(crate) fn flop_shape(c: &SeqCell) -> Option<FlopShape> {
    if c.seq.scan.is_some() {
        return None;
    }
    shape_of(c, c.seq.next_state.as_ref()?, None)
}

/// The shape of a scan cell as the flop it is while its scan enable is inactive: the
/// `functional_next_state` of its roles, and its scan pins.
pub(crate) fn scan_shape(c: &SeqCell) -> Option<FlopShape> {
    let r = c.seq.scan.as_ref()?;
    shape_of(
        c,
        &r.functional_next_state,
        Some(ScanPins {
            si: r.scan_in,
            se: Level {
                pin: r.scan_enable,
                high: r.enable_active_high,
            },
        }),
    )
}

fn shape_of(c: &SeqCell, next: &Function, scan: Option<ScanPins>) -> Option<FlopShape> {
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
        qn: c.qn_pin,
        clk: level_of(s.clocked_on.as_ref()?)?,
        sync: sync_fn_of(next)?,
        clear: opt(&s.clear)?,
        preset: opt(&s.preset)?,
        setup_ps: c.setup_ps.clone(),
        scan,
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
    // A second enable condition (`enable_also`) is not read: no guess of one gate.
    if s.clocked_on_also.is_some() || s.clear.is_some() || s.preset.is_some() {
        return None;
    }
    Some(LatchShape {
        cell: c.cell,
        area: c.area,
        q: c.q_pin?,
        gate: level_of(s.clocked_on.as_ref()?)?,
        d: plain_d(s.next_state.as_ref()?)?,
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

/// The controls the usable flops of `lib` can carry, for `ff_extract`.
#[must_use]
pub fn carriers(lib: &MatchLib) -> crate::ff_extract::Carriers {
    crate::ff_extract::Carriers::new(
        lib.flops()
            .iter()
            .filter_map(flop_shape)
            .map(|s| crate::ff_extract::FlopKind {
                enable: s.sync.en.is_some(),
                sync_reset: s.sync.ctl.is_some_and(|c| c.kind == SetReset::Reset),
                sync_set: s.sync.ctl.is_some_and(|c| c.kind == SetReset::Set),
                clear: s.clear.is_some(),
                preset: s.preset.is_some(),
            })
            .collect(),
    )
}

/// `carriers(lib)`, and a clock gate carries every enable when `lib` has a usable latch-based
/// rising-edge clock-gate cell (`gate_shape`); else `carriers(lib)`.
#[must_use]
pub fn carriers_for_gating(lib: &MatchLib) -> crate::ff_extract::Carriers {
    let c = carriers(lib);
    if lib.clock_gates().iter().any(|c| gate_shape(c).is_some()) {
        c.with_clock_gate()
    } else {
        c
    }
}

// ---- the plan --------------------------------------------------------------------------------

enum Plan {
    /// A register and the flops whose asynchronous part fits it.
    Dff {
        shapes: Vec<usize>,
        mode: ScanMode,
    },
    Latch {
        shape: usize,
    },
    Gate {
        shape: usize,
        fold_test: bool,
    },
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

/// Whether the asynchronous part of flop `s` fits the asynchronous control of `info`.
fn async_fits(info: &SeqInfo, s: &FlopShape) -> bool {
    match info.async_ctrl {
        Some((_, SetReset::Reset)) => s.clear.is_some(),
        Some((_, SetReset::Set)) => s.preset.is_some(),
        None => true,
    }
}

/// The flops a register may take and how the test-ready mapping treats it. Without the options
/// every plain flop whose asynchronous part fits. With them, a register that `dft.exclude` names
/// takes a plain flop; any other takes the scan cells that fit, or when none does a plain flop
/// (with a multiplexer, or left out, as `dft.no_scan_twin` says).
fn plan_dff(info: &SeqInfo, excluded: bool, sh: &Shapes) -> Result<(Vec<usize>, ScanMode), String> {
    let fits = |scan: bool| -> Vec<usize> {
        (0..sh.flops.len())
            .filter(|&i| sh.flops[i].scan.is_some() == scan && async_fits(info, &sh.flops[i]))
            .collect()
    };
    let plain = |mode| plain_plan(info, sh, fits(false)).map(|f| (f, mode));
    let Some(cfg) = &sh.scan else {
        return plain(ScanMode::Off);
    };
    if excluded {
        return plain(ScanMode::User);
    }
    let scan = fits(true);
    if !scan.is_empty() {
        return Ok((scan, ScanMode::Scan));
    }
    plain(match cfg.map.no_scan_twin {
        NoScanTwin::Mux => ScanMode::Mux,
        NoScanTwin::Exclude => ScanMode::NoTwin,
    })
}

fn plain_plan(info: &SeqInfo, sh: &Shapes, fit: Vec<usize>) -> Result<Vec<usize>, String> {
    if !fit.is_empty() {
        return Ok(fit);
    }
    let n = sh.flops.iter().filter(|f| f.scan.is_none()).count();
    Err(match info.async_ctrl {
        _ if n == 0 => "the libraries have no usable flop with a next state of data, enable and synchronous control pins, a clock pin and an output for the stored value".into(),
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

/// The clock gate cell of a gate: the cheapest one. With the test-ready mapping (`test_ready`) a
/// cell with a test pin is the only choice when the libraries have one, so the stage `scan` can wire
/// the scan enable to it; the pin is tied to its inactive value like the other test pins.
fn plan_gate(
    info: &SeqInfo,
    shapes: &[GateShape],
    inv_area: f64,
    or_area: f64,
    test_ready: bool,
) -> Option<(usize, bool)> {
    let clk = info.clk?;
    let mut best: Option<((usize, bool), Key)> = None;
    let only_test = test_ready && shapes.iter().any(|s| s.cg.test_pin.is_some());
    for (i, s) in shapes.iter().enumerate() {
        if only_test && s.cg.test_pin.is_none() {
            continue;
        }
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
/// node. The nodes it makes take the origin of the register they are built for; a node shared
/// by several registers keeps the origin of the first one that asked.
struct Builder<'a> {
    gates: Gates<'a>,
    m: BModuleId,
    region: Option<DpRegionId>,
    origin: u32,
}

/// The gates made so far, by (region, operands).
type Made = BTreeMap<(Option<DpRegionId>, Lit, Lit), Lit>;

/// Where a [`Builder`] gets its gates: it makes them in the Bit IR, or it replays a build that
/// made them already and finds every one in the table (the build is a function of the register
/// and the table alone, so the replay gives the same literals and makes no node).
enum Gates<'a> {
    Make { ir: &'a mut BitIr, made: Made },
    Replay { ir: &'a BitIr, made: &'a Made },
}

impl<'a> Builder<'a> {
    fn making(
        ir: &'a mut BitIr,
        made: Made,
        m: BModuleId,
        (region, origin): (Option<DpRegionId>, u32),
    ) -> Builder<'a> {
        Builder {
            gates: Gates::Make { ir, made },
            m,
            region,
            origin,
        }
    }

    fn replaying(
        ir: &'a BitIr,
        made: &'a Made,
        m: BModuleId,
        (region, origin): (Option<DpRegionId>, u32),
    ) -> Builder<'a> {
        Builder {
            gates: Gates::Replay { ir, made },
            m,
            region,
            origin,
        }
    }

    fn ir(&self) -> &BitIr {
        match &self.gates {
            Gates::Make { ir, .. } => ir,
            Gates::Replay { ir, .. } => ir,
        }
    }

    /// The table of the gates made, given back after the builds of a register. A replay makes
    /// none and gives an empty table.
    fn into_made(self) -> Made {
        match self.gates {
            Gates::Make { made, .. } => made,
            Gates::Replay { .. } => Made::new(),
        }
    }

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
        match &mut self.gates {
            Gates::Replay { made, .. } => made.get(&key).copied().ok_or_else(|| {
                Diagnostic::new(
                    SYN0438,
                    "the replay of the builds of a register asks for a gate that the first pass did not make",
                )
            }),
            Gates::Make { ir, made } => {
                if let Some(l) = made.get(&key) {
                    return Ok(*l);
                }
                let l = ir.and(self.m, a, b, self.region)?;
                if self.origin != 0 {
                    ir.set_node_origin(l.node(), self.origin)?;
                }
                made.insert(key, l);
                Ok(l)
            }
        }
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

/// One way to see the synchronous part of a register.
#[derive(Clone, Copy, Debug)]
struct View {
    d: Lit,
    en: Option<Lit>,
    /// The control and what it does.
    ctl: Option<(Lit, SetReset)>,
    /// The control acts only while the enable is active.
    en_first: bool,
    /// The control as the flop takes it before the enable: `ctl` itself, or `ctl & en` when
    /// it acts under the enable.
    first: Option<Lit>,
}

/// The views of a register: when its synchronous control is `x & en`, the control `x` under
/// the enable first, then its controls as they are. Two views that give the same build tie,
/// and the first one wins.
fn views(ir: &BitIr, info: &SeqInfo) -> Vec<View> {
    let base = View {
        d: info.data,
        en: info.en,
        ctl: info.sync_ctrl,
        en_first: false,
        first: info.sync_ctrl.map(|c| c.0),
    };
    let mut out = Vec::with_capacity(2);
    if let (Some(e), Some((s, kind))) = (info.en, info.sync_ctrl)
        && !s.is_compl()
        && ir.node_kind(s.node()) == NodeKind::And
    {
        let [a, b] = ir.fanins(s.node());
        let x = if a == e {
            Some(b)
        } else if b == e {
            Some(a)
        } else {
            None
        };
        if let Some(x) = x {
            out.push(View {
                ctl: Some((x, kind)),
                en_first: true,
                ..base
            });
        }
    }
    out.push(base);
    out
}

/// A candidate build of one register on one flop.
#[allow(
    clippy::struct_excessive_bools,
    reason = "what the build does with each control"
)]
#[derive(Clone, Debug)]
struct Build {
    shape: usize,
    pins: Vec<PinBind>,
    inv: u32,
    /// The logic it adds: each new literal with the literals it is made of.
    logic: Vec<(Lit, Vec<Lit>)>,
    /// Per signal pin: its setup time and its inputs with the delay of the logic after each.
    paths: Vec<(f64, Vec<(Lit, f64)>)>,
    enable_pin: bool,
    enable_data: bool,
    sync_pin: bool,
    sync_data: bool,
    /// A multiplexer of the test-ready mapping stands in front of the data pin.
    mux: bool,
    /// The area of that multiplexer, in square microns; 0 without one.
    extra: f64,
}

/// The build of the register `info` seen as `v` on flop `s`, by the ladder of the module
/// documentation. The asynchronous part of `s` fits.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one arm per rung of the ladder; b, v, s, d, e, c, q, x are the builder, the view, the flop and the roles of the literals"
)]
fn build_dff(
    b: &mut Builder<'_>,
    info: &SeqInfo,
    v: &View,
    shape: usize,
    s: &FlopShape,
    dl: crate::matchlib::DelayEstimate,
) -> Result<Build, Diagnostic> {
    let clk = clock_of(info);
    let mut out = Build {
        shape,
        pins: Vec::new(),
        inv: 0,
        logic: Vec::new(),
        paths: Vec::new(),
        enable_pin: false,
        enable_data: false,
        sync_pin: false,
        sync_data: false,
        mux: false,
        extra: 0.0,
    };
    let pin = |out: &mut Build, p: u16, lit: Lit, ctl: bool| {
        if ctl {
            out.inv += inv_count(lit);
        }
        out.pins.push(PinBind { pin: p, lit });
    };
    pin(&mut out, s.clk.pin, drive(clk, s.clk.high), true);
    for (ctl, kind) in [(s.clear, SetReset::Reset), (s.preset, SetReset::Set)] {
        let Some(ctl) = ctl else { continue };
        let lit = match info.async_ctrl {
            Some((a, k)) if k == kind => drive(a, ctl.high),
            _ => tie(ctl),
        };
        pin(&mut out, ctl.pin, lit, true);
    }
    let q = Lit::new(info.node, false);
    let sf = s.sync;
    // The data path: the literal and its inputs with the delay after each.
    let mut d = v.d;
    let mut d_in: Vec<(Lit, f64)> = vec![(v.d, 0.0)];
    let add = |d_in: &mut Vec<(Lit, f64)>, extra: f64, more: &[Lit]| {
        for x in d_in.iter_mut() {
            x.1 += extra;
        }
        d_in.extend(more.iter().map(|l| (*l, extra)));
    };
    let mut en_lit: Option<(Lit, Vec<(Lit, f64)>)> = None;
    let mut ctl_lit: Option<Lit> = None;
    let enable_in = v.en.is_some() && sf.en.is_some();
    let ctl_pin = sf.ctl.filter(|c| v.ctl.is_some_and(|(_, k)| k == c.kind));
    // The enable out of the flop: a multiplexer in front of `d`.
    let take_enable_out = |b: &mut Builder<'_>,
                           out: &mut Build,
                           d: &mut Lit,
                           d_in: &mut Vec<(Lit, f64)>|
     -> Result<(), Diagnostic> {
        if let (Some(e), None) = (v.en, sf.en) {
            let x = b.mux(e, *d, q)?;
            out.logic.push((x, vec![*d, e]));
            *d = x;
            for y in d_in.iter_mut() {
                y.1 += dl.mux_ps;
            }
            d_in.push((e, dl.mux_ps));
            out.enable_data = true;
        }
        Ok(())
    };
    if let Some(e) = v.en.filter(|_| enable_in) {
        en_lit = Some((e, vec![(e, 0.0)]));
        out.enable_pin = true;
    }
    match (v.ctl, ctl_pin) {
        (Some((c, _)), Some(cp)) => {
            out.sync_pin = true;
            if enable_in {
                match (v.en_first, cp.en_first) {
                    (true, true) | (false, false) => ctl_lit = Some(c),
                    (false, true) => {
                        // The control wins over the enable: it opens the enable too.
                        ctl_lit = Some(c);
                        if let Some((e, _)) = en_lit {
                            let o = b.or(e, c)?;
                            out.logic.push((o, vec![e, c]));
                            en_lit = Some((o, vec![(e, dl.level_ps), (c, dl.level_ps)]));
                        }
                    }
                    (true, false) => ctl_lit = v.first,
                }
            } else {
                ctl_lit = v.first;
                take_enable_out(b, &mut out, &mut d, &mut d_in)?;
            }
        }
        (Some((c, kind)), None) => {
            out.sync_data = true;
            if enable_in {
                let x = b.force(d, (c, kind))?;
                out.logic.push((x, vec![d, c]));
                d = x;
                add(&mut d_in, dl.level_ps, &[c]);
                if !v.en_first
                    && let Some((e, _)) = en_lit
                {
                    let o = b.or(e, c)?;
                    out.logic.push((o, vec![e, c]));
                    en_lit = Some((o, vec![(e, dl.level_ps), (c, dl.level_ps)]));
                }
            } else {
                take_enable_out(b, &mut out, &mut d, &mut d_in)?;
                let first = v.first.unwrap_or(c);
                let x = b.force(d, (first, kind))?;
                out.logic.push((x, vec![d, first]));
                d = x;
                add(&mut d_in, dl.level_ps, &[first]);
            }
        }
        (None, _) => take_enable_out(b, &mut out, &mut d, &mut d_in)?,
    }
    // A flop that stores the complement of its data pin takes the complement of the data; the
    // cover places the inverter.
    pin(&mut out, sf.d, drive(d, sf.d_high), false);
    out.paths.push((s.setup(sf.d), d_in));
    if let Some(en) = sf.en {
        match en_lit {
            Some((l, ins)) => {
                pin(&mut out, en.pin, drive(l, en.high), true);
                out.paths.push((s.setup(en.pin), ins));
            }
            // A register without an enable keeps the enable pin active.
            None => pin(&mut out, en.pin, drive(Lit::TRUE, en.high), true),
        }
    }
    if let Some(cp) = sf.ctl {
        match ctl_lit {
            Some(l) => {
                pin(&mut out, cp.level.pin, drive(l, cp.level.high), true);
                out.paths.push((s.setup(cp.level.pin), vec![(l, 0.0)]));
            }
            None => pin(&mut out, cp.level.pin, tie(cp.level), true),
        }
    }
    // A scan cell does not shift: its scan enable is inactive and its scan in is 0.
    if let Some(sp) = s.scan {
        pin(&mut out, sp.si, Lit::FALSE, false);
        pin(&mut out, sp.se.pin, tie(sp.se), false);
    }
    out.pins = sort_pins(out.pins);
    Ok(out)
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

// ---- the price of a build --------------------------------------------------------------------

/// The depth of every node the cuts know on the best cuts: 0 for a cut point, else one more
/// than its deepest leaf. Indexed by the local index of the cuts (`Cuts::index`), so it costs
/// memory in proportion to the module. A forward pass of the engine over the waves of the body
/// with a unit value per level: the leaves of a cut lie in the fanin cone of the node, so they
/// are in earlier waves, whichever chunk made them.
pub(in crate::map) fn depths(body: &Body<'_>, cuts: &Cuts, chunk_cost: u64) -> Vec<u32> {
    forward(
        body,
        chunk_cost,
        0_u32,
        // A node reads the leaves of its best cut.
        |i| cuts.set(i).first().map_or(0, |c| u32::from(c.size())),
        |seen, i| match cuts.set(i) {
            [first, _, ..] => {
                let deepest = first
                    .leaves()
                    .iter()
                    .filter_map(|l| body.index(*l))
                    .map(|li| seen[li])
                    .max()
                    .unwrap_or(0);
                deepest + 1
            }
            _ => 0,
        },
    )
    .0
}

/// The area and the delay of the builds of the registers of one module.
///
/// The area reads the tables of the engine: the cut flow and fanout of `cuts`, and the one
/// matcher ([`Matchers`], the matcher the candidates of the cover read). It keeps only its own
/// price rule, the cell plus one inverter per negated pin and output. The price of a literal is
/// a pure function of its cuts, so the prices of all literals of all builds are made at once in
/// parallel ([`Pricer::precompute`]) and the choice then reads them.
struct Pricer<'a> {
    lib: &'a MatchLib,
    cuts: &'a Cuts,
    matchers: Matchers,
    /// The price of the literals the builds add, ascending by literal.
    flows: Vec<(u32, f64)>,
    depth: Vec<u32>,
    level_ps: f64,
    /// The registers whose builds use each new node.
    uses: &'a BTreeMap<NodeId, u32>,
}

impl Pricer<'_> {
    fn arrival(&self, l: Lit) -> f64 {
        let d = self
            .cuts
            .index(l.node())
            .and_then(|i| self.depth.get(i))
            .copied()
            .unwrap_or(0);
        f64::from(if d == u32::MAX { 0 } else { d }) * self.level_ps
    }

    fn share(&self, n: NodeId) -> f64 {
        self.cuts.flow(n) / f64::from(self.cuts.fanout(n))
    }

    /// The area flow of the literal `l` in its own phase: over the cuts of its node, the
    /// cheapest cell that gives `l` with an inverter for each negated input and a negated
    /// output, plus the shares of the leaves. The area flow of the cuts when no cell fits.
    fn phase_flow(&self, l: Lit) -> f64 {
        match self.flows.binary_search_by_key(&l.raw(), |x| x.0) {
            Ok(i) => self.flows[i].1,
            Err(_) => self.flow_of(l),
        }
    }

    /// Makes the price of every literal in `lits` (the ones the builds add, ascending), in
    /// parallel: the literals are cut into chunks by their cuts (`chunk_cost`, as the waves of the
    /// cuts are), and a chunk takes a matcher from the pool. Same prices at any chunk cost and
    /// thread count, since a price depends on the literal alone.
    fn precompute(&mut self, lits: &[Lit], chunk_cost: u64) {
        let prefix = row_offsets(lits.len(), |i| {
            u32::try_from(self.cuts.mappable(lits[i].node()).len()).unwrap_or(u32::MAX)
        })
        .unwrap_or_default();
        if prefix.is_empty() {
            return;
        }
        let ranges = cost_ranges_by(&prefix, chunk_cost);
        let this = &*self;
        let parts: Vec<Vec<f64>> = map_range(ranges.len(), |k| {
            ranges[k].clone().map(|i| this.flow_of(lits[i])).collect()
        });
        self.flows = lits
            .iter()
            .map(|l| l.raw())
            .zip(parts.into_iter().flatten())
            .collect();
    }

    fn flow_of(&self, l: Lit) -> f64 {
        let mut matcher = self.matchers.take();
        let v = self.flow_with(&mut matcher, l);
        self.matchers.give(matcher);
        v
    }

    fn flow_with(&self, matcher: &mut super::engine::cuts::CutMatcher, l: Lit) -> f64 {
        let n = l.node();
        let inv = self.lib.inverter().1;
        let mut best = f64::INFINITY;
        for c in self.cuts.mappable(n) {
            let k = c.size();
            let mask = if k >= 6 {
                u64::MAX
            } else {
                (1u64 << (1u32 << k)) - 1
            };
            let tt = if l.is_compl() { !c.tt() & mask } else { c.tt() };
            let cut = super::engine::cuts::Cut::new(c.leaves(), tt);
            let cell = matcher
                .matches(&cut, self.lib)
                .iter()
                .map(|m| m.area + inv * f64::from(m.in_neg.count_ones() + u32::from(m.out_neg)))
                .fold(f64::INFINITY, f64::min);
            let leaves: f64 = c.leaves().iter().map(|x| self.share(*x)).sum();
            best = best.min(cell + leaves);
        }
        if best.is_finite() {
            best
        } else {
            self.cuts.flow(n)
        }
    }

    /// The area that `new` adds to the literals it is made of, shared by the registers that
    /// use it.
    fn marginal(&self, new: Lit, bases: &[Lit]) -> f64 {
        let n = new.node();
        if n.raw() == 0 || bases.iter().any(|b| b.node() == n) {
            return 0.0;
        }
        let below: f64 = bases
            .iter()
            .filter(|b| b.node().raw() != 0)
            .map(|b| self.share(b.node()))
            .sum();
        let uses = self.uses.get(&n).copied().unwrap_or(1).max(1);
        (self.phase_flow(new) - below).max(0.0) / f64::from(uses)
    }

    fn area(&self, b: &Build, s: &FlopShape, inv_area: f64) -> f64 {
        let mut logic = 0.0;
        for (l, bases) in &b.logic {
            logic += self.marginal(*l, bases);
        }
        s.area + b.extra + f64::from(b.inv) * inv_area + logic
    }

    fn delay(&self, b: &Build) -> f64 {
        b.paths
            .iter()
            .map(|(setup, ins)| {
                ins.iter()
                    .map(|(l, extra)| self.arrival(*l) + extra)
                    .fold(0.0, f64::max)
                    + setup
            })
            .fold(0.0, f64::max)
    }
}

// ---- the pass --------------------------------------------------------------------------------

fn level_name(high: bool) -> &'static str {
    if high { "active-high" } else { "active-low" }
}

/// Maps the flops, latches and clock gates of module `m` to cells of `lib`.
///
/// - A `dff` goes to the build of the module documentation: every usable flop with the
///   asynchronous control it needs (a cell with a control it does not need ties it inactive),
///   every view of the register, the ladder of relaxations, then the choice by area and by the
///   delay of the data path. The logic a build needs is new nodes of the module; the nodes of
///   the builds that lose are removed again.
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
    map_seq_cuts(ir, m, lib, limit, 6, 8, &MinArea::new(lib)).map(|(map, _)| map)
}

/// As [`map_seq_within`], with the cuts that price the builds: `cut_size` leaves at most and
/// `keep` cuts per node, ranked by `cost`. Returns them too, enumerated on the module with the logic of every
/// build, so the cover can use them.
///
/// # Errors
/// As [`map_seq_within`].
pub fn map_seq_cuts(
    ir: &mut BitIr,
    m: BModuleId,
    lib: &MatchLib,
    limit: u32,
    cut_size: u8,
    keep: u16,
    cost: &dyn CostModel,
) -> Result<(SeqMap, Cuts), Vec<Diagnostic>> {
    let map = map_seq_priced(ir, m, lib, limit, cut_size, keep, cost)?;
    let cuts = enumerate_priced_with(ir, m, cut_size, keep, cost);
    Ok((map, cuts))
}

/// As [`map_seq_cuts`], without the cuts for the cover: the builds are priced on cuts of their
/// own, and the caller enumerates the cuts of the result (`enumerate_priced`, which can run
/// for many modules at once, as the module is not edited after this).
///
/// This is [`map_seq_build`], [`SeqPending::price`] and [`SeqPending::finish`] in a row; a caller
/// that maps many modules runs the middle step for all of them at once.
///
/// # Errors
/// As [`map_seq_within`].
pub fn map_seq_priced(
    ir: &mut BitIr,
    m: BModuleId,
    lib: &MatchLib,
    limit: u32,
    cut_size: u8,
    keep: u16,
    cost: &dyn CostModel,
) -> Result<SeqMap, Vec<Diagnostic>> {
    let pending = map_seq_build(ir, m, lib, limit)?;
    let priced = if pending.has_registers() {
        pending.price(ir, m, lib, &ir.nodes_of(m), cut_size, keep, cost)
    } else {
        Priced::default()
    };
    pending.finish(ir, priced)
}

/// The choice of one register: the flags of its build (enable on a pin, enable in the data,
/// synchronous control on a pin, in the data, chosen by delay) and its binding.
struct Picked {
    counts: [bool; 5],
    binding: SeqBinding,
}

/// A module whose sequential elements are bound or built, before the builds of its flops are
/// priced and the builds that lose are removed.
#[derive(Debug)]
pub struct SeqPending {
    shapes: Shapes,
    map: SeqMap,
    module: String,
    made: Made,
    /// The registers with builds, in register order.
    regs: Vec<RegPlan>,
    /// How many registers use each node their builds add.
    uses: BTreeMap<NodeId, u32>,
    /// The new literals of all builds, ascending, which the choice prices.
    new_lits: Vec<Lit>,
    level_ps: f64,
}

/// The choice of a build for every flop of a module, from [`SeqPending::price`].
#[derive(Debug, Default)]
pub struct Priced {
    bindings: Vec<SeqBinding>,
    builds: BuildCounts,
    /// The first register whose builds could not be made again (`SYN0438`); the choice is then
    /// no choice.
    failed: Option<Diagnostic>,
}

impl SeqPending {
    /// Whether any flop has builds to choose from. Without one, [`SeqPending::price`] has
    /// nothing to do and the cuts need not be enumerated.
    #[must_use]
    pub fn has_registers(&self) -> bool {
        !self.regs.is_empty()
    }

    /// Chooses the build of every flop on the priority cuts of `m` (`nodes` are its nodes,
    /// ascending: `ir.nodes_of(m)`). Reads `ir` only, so many modules can be priced at once once
    /// all are built; the nodes of another module do not change the cuts of `m`.
    #[must_use]
    #[allow(
        clippy::too_many_arguments,
        reason = "the module, the library, its nodes, the cut limits and the cost model of the pricing"
    )]
    pub fn price(
        &self,
        ir: &BitIr,
        m: BModuleId,
        lib: &MatchLib,
        nodes: &[NodeId],
        cut_size: u8,
        keep: u16,
        cost: &dyn CostModel,
    ) -> Priced {
        self.price_in(ir, m, lib, nodes, (cut_size, keep), cost, TASK_COST)
    }

    /// As [`SeqPending::price`], with the cost model given as a type (static calls in the loop
    /// over cuts) and the cost of a chunk of the waves that enumerate the cuts and take their
    /// depths (`sc_kernel::TASK_COST` for a module that runs alone; `u64::MAX` for one that runs
    /// as one task among others, so that its waves run on its thread).
    #[must_use]
    #[allow(
        clippy::too_many_arguments,
        reason = "the module, the library, its nodes, the cut limits, the cost model and the chunk"
    )]
    pub(crate) fn price_in<C: CostModel + ?Sized>(
        &self,
        ir: &BitIr,
        m: BModuleId,
        lib: &MatchLib,
        nodes: &[NodeId],
        (cut_size, keep): (u8, u16),
        cost: &C,
        chunk_cost: u64,
    ) -> Priced {
        let mut out = Priced::default();
        if self.regs.is_empty() {
            return out;
        }
        let body = Body::new(ir, m, nodes, None);
        let (cuts, _) = priced_in(&body, (cut_size, keep, false), cost, chunk_cost);
        let mut pricer = Pricer {
            lib,
            cuts: &cuts,
            matchers: Matchers::default(),
            flows: Vec::new(),
            depth: depths(&body, &cuts, chunk_cost),
            level_ps: self.level_ps,
            uses: &self.uses,
        };
        pricer.precompute(&self.new_lits, chunk_cost);
        // The longest path of the module: no register build may lengthen it for area.
        let crit = comb_cut(ir, m)
            .outputs
            .iter()
            .map(|(_, l)| pricer.arrival(*l))
            .fold(0.0, f64::max);
        // The choice of a register reads the prices and the depths only, so the registers are
        // chosen in parallel (chunks cut by their builds) and taken in register order. Each
        // register makes its builds again from the table of the gates and drops them after its
        // choice, so a chunk holds the builds of its own registers and the peak of the step is
        // the threads times one chunk, not the builds of every register.
        let costs = row_offsets(self.regs.len(), |i| self.regs[i].builds).unwrap_or_default();
        let ranges = cost_ranges_by(&costs, chunk_cost);
        let pricer = &pricer;
        let dl = lib.delays();
        let picks: Vec<Vec<Result<Picked, Diagnostic>>> = map_range(ranges.len(), |k| {
            ranges[k]
                .clone()
                .map(|i| self.pick(&self.regs[i], (ir, m), pricer, crit, dl))
                .collect()
        });
        for pick in picks.into_iter().flatten() {
            match pick {
                Ok(p) => {
                    let c = &mut out.builds;
                    c.enable_pin += u32::from(p.counts[0]);
                    c.enable_data += u32::from(p.counts[1]);
                    c.sync_pin += u32::from(p.counts[2]);
                    c.sync_data += u32::from(p.counts[3]);
                    c.by_delay += u32::from(p.counts[4]);
                    out.bindings.push(p.binding);
                }
                Err(d) => {
                    out.failed = Some(d);
                    break;
                }
            }
        }
        out
    }

    /// The choice for one register: its builds again from the table of the gates, the choice
    /// among them and the binding of the one chosen.
    fn pick(
        &self,
        reg: &RegPlan,
        (ir, m): (&BitIr, BModuleId),
        pricer: &Pricer<'_>,
        crit: f64,
        dl: crate::matchlib::DelayEstimate,
    ) -> Result<Picked, Diagnostic> {
        let info = ir.seq_info(reg.seq);
        let at = (ir.node_dp_region(info.node), ir.node_origin(info.node));
        let mut b = Builder::replaying(ir, &self.made, m, at);
        let builds = dff_builds(&mut b, &info, &reg.fit, reg.mode, &self.shapes, dl)?;
        let (chosen, by_delay) = choose(&builds, &self.shapes, pricer, crit);
        let b = &builds[chosen];
        let s = &self.shapes.flops[b.shape];
        Ok(Picked {
            counts: [
                b.enable_pin,
                b.enable_data,
                b.sync_pin,
                b.sync_data,
                by_delay,
            ],
            binding: SeqBinding {
                seq: reg.seq,
                cell: s.cell,
                area: s.area,
                pins: b.pins.clone(),
                q: s.q,
                mux: self
                    .shapes
                    .scan
                    .as_ref()
                    .and_then(|c| c.mux)
                    .filter(|_| b.mux)
                    .map(|mux| MuxBind {
                        mux,
                        data_pin: s.sync.d,
                    }),
            },
        })
    }

    /// Adds the chosen bindings, removes the logic of the builds that lost and returns the map.
    ///
    /// # Errors
    /// The error of removing nodes from `ir`.
    pub fn finish(mut self, ir: &mut BitIr, priced: Priced) -> Result<SeqMap, Vec<Diagnostic>> {
        if let Some(d) = priced.failed {
            return Err(vec![d]);
        }
        let mut map = std::mem::take(&mut self.map);
        map.builds = priced.builds;
        map.bindings.extend(priced.bindings);
        drop_losers(ir, &self.made, &map.bindings).map_err(|d| vec![d])?;
        if !map.builds.is_empty() {
            let c = map.builds;
            let module = &self.module;
            map.notes.push(Diagnostic::new(
                SYN0409,
                format!(
                    "module {module}: flop bits with the enable on a pin {}, in the data {}; with the synchronous control on a pin {}, in the data {}; {} chosen by the delay of the data path, the others by area",
                    c.enable_pin, c.enable_data, c.sync_pin, c.sync_data, c.by_delay
                ),
            ));
        }
        map.bindings.sort_by_key(|b| b.seq.raw());
        Ok(map)
    }
}

/// Plans and edits the sequential elements of `m`: binds latches and clock gates, and builds
/// every candidate of every flop (the logic a cell lacks becomes new nodes of `ir`). Which
/// build a flop gets is [`SeqPending::price`]; the builds that lose go in [`SeqPending::finish`].
///
/// # Errors
/// As [`map_seq_within`].
pub fn map_seq_build(
    ir: &mut BitIr,
    m: BModuleId,
    lib: &MatchLib,
    limit: u32,
) -> Result<SeqPending, Vec<Diagnostic>> {
    map_seq_build_scan(ir, m, lib, limit, None)
}

/// As [`map_seq_build`], with the test-ready mapping when `scan` is given: a flop takes a scan
/// cell (scan enable inactive, scan in 0), or, when no scan cell fits, a plain flop behind a
/// multiplexer, or a plain flop left out, as `ScanMap::no_scan_twin` says; `ScanMap::exclude`
/// names flops that stay plain. The flops left out and the multiplexers are counted in notes
/// (`SYN1301` to `SYN1303`) and in the counts of the result. With `None` it is [`map_seq_build`]
/// as it was.
///
/// # Errors
/// As [`map_seq_build`]; `SYN1304` when flops need a multiplexer and the libraries have none.
pub fn map_seq_build_scan(
    ir: &mut BitIr,
    m: BModuleId,
    lib: &MatchLib,
    limit: u32,
    scan: Option<&ScanMap>,
) -> Result<SeqPending, Vec<Diagnostic>> {
    let mut flops: Vec<FlopShape> = lib.flops().iter().filter_map(flop_shape).collect();
    let scan = scan.map(|map| {
        flops.extend(lib.scan_flops().iter().filter_map(scan_shape));
        ScanCfg {
            map: map.clone(),
            mux: lib.scan_mux().copied(),
        }
    });
    let shapes = Shapes {
        flops,
        scan,
        latches: lib.latches().iter().filter_map(latch_shape).collect(),
        gates: lib.clock_gates().iter().filter_map(gate_shape).collect(),
        usable_gates: lib.clock_gates().len(),
        inv_area: lib.inverter().1,
        or_area: lib.estimate().and2_um2.unwrap_or(0.0),
    };
    let module = ir.module_name(m).to_owned();
    let (plans, names) = plan_all(ir, m, &shapes, &module)?;
    reserve(ir.node_count(), &plans, limit.min(MAX_NODES)).map_err(|d| vec![d])?;
    let dl = lib.delays();
    let mut map = SeqMap::default();
    map.notes.extend(names.notes(&module));
    map.scan = names.counts();
    map.exclude_hits.clone_from(&names.hits);
    let mut made: Made = BTreeMap::new();
    let mut regs: Vec<RegPlan> = Vec::new();
    let mut shared = Shared::default();
    for (seq, plan) in plans {
        let info = ir.seq_info(seq);
        let at = (ir.node_dp_region(info.node), ir.node_origin(info.node));
        let name = ir.str(ir.seq_name(seq)).to_owned();
        let mut b = Builder::making(ir, made, m, at);
        match plan {
            Plan::Dff { shapes: fit, mode } => {
                // The builds are made here for their nodes and their shared logic only; the
                // choice makes them again from the table (`SeqPending::pick`), so the builds of
                // every register are never alive at once.
                let builds =
                    dff_builds(&mut b, &info, &fit, mode, &shapes, dl).map_err(|d| vec![d])?;
                shared.note(&builds);
                regs.push(RegPlan {
                    seq,
                    fit,
                    mode,
                    builds: u32::try_from(builds.len()).unwrap_or(u32::MAX),
                });
            }
            other => {
                let binding = bind_one(&mut b, seq, &info, &other, &shapes).map_err(|d| vec![d])?;
                if let Some(note) = latch_note(&info, &other, &shapes, &module, &name) {
                    map.notes.push(note);
                }
                map.bindings.push(binding);
            }
        }
        made = b.into_made();
    }
    Ok(SeqPending {
        shapes,
        map,
        module,
        made,
        regs,
        uses: shared.uses,
        new_lits: shared.lits.into_values().collect(),
        level_ps: dl.level_ps,
    })
}

/// The builds of one register: every view of it on every flop that fits, with the multiplexer
/// of the test-ready mapping in front of the data pin for `ScanMode::Mux`. A function of the
/// register and the table of the gates made, so the choice can make them again.
fn dff_builds(
    b: &mut Builder<'_>,
    info: &SeqInfo,
    fit: &[usize],
    mode: ScanMode,
    shapes: &Shapes,
    dl: crate::matchlib::DelayEstimate,
) -> Result<Vec<Build>, Diagnostic> {
    let seen = views(b.ir(), info);
    let mux = if mode == ScanMode::Mux {
        shapes.scan.as_ref().and_then(|c| c.mux)
    } else {
        None
    };
    let mut builds = Vec::new();
    for &i in fit {
        for v in &seen {
            let mut bd = build_dff(b, info, v, i, &shapes.flops[i], dl)?;
            if let Some(mx) = mux {
                // The multiplexer adds its area and one delay to the data path.
                bd.mux = true;
                bd.extra = mx.area;
                if let Some(path) = bd.paths.first_mut() {
                    for x in &mut path.1 {
                        x.1 += dl.mux_ps;
                    }
                }
            }
            builds.push(bd);
        }
    }
    Ok(builds)
}

/// A register with builds: what the choice needs to make them again.
#[derive(Debug)]
struct RegPlan {
    seq: SeqId,
    /// The flops that fit it, and how the test-ready mapping treats it.
    fit: Vec<usize>,
    mode: ScanMode,
    /// The number of its builds, the cost of its choice.
    builds: u32,
}

/// What the choice reads of the builds of all registers together: how many registers use each
/// new node, and the new literals to price (ascending by literal).
#[derive(Default)]
struct Shared {
    uses: BTreeMap<NodeId, u32>,
    lits: BTreeMap<u32, Lit>,
}

impl Shared {
    fn note(&mut self, builds: &[Build]) {
        let nodes: BTreeSet<NodeId> = builds
            .iter()
            .flat_map(|b| b.logic.iter().map(|(l, _)| l.node()))
            .collect();
        for n in nodes {
            *self.uses.entry(n).or_insert(0) += 1;
        }
        for b in builds {
            for (l, bases) in &b.logic {
                if l.node().raw() != 0 && !bases.iter().any(|x| x.node() == l.node()) {
                    self.lits.insert(l.raw(), *l);
                }
            }
        }
    }
}

/// Removes the logic of the builds that lost: every node the builder made that no pin of a
/// binding reaches.
fn drop_losers(ir: &mut BitIr, made: &Made, bindings: &[SeqBinding]) -> Result<(), Diagnostic> {
    let created: BTreeSet<NodeId> = made.values().map(|l| l.node()).collect();
    let roots: Vec<NodeId> = bindings
        .iter()
        .flat_map(|b| b.pins.iter().map(|p| p.lit.node()))
        .filter(|n| created.contains(n))
        .collect();
    crate::dce::kill_unread_among(ir, &roots, false, &created).map(|_| ())
}

/// The build of a register: the smallest area, unless its data path is longer than the
/// longest path of the module `crit` plus the setup time of its own data pin; then the
/// smallest area among the builds whose data path (with that bound as the floor) is less than
/// one level of logic longer than the shortest one. The estimate does not tell paths apart by
/// less, so a flop is not changed for a setup time a few ps shorter. Ties go to the lower cell,
/// then the earlier build. Returns the build and whether the delay decided.
fn choose(builds: &[Build], sh: &Shapes, pricer: &Pricer<'_>, crit: f64) -> (usize, bool) {
    let costs: Vec<(f64, f64, LibCellId)> = builds
        .iter()
        .map(|b| {
            let s = &sh.flops[b.shape];
            (pricer.area(b, s, sh.inv_area), pricer.delay(b), s.cell)
        })
        .collect();
    let pick = |key: &dyn Fn(usize) -> (f64, f64)| -> usize {
        let mut best = 0;
        for i in 1..costs.len() {
            let (a, b) = (key(i), key(best));
            let ord =
                a.0.total_cmp(&b.0)
                    .then(a.1.total_cmp(&b.1))
                    .then(costs[i].2.cmp(&costs[best].2));
            if ord.is_lt() {
                best = i;
            }
        }
        best
    };
    let by_area = pick(&|i| (costs[i].0, costs[i].1));
    let a = &builds[by_area];
    let bound = crit + sh.flops[a.shape].setup(sh.flops[a.shape].sync.d);
    // The fastest data path, and every build less than one level of logic slower than it. The
    // build of the smallest area stays when it is one of them (so its own tie break stands).
    let unit = pricer.level_ps.max(1.0);
    let fastest = costs
        .iter()
        .map(|p| p.1.max(bound))
        .fold(f64::INFINITY, f64::min);
    let slow = |i: usize| f64::from(u8::from(costs[i].1.max(bound) >= fastest + unit));
    if slow(by_area) == 0.0 {
        return (by_area, false);
    }
    let by_delay = pick(&|i| (slow(i), costs[i].0));
    (by_delay, true)
}

/// The most nodes `map_seq` adds for one register over all its builds, before the builds that
/// lose are removed: the multiplexer (three), the synchronous control on the data before and
/// after it, the OR that opens the enable, and the control under the enable on the data.
pub const DFF_NODES: u32 = 7;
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
#[derive(Debug)]
struct Shapes {
    /// The plain flops, then with the test-ready mapping the scan cells (`scan.is_some()`).
    flops: Vec<FlopShape>,
    /// The test-ready mapping, when it is on.
    scan: Option<ScanCfg>,
    latches: Vec<LatchShape>,
    gates: Vec<GateShape>,
    /// The number of usable clock gates of any kind, for the message of `SYN0403`.
    usable_gates: usize,
    inv_area: f64,
    or_area: f64,
}

/// The plan of every element of a module and the classes of its flops.
type Planned = (Vec<(SeqId, Plan)>, ScanNames);

/// The options of the test-ready mapping and the multiplexer they may use.
#[derive(Debug)]
struct ScanCfg {
    map: ScanMap,
    mux: Option<ScanMux>,
}

/// Chooses a cell for every latch and clock gate and the candidate flops of every register,
/// or reports every element that has none. Also the flops of each class of the test-ready
/// mapping, for its notes.
fn plan_all(
    ir: &BitIr,
    m: BModuleId,
    sh: &Shapes,
    module: &str,
) -> Result<Planned, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut plans = Vec::new();
    let mut names = ScanNames::default();
    for n in ir.nodes_of(m) {
        let Some(seq) = ir.seq_of(n) else { continue };
        let info = ir.seq_info(seq);
        let name = ir.str(ir.seq_name(seq));
        match info.kind {
            NodeKind::Dff => {
                let reg = sc_core::reg_name::make(name);
                let excluded = sh.scan.as_ref().is_some_and(|c| names.hit(&c.map, &reg));
                match plan_dff(&info, excluded, sh) {
                Ok((shapes, mode)) => {
                    let has_mux = sh.scan.as_ref().is_some_and(|c| c.mux.is_some());
                    names.add(mode, &reg, has_mux);
                    plans.push((seq, Plan::Dff { shapes, mode }));
                }
                Err(why) => errors.push(Diagnostic::new(
                    SYN0404,
                    format!("module {module}: no usable flop for register {name}: {why}"),
                )),
                }
            }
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
            _ => match plan_gate(&info, &sh.gates, sh.inv_area, sh.or_area, sh.scan.is_some()) {
                Some((shape, fold_test)) => {
                    if sh.scan.is_some() && sh.gates[shape].cg.test_pin.is_none() {
                        names.no_test_gate += 1;
                    }
                    plans.push((seq, Plan::Gate { shape, fold_test }));
                }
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
    errors.extend(names.error(module));
    if errors.is_empty() {
        Ok((plans, names))
    } else {
        Err(errors)
    }
}

/// Binds the pins of a latch or a clock gate.
fn bind_one(
    b: &mut Builder<'_>,
    seq: SeqId,
    info: &SeqInfo,
    plan: &Plan,
    sh: &Shapes,
) -> Result<SeqBinding, Diagnostic> {
    let (cell, area, pins, q) = match *plan {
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
        Plan::Dff { .. } => unreachable!("a register is bound after the cuts"),
    };
    Ok(SeqBinding {
        seq,
        cell,
        area,
        pins,
        q,
        mux: None,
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
        // Two registers, a latch and a clock gate need up to 7 + 7 + 0 + 1 nodes.
        let plans = [
            (
                SeqId::new(0),
                Plan::Dff {
                    shapes: vec![0],
                    mode: ScanMode::Off,
                },
            ),
            (
                SeqId::new(1),
                Plan::Dff {
                    shapes: vec![0],
                    mode: ScanMode::Off,
                },
            ),
            (SeqId::new(2), Plan::Latch { shape: 0 }),
            (
                SeqId::new(3),
                Plan::Gate {
                    shape: 0,
                    fold_test: true,
                },
            ),
        ];
        assert!(reserve(100, &plans, 115).is_ok());
        let e = reserve(100, &plans, 114).unwrap_err();
        assert_eq!(*e.code(), BIT0002);
        assert!(
            e.message.contains("up to 15 more nodes") && e.message.contains("it has 100"),
            "{}",
            e.message
        );
        // The sum does not wrap.
        assert!(reserve(u32::MAX, &plans, u32::MAX).is_err());
    }

    /// The builds of many registers priced with the chunks forced small (a chunk of one
    /// literal or one register) and at several thread counts choose what one chunk chooses.
    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "m, a, b, d, k, q are the module, two inputs, the data, the register index and its output"
    )]
    fn the_pricing_does_not_depend_on_the_chunks_or_the_thread_count() {
        use sc_bit::DffSpec;
        use sc_kernel::determinism_check;
        use std::sync::Arc;
        let dir = sc_testdata::sky130_hd();
        let file = |p: &std::path::Path| sc_libbuild::SourceFile {
            bytes: std::fs::read(p).unwrap(),
            path: p.display().to_string(),
        };
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = sc_libbuild::LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let lib = sc_db::LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(sc_libbuild::build(&inputs, "test").unwrap().library),
        };
        let set = sc_db::LibSet::from_libraries("tt", vec![lib]).unwrap();
        let ml = MatchLib::new(&set, &crate::DontUse::none()).unwrap();
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let en = ir.add_input(m, "en", 0).unwrap();
        let rst = ir.add_input(m, "rst", 0).unwrap();
        let ins: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
        for k in 0..24_usize {
            let a = ins[k % 8];
            let b = ins[(k * 3 + 1) % 8];
            let d = if k % 3 == 0 {
                ir.xor(m, a, b, None).unwrap()
            } else {
                ir.and(m, a.not(), b, None).unwrap()
            };
            let spec = DffSpec {
                clk,
                d,
                en: (k % 2 == 0).then_some(en),
                async_ctrl: None,
                sync_ctrl: (k % 4 < 2).then_some((rst, SetReset::Reset)),
            };
            let (_, q) = ir.dff(m, spec, "q", None).unwrap();
            ir.add_output(m, "q", u32::try_from(k).unwrap(), q).unwrap();
        }
        let pending = map_seq_build(&mut ir, m, &ml, MAX_NODES).unwrap();
        let nodes = ir.nodes_of(m);
        let render = |chunk: u64| {
            format!(
                "{:?}",
                pending.price_in(&ir, m, &ml, &nodes, (6, 8), &MinArea::new(&ml), chunk)
            )
        };
        let want = render(u64::MAX);
        assert_eq!(want.matches("SeqBinding").count(), 24, "{want}");
        for chunk in [1, 3, TASK_COST] {
            assert_eq!(determinism_check(|| render(chunk)), want, "chunk {chunk}");
        }
    }

    #[test]
    fn shared_logic_is_charged_once_over_its_registers() {
        use std::sync::Arc;
        let dir = sc_testdata::sky130_hd();
        let file = |p: &std::path::Path| sc_libbuild::SourceFile {
            bytes: std::fs::read(p).unwrap(),
            path: p.display().to_string(),
        };
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = sc_libbuild::LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let lib = sc_db::LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(sc_libbuild::build(&inputs, "test").unwrap().library),
        };
        let set = sc_db::LibSet::from_libraries("tt", vec![lib]).unwrap();
        let ml = MatchLib::new(&set, &crate::DontUse::none()).unwrap();
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let e = ir.add_input(m, "e", 0).unwrap();
        let r = ir.add_input(m, "r", 0).unwrap();
        let o = ir.and(m, e.not(), r.not(), None).unwrap().not();
        ir.add_output(m, "o", 0, o).unwrap();
        let cuts = crate::map::enumerate_priced(&ir, m, 6, 8, &ml);
        let none = BTreeMap::new();
        let mut pricer = Pricer {
            lib: &ml,
            cuts: &cuts,
            matchers: Matchers::default(),
            flows: Vec::new(),
            depth: depths(&Body::new(&ir, m, &ir.nodes_of(m), None), &cuts, TASK_COST),
            level_ps: 1.0,
            uses: &none,
        };
        let one = pricer.marginal(o, &[e, r]);
        assert!(one > 0.0, "{one}");
        let many = BTreeMap::from([(o.node(), 32)]);
        pricer.uses = &many;
        let shared = pricer.marginal(o, &[e, r]);
        assert!((shared * 32.0 - one).abs() < 1e-9, "{one} {shared}");
    }

    fn table(vars: Vec<FnVar>, f: impl Fn(&dyn Fn(usize) -> bool) -> bool) -> Function {
        let n = vars.len();
        let mut bits = 0u64;
        for r in 0..1u64 << n {
            if f(&|i| r >> i & 1 == 1) {
                bits |= 1 << r;
            }
        }
        Function::TruthTable { vars, bits }
    }

    #[test]
    fn the_synchronous_function_of_a_flop_is_read_by_function() {
        use FnVar::{Pin, State};
        // A plain flop and an enable flop with the enable at either level.
        let plain = table(vec![Pin(1)], |x| x(0));
        assert_eq!(
            sync_fn_of(&plain),
            Some(SyncFn {
                d_high: true,
                d: 1,
                en: None,
                ctl: None
            })
        );
        let low = table(vec![Pin(1), Pin(2), State(0)], |x| {
            if x(1) { x(2) } else { x(0) }
        });
        assert_eq!(
            sync_fn_of(&low).unwrap().en,
            Some(Level {
                pin: 2,
                high: false
            })
        );
        // The ASAP7 form: the state variable is the complement of the data.
        let inverted = table(vec![Pin(0)], |x| !x(0));
        let f = sync_fn_of(&inverted).unwrap();
        assert_eq!((f.d, f.d_high, f.en, f.ctl), (0, false, None, None));
        assert!(sync_fn_of(&table(vec![Pin(0)], |x| x(0))).unwrap().d_high);
        // A synchronous reset on a pin called DE: the names do not count.
        let reset = table(vec![Pin(0), Pin(1)], |x| x(0) && !x(1));
        let f = sync_fn_of(&reset).unwrap();
        assert_eq!(f.d, 0);
        assert_eq!(
            f.ctl,
            Some(SyncCtl {
                level: Level { pin: 1, high: true },
                kind: SetReset::Reset,
                en_first: false
            })
        );
        // An enable and an active-low set in both priorities.
        for en_first in [false, true] {
            let t = table(vec![Pin(0), Pin(1), Pin(2), State(0)], |x| {
                let (d, e, sn, q) = (x(0), x(1), x(2), x(3));
                match (en_first, e, sn) {
                    (false, _, false) | (true, true, false) => true,
                    (_, true, _) => d,
                    _ => q,
                }
            });
            let f = sync_fn_of(&t).unwrap();
            assert_eq!(f.d, 0);
            assert_eq!(f.en, Some(Level { pin: 1, high: true }));
            assert_eq!(
                f.ctl,
                Some(SyncCtl {
                    level: Level {
                        pin: 2,
                        high: false
                    },
                    kind: SetReset::Set,
                    en_first
                })
            );
        }
        // A scan multiplexer is no enable and no control.
        let scan = table(
            vec![Pin(0), Pin(1), Pin(2)],
            |x| {
                if x(2) { x(1) } else { x(0) }
            },
        );
        assert_eq!(sync_fn_of(&scan), None);
    }

    #[test]
    fn latch_with_enable_also_is_refused() {
        let mut cell = SeqCell {
            cell: LibCellId::new(0),
            area: 1.0,
            seq: sc_db::library::Sequential {
                kind: sc_db::library::SeqKind::Latch,
                clocked_on: Some(table(vec![FnVar::Pin(0)], |x| x(0))),
                next_state: Some(table(vec![FnVar::Pin(1)], |x| x(0))),
                clear: None,
                preset: None,
                clocked_on_also: None,
                clear_preset_var1: None,
                clear_preset_var2: None,
                clock_gate: None,
                scan: None,
            },
            q_pin: Some(2),
            qn_pin: None,
            setup_ps: Vec::new(),
        };
        let plain = latch_shape(&cell).expect("plain latch is accepted");
        assert_eq!(plain.d, 1);
        assert_eq!(plain.gate, Level { pin: 0, high: true });
        cell.seq.clocked_on_also = Some(table(vec![FnVar::Pin(3)], |x| x(0)));
        assert!(latch_shape(&cell).is_none());
    }
}
