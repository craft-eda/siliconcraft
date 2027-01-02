//! The usable cells of the loaded libraries, ready for mapping.
//!
//! [`MatchLib::new`] reads a [`LibSet`] once and keeps:
//!
//! - every usable combinational cell with one output and a truth table of at most 6 inputs,
//!   grouped by NPN class (Burch and Long, ICCAD 1992) and sorted by area, then by `LibCellId`;
//! - the smallest inverter;
//! - the usable flops, latches and clock gates with their [`Sequential`] data;
//! - the usable cells with a three-state output;
//! - the usable tie cells;
//! - the cells with two or more outputs, indexed by the NPN class of their outputs or left
//!   out with a reason ([`multi`]).
//!
//! A cell is usable when its Liberty `dont_use` flag is off, no pattern of
//! `synth.dont_use` matches its name and it has no special purpose ([`usable`]). A cell
//! without a Liberty area cannot be priced and is left out.

pub mod delay;
pub mod dont_use;
pub mod multi;
pub use craft_logic::npn;
pub mod tie;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;

use craft_api::diag::Diagnostic;
use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{
    FnVar, Function, Library, Master, MasterClass, PinDirection, PinUse, Repeater, SeqKind,
    Sequential,
};

pub use delay::{ArcDelay, DelayEstimate};
pub use dont_use::{DontUse, Reason, unusable_reason, usable};
pub use multi::{MatchedOutput, MultiCell, MultiLeftOut, MultiMatch, MultiOutput, MultiReason};
pub use tie::{TieCell, best_tie, tie_cell};

use crate::codes::{SYN0301, SYN0304, SYN0306};
use multi::MultiIndex;
use npn::{Transform, between, canonical, canonical_all, mask};

/// A library cell that implements a target function.
///
/// With `f` the target of `k` leaves: variable `i` of the cell function (the `i`-th entry of
/// `vars` of the truth table of its output pin) is fed by leaf `perm[i]`, negated when bit `i`
/// of `in_neg` is set, and the output is negated when `out_neg` is set. Then
/// `f(x) = out_neg ^ cell(x[perm[0]] ^ in_neg[0], x[perm[1]] ^ in_neg[1], ...)`. Entries of
/// `perm` from the input count of the cell on are the identity. A cell of [`MatchLib::matches`]
/// has `k` inputs and each leaf feeds one. A cell with a tied pair
/// ([`MatchLib::with_tied_pins`], [`MatchLib::matches_all`] only) has `k + 1` inputs: one leaf
/// feeds two of them, one plain and one negated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    /// The cell.
    pub cell: LibCellId,
    /// The leaf that feeds each input of the cell.
    pub perm: [u8; 6],
    /// Bit `i` negates the leaf at input `i` of the cell.
    pub in_neg: u8,
    /// The output of the cell is negated.
    pub out_neg: bool,
    /// The area of the cell in square microns.
    pub area: f64,
}

/// A combinational cell in an NPN class, with the transform from its function to the
/// canonical form of the class.
#[derive(Clone, Debug)]
struct Member {
    cell: LibCellId,
    area: f64,
    to_canonical: Transform,
}

/// A cell of `k + 1` inputs with two of them on one signal in opposite phases, as a function
/// of `k` variables (cell inputs bridged together, Benini and De Micheli, TODAES 1997, here
/// with one of the two complemented). An AND-OR-invert of two pairs with one input of each
/// pair tied this way is the inverting multiplexer.
#[derive(Clone, Debug)]
struct Tied {
    cell: LibCellId,
    area: f64,
    /// The variable of the tied function that feeds each input of the cell.
    var_of: [u8; 6],
    /// Bit `i` negates input `i` of the cell against its variable: the second pin of the pair.
    neg: u8,
    /// From the tied function to the canonical form of its class.
    to_canonical: Transform,
}

/// The function of `k - 1` variables of the cell function `bits` of `k` inputs with input `j`
/// on the complement of input `i` (`i < j`), and the variable of each input. `None` when the
/// function does not read every variable.
#[allow(
    clippy::many_single_char_names,
    reason = "the indices of a truth table: inputs, variables and rows"
)]
fn tie_pair(bits: u64, k: u8, i: usize, j: usize) -> Option<(u64, [u8; 6])> {
    let n = usize::from(k);
    let mut var_of = [0u8; 6];
    let mut next = 0u8;
    for (p, v) in var_of.iter_mut().enumerate().take(n) {
        if p != j {
            *v = next;
            next += 1;
        }
    }
    var_of[j] = var_of[i];
    let m = n - 1;
    let mut g = 0u64;
    for y in 0..1usize << m {
        let mut z = 0usize;
        for (p, v) in var_of.iter().enumerate().take(n) {
            z |= ((y >> v & 1) ^ usize::from(p == j)) << p;
        }
        g |= (bits >> z & 1) << y;
    }
    let reads_all = (0..m).all(|v| {
        (0..1usize << m)
            .filter(|y| y >> v & 1 == 0)
            .any(|y| g >> y & 1 != g >> (y | 1 << v) & 1)
    });
    reads_all.then_some((g, var_of))
}

/// The tied forms of the usable cells of `classes` that are smaller than every cell of their
/// class: for each cell of 3 to 6 inputs and each pair of its inputs, the function with the
/// pair on one variable in opposite phases, kept when it reads every variable and no cell of
/// its class has an area as small. One form for each cell and class, the first pair in pin
/// order; a class lists its forms by area, then cell.
fn tied_forms(
    classes: &BTreeMap<(u8, u64), Vec<Member>>,
    cell_tts: &BTreeMap<LibCellId, (u8, u64)>,
    areas: &[f64],
) -> BTreeMap<(u8, u64), Vec<Tied>> {
    let mut out: BTreeMap<(u8, u64), Vec<Tied>> = BTreeMap::new();
    for (&cell, &(k, bits)) in cell_tts {
        if !(3..=6).contains(&k) {
            continue;
        }
        let area = areas[cell.index()];
        for i in 0..usize::from(k) {
            for j in i + 1..usize::from(k) {
                let Some((g, var_of)) = tie_pair(bits, k, i, j) else {
                    continue;
                };
                let (canon, to_canonical) = canonical(g, k - 1);
                let plain = classes
                    .get(&(k - 1, canon))
                    .and_then(|v| v.first())
                    .map_or(f64::INFINITY, |m| m.area);
                if area + TIED_GAIN_UM2 > plain {
                    continue;
                }
                let forms = out.entry((k - 1, canon)).or_default();
                if forms.iter().any(|t| t.cell == cell) {
                    continue;
                }
                forms.push(Tied {
                    cell,
                    area,
                    var_of,
                    neg: 1 << j,
                    to_canonical,
                });
            }
        }
    }
    for v in out.values_mut() {
        by_area(v, |t| (t.area, t.cell));
    }
    out
}

/// What a tied form must save against the smallest cell of its class to be kept, the tie
/// tolerance of the cover.
const TIED_GAIN_UM2: f64 = 1e-9;

/// A cell that is left out of the classes because it is not usable, kept so that a mapper can
/// say that only such cells would have covered a function.
#[derive(Clone, Debug, PartialEq)]
pub struct Excluded {
    /// The cell.
    pub cell: LibCellId,
    /// The cell name.
    pub name: String,
    /// Why it is not usable.
    pub reason: Reason,
}

/// A usable flop, latch or clock gate.
#[derive(Clone, Debug, PartialEq)]
pub struct SeqCell {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
    /// Its sequential data: clock, next state, clear, preset and the clock-gate roles.
    pub seq: Sequential,
    /// The index in `Master::pins` of the output that carries the stored value (for a clock
    /// gate, the gated clock). `None` when the cell has no such output, for example a latch
    /// with only an inverted output.
    pub q_pin: Option<u16>,
    /// The index in `Master::pins` of the output that carries the complement of the stored
    /// value (the second state variable of the `ff` group, `IQ_N`), if the cell has one.
    pub qn_pin: Option<u16>,
    /// The setup time of each input pin with a setup arc, in ps, ascending by pin
    /// ([`delay::setup_ps`]).
    pub setup_ps: Vec<(u16, f64)>,
}

impl SeqCell {
    /// The setup time of input pin `pin` in ps, 0 when it has no setup arc.
    #[must_use]
    pub fn setup(&self, pin: u16) -> f64 {
        self.setup_ps
            .iter()
            .find(|(p, _)| *p == pin)
            .map_or(0.0, |(_, s)| *s)
    }
}

/// The 2-input multiplexer the test-ready mapping puts in front of the data pin of a flop that
/// has no scan twin: the smallest usable cell whose single output is `sel ? hi : lo` over three
/// signal inputs, else the smallest usable cell whose output is `(lo & sel_n) | (hi & sel)`
/// over four (an AND-OR cell, for libraries with no multiplexer), where `sel_n` carries the
/// complement of `sel`. All pins are indices in `Master::pins`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScanMux {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
    /// The input taken while `sel` is 0: the data input of the flop.
    pub lo: u16,
    /// The input taken while `sel` is 1.
    pub hi: u16,
    /// The select input.
    pub sel: u16,
    /// The input that must carry the complement of `sel`, for an AND-OR cell; `None` for a
    /// multiplexer.
    pub sel_n: Option<u16>,
    /// The output.
    pub out: u16,
}

/// The cell with a complement output that replaces a flop whose stored value is read in both
/// phases: the same flop and one more output, the complement of the stored value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlopTwin {
    /// The twin cell.
    pub cell: LibCellId,
    /// The output of the twin that carries the complement, an index in its `Master::pins`.
    pub qn_pin: u16,
    /// The area of the twin less the area of the flop, in square microns: at most the area of
    /// the inverter that the complement would need otherwise.
    pub extra_um2: f64,
}

/// A usable cell with a three-state output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriStateCell {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
}

/// The areas that the technology-independent optimisation prices a node by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaEstimate {
    /// The smallest area of a usable cell whose function is a 2-input AND in any phase (an
    /// AND, NAND, OR or NOR of two inputs, each input negated or not), in square microns.
    /// `None` when no usable cell is one.
    pub and2_um2: Option<f64>,
    /// The smallest area of a usable 2-input XOR or XNOR cell, in square microns. `None` when
    /// no usable cell is one.
    pub xor2_um2: Option<f64>,
}

/// The buffer that drives a region output with no gate of its own: its cell and the pin
/// indices (of `Master::pins`) of its input and output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionBuffer {
    /// The cell.
    pub cell: LibCellId,
    /// The input pin.
    pub input: u16,
    /// The output pin.
    pub output: u16,
}

/// The usable cells of a library set. See the module documentation.
#[derive(Clone, Debug)]
pub struct MatchLib {
    buffer: Option<RegionBuffer>,
    classes: BTreeMap<(u8, u64), Vec<Member>>,
    inverter: (LibCellId, f64),
    flops: Vec<SeqCell>,
    /// The usable flops that are scan cells (`Sequential::scan`), smallest first; they are in
    /// `flops` too.
    scan_flops: Vec<SeqCell>,
    /// The smallest usable 2-input multiplexer, for a flop without a scan twin.
    scan_mux: Option<ScanMux>,
    latches: Vec<SeqCell>,
    clock_gates: Vec<SeqCell>,
    tristates: Vec<TriStateCell>,
    ties: Vec<TieCell>,
    /// The twin with a complement output of each usable flop that has one, by `LibCellId`.
    twins: BTreeMap<LibCellId, FlopTwin>,
    estimate: AreaEstimate,
    delays: DelayEstimate,
    /// The pin of `Master::pins` that feeds each variable of the function of a usable cell.
    var_pins: BTreeMap<LibCellId, Vec<u16>>,
    /// The truth table `(k, bits)` of each usable combinational cell, by `LibCellId`.
    cell_tts: BTreeMap<LibCellId, (u8, u64)>,
    /// The cells of the classes that are not usable, by class.
    excluded: BTreeMap<(u8, u64), Vec<Excluded>>,
    /// The signatures (`npn::signature`) of the classes, so a function of no class is known
    /// without its canonical form.
    signatures: BTreeSet<(u8, u128)>,
    /// The area of every cell of the libraries that has one, by `LibCellId::index`; NaN for
    /// a cell without.
    areas: Vec<f64>,
    /// The cells with several outputs, indexed or left out.
    multi: MultiIndex,
    /// The canonical forms the matches have searched so far.
    canon: CanonMemo,
    /// The tied forms of the cells, by class; empty unless [`MatchLib::with_tied_pins`]
    /// turned them on.
    tied: BTreeMap<(u8, u64), Vec<Tied>>,
}

/// The most functions [`CanonMemo`] keeps: a key and a form of 16 bytes each and their share of
/// a node of the map, a few megabytes in all.
const CANON_MEMO_MAX: usize = 1 << 16;

/// The canonical form of the functions that [`MatchLib::matches`] was asked for, by `(k, bits)`.
/// A cover asks for the same functions in every region and every round, and the search of a
/// function of six inputs visits 46080 transforms. The form is a pure function of the key, so
/// which thread fills an entry, and whether it is found, changes no result. At most `max`
/// entries are kept ([`CANON_MEMO_MAX`]); a function past that is searched at every call. A
/// clone of the library starts with an empty memo.
#[derive(Debug)]
struct CanonMemo {
    forms: RwLock<BTreeMap<(u8, u64), (u64, npn::Transform)>>,
    max: usize,
}

impl Default for CanonMemo {
    fn default() -> CanonMemo {
        CanonMemo {
            forms: RwLock::new(BTreeMap::new()),
            max: CANON_MEMO_MAX,
        }
    }
}

impl Clone for CanonMemo {
    fn clone(&self) -> CanonMemo {
        CanonMemo {
            forms: RwLock::new(BTreeMap::new()),
            max: self.max,
        }
    }
}

impl CanonMemo {
    /// The canonical form of the function `bits` of `k` variables with the first transform
    /// that gives it ([`canonical`]); `bits` has no bit above row `2^k`.
    fn form(&self, bits: u64, k: u8) -> (u64, npn::Transform) {
        debug_assert_eq!(
            bits & !mask(k),
            0,
            "the rows above 2^k are masked by the caller"
        );
        let key = (k, bits);
        if let Some(v) = self.forms.read().ok().and_then(|m| m.get(&key).copied()) {
            return v;
        }
        let v = canonical(bits, k);
        if let Ok(mut m) = self.forms.write()
            && m.len() < self.max
        {
            m.insert(key, v);
        }
        v
    }
}

/// The truth table `(k, bits)` of a single-output combinational cell with 1 to 6 inputs, each
/// of its signal input pins a variable of the function.
pub(crate) fn comb_function(m: &Master) -> Option<(u8, u64)> {
    // The supply pins are `inout` pins with the use power or ground; any other `inout` pin
    // makes the cell not a plain gate.
    if m.pins
        .iter()
        .any(|p| p.direction == PinDirection::Inout && p.use_ == PinUse::Signal)
    {
        return None;
    }
    let mut outs = m
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output);
    let out = outs.next()?;
    if outs.next().is_some() || out.use_ != PinUse::Signal || out.three_state.is_some() {
        return None;
    }
    let Some(Function::TruthTable { vars, bits }) = &out.function else {
        return None;
    };
    let k = u8::try_from(vars.len())
        .ok()
        .filter(|k| (1..=6).contains(k))?;
    // A signal input that the function does not use would float in a netlist.
    let signal_inputs = m
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
        .count();
    if signal_inputs != vars.len() {
        return None;
    }
    let mut seen = BTreeSet::new();
    for v in vars {
        let FnVar::Pin(p) = v else {
            return None;
        };
        let pin = m.pins.get(usize::from(*p))?;
        if pin.direction != PinDirection::Input || !seen.insert(*p) {
            return None;
        }
    }
    Some((k, bits & mask(k)))
}

/// The output pin that carries the stored value: the pin whose function is the first state
/// variable, or the gated clock output of a clock gate.
pub(crate) fn q_pin_of(m: &Master, seq: &Sequential) -> Option<u16> {
    if let Some(g) = &seq.clock_gate {
        return Some(g.out);
    }
    m.pins
        .iter()
        .position(|p| {
            p.direction == PinDirection::Output
                && matches!(
                    &p.function,
                    Some(Function::TruthTable { vars, bits })
                        if vars.as_slice() == [FnVar::State(0)] && bits & 3 == 2
                )
        })
        .and_then(|i| u16::try_from(i).ok())
}

/// The output pin that carries the complement of the stored value: the pin whose function is
/// the second state variable.
pub(crate) fn qn_pin_of(m: &Master) -> Option<u16> {
    m.pins
        .iter()
        .position(|p| {
            p.direction == PinDirection::Output
                && matches!(
                    &p.function,
                    Some(Function::TruthTable { vars, bits })
                        if vars.as_slice() == [FnVar::State(1)] && bits & 3 == 2
                )
        })
        .and_then(|i| u16::try_from(i).ok())
}

/// A function with its pin variables named, so two cells whose pins sit at other positions
/// compare. `None` for a function that is not a truth table.
/// A truth table over variables named by pin name or state number.
type Named = (Vec<(Option<String>, u8)>, u64);

/// An absent function is the empty table with all bits set, which no function has.
fn named(m: &Master, f: Option<&Function>) -> Option<Named> {
    let Some(f) = f else {
        return Some((Vec::new(), u64::MAX));
    };
    let Function::TruthTable { vars, bits } = f else {
        return None;
    };
    let vars = vars
        .iter()
        .map(|v| match v {
            FnVar::Pin(p) => m
                .pins
                .get(usize::from(*p))
                .map(|q| (Some(q.name.clone()), 0)),
            FnVar::State(s) => Some((None, *s)),
        })
        .collect::<Option<Vec<_>>>()?;
    Some((vars, *bits))
}

/// The twin of flop `a` among the usable flops: a flop of the same behaviour (the same clock,
/// next state and asynchronous controls, the same pins and outputs by name) with one more
/// output that is the complement of the stored value. The smallest such cell, when it costs
/// no more than `inverter_um2` more than `a`; the stored value of a cell with both an
/// asynchronous clear and a preset is left alone (its complement output is not the complement
/// while both act).
fn twin_of(libs: &LibSet, a: &SeqCell, flops: &[SeqCell], inverter_um2: f64) -> Option<FlopTwin> {
    let ma = libs.master(a.cell);
    let sa = &a.seq;
    if a.qn_pin.is_some() || a.q_pin.is_none() || (sa.clear.is_some() && sa.preset.is_some()) {
        return None;
    }
    let key = |m: &Master, s: &Sequential| {
        Some((
            named(m, s.clocked_on.as_ref())?,
            named(m, s.next_state.as_ref())?,
            named(m, s.clear.as_ref())?,
            named(m, s.preset.as_ref())?,
            s.clocked_on_also.is_none(),
        ))
    };
    let ka = key(ma, sa)?;
    let others = |m: &Master| {
        m.pins
            .iter()
            .filter(|p| p.direction != PinDirection::Output)
            .map(|p| (p.name.clone(), p.direction as u8, p.use_ as u8))
            .collect::<BTreeSet<_>>()
    };
    let in_a = others(ma);
    let mut best: Option<FlopTwin> = None;
    for b in flops {
        let (Some(qn), Some(_)) = (b.qn_pin, b.q_pin) else {
            continue;
        };
        let mb = libs.master(b.cell);
        let extra = b.area - a.area;
        if b.seq.kind != sa.kind
            || extra > inverter_um2 + 1e-9
            || key(mb, &b.seq).as_ref() != Some(&ka)
            || others(mb) != in_a
        {
            continue;
        }
        // Every output of `a` is an output of `b` with the same function, and `b` has the
        // complement output besides.
        let same_outputs = ma
            .pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output)
            .all(|p| {
                mb.pins.iter().any(|q| {
                    q.name == p.name
                        && q.direction == PinDirection::Output
                        && named(mb, q.function.as_ref()).is_some()
                        && named(mb, q.function.as_ref()) == named(ma, p.function.as_ref())
                })
            });
        let n_out = |m: &Master| {
            m.pins
                .iter()
                .filter(|p| p.direction == PinDirection::Output)
                .count()
        };
        if !same_outputs || n_out(mb) != n_out(ma) + 1 {
            continue;
        }
        let t = FlopTwin {
            cell: b.cell,
            qn_pin: qn,
            extra_um2: extra,
        };
        if best.is_none_or(|x| extra < x.extra_um2) {
            best = Some(t);
        }
    }
    best
}

fn has_tri_state_output(m: &Master) -> bool {
    m.pins
        .iter()
        .any(|p| p.direction == PinDirection::Output && p.three_state.is_some())
}

fn by_area<T>(v: &mut [T], key: impl Fn(&T) -> (f64, LibCellId)) {
    v.sort_by(|a, b| {
        let (aa, ai) = key(a);
        let (ba, bi) = key(b);
        aa.total_cmp(&ba).then(ai.cmp(&bi))
    });
}

/// The cells found so far, by kind.
#[derive(Default)]
struct Found {
    classes: BTreeMap<(u8, u64), Vec<Member>>,
    inverter: Option<(LibCellId, f64)>,
    flops: Vec<SeqCell>,
    latches: Vec<SeqCell>,
    clock_gates: Vec<SeqCell>,
    tristates: Vec<TriStateCell>,
    ties: Vec<TieCell>,
    var_pins: BTreeMap<LibCellId, Vec<u16>>,
    cell_tts: BTreeMap<LibCellId, (u8, u64)>,
    excluded: BTreeMap<(u8, u64), Vec<Excluded>>,
}

/// The output pin of a combinational cell and the pins of the variables of its function in
/// variable order, if every variable is a pin. This is the one place that reads the pins of a
/// combinational cell; the netlist writer uses it too.
pub(crate) fn comb_pins(m: &Master) -> Option<(u16, Vec<u16>)> {
    let (out, pin) = m
        .pins
        .iter()
        .enumerate()
        .find(|(_, p)| p.direction == PinDirection::Output)?;
    let Some(Function::TruthTable { vars, .. }) = &pin.function else {
        return None;
    };
    let vars = vars
        .iter()
        .map(|v| match v {
            FnVar::Pin(p) => Some(*p),
            FnVar::State(_) => None,
        })
        .collect::<Option<Vec<u16>>>()?;
    Some((u16::try_from(out).ok()?, vars))
}

/// One signal output of a cell with several outputs: its pin, the pins of the variables of its
/// function in variable order, and its truth table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CombOut {
    pub(crate) pin: u16,
    pub(crate) vars: Vec<u16>,
    pub(crate) bits: u64,
}

/// The signal outputs of a combinational cell with two or more output pins, ascending by pin,
/// read from the Liberty data of the cell only: no flag, pattern or special purpose decides
/// (a netlist that holds the cell reads back whatever `usable` says). Every output must be a
/// signal that is not three-state, with a truth table of 1 to 6 variables that are all signal
/// input pins; the cell must be no flop, latch or clock gate and have no signal inout pin.
/// The error says why not. A cell with fewer than two output pins is no case of this function:
/// [`comb_pins`] reads it.
pub(crate) fn comb_outputs(m: &Master) -> Result<Vec<CombOut>, String> {
    if m.seq.is_some() {
        return Err("it is a flop, latch or clock gate".to_owned());
    }
    if m.pins
        .iter()
        .any(|p| p.direction == PinDirection::Inout && p.use_ == PinUse::Signal)
    {
        return Err("it has a signal inout pin".to_owned());
    }
    let mut outs = Vec::new();
    for (k, p) in m.pins.iter().enumerate() {
        if p.direction != PinDirection::Output {
            continue;
        }
        if p.three_state.is_some() {
            return Err(format!("its output {} is three-state", p.name));
        }
        if p.use_ != PinUse::Signal {
            return Err(format!("its output pin {} is not a signal", p.name));
        }
        let Some(Function::TruthTable { vars, bits }) = &p.function else {
            return Err(format!(
                "its output pin {} has no function that is a truth table",
                p.name
            ));
        };
        if !(1..=6).contains(&vars.len()) {
            return Err(format!(
                "the function of its output pin {} has {} variables, outside 1 to 6",
                p.name,
                vars.len()
            ));
        }
        let vars = vars
            .iter()
            .map(|v| match v {
                FnVar::Pin(q)
                    if m.pins.get(usize::from(*q)).is_some_and(|x| {
                        x.direction == PinDirection::Input && x.use_ == PinUse::Signal
                    }) =>
                {
                    Some(*q)
                }
                _ => None,
            })
            .collect::<Option<Vec<u16>>>()
            .ok_or_else(|| {
                format!(
                    "the function of its output pin {} reads a state variable or a pin that is not a signal input",
                    p.name
                )
            })?;
        outs.push(CombOut {
            pin: u16::try_from(k).map_err(|_| "it has too many pins".to_owned())?,
            vars,
            bits: *bits,
        });
    }
    Ok(outs)
}

fn pins_of(m: &Master) -> Option<Vec<u16>> {
    comb_pins(m).map(|(_, vars)| vars)
}

impl Found {
    /// Files a cell that is not usable, for the report of a mapper.
    fn add_excluded(&mut self, id: LibCellId, m: &Master, why: Reason) {
        if m.seq.is_some() || m.area_um2.is_none_or(|a| !a.is_finite()) {
            return;
        }
        let entry = Excluded {
            cell: id,
            name: m.name.clone(),
            reason: why,
        };
        if m.class != MasterClass::Core || has_tri_state_output(m) {
            return;
        }
        if let Some((k, bits)) = comb_function(m) {
            self.excluded
                .entry((k, canonical(bits, k).0))
                .or_default()
                .push(entry);
        }
    }
}

impl Found {
    /// Files a usable cell of area `area` under its kind.
    fn add(&mut self, id: LibCellId, m: &Master, lib: &Library, area: f64, d: &DontUse) {
        if let Some(seq) = &m.seq {
            if m.class == MasterClass::Core {
                let setup_ps = (0u16..)
                    .zip(&m.pins)
                    .filter(|(_, p)| p.direction == PinDirection::Input)
                    .map(|(i, _)| (i, delay::setup_ps(lib, m, i)))
                    .filter(|(_, s)| *s > 0.0)
                    .collect();
                let cell = SeqCell {
                    cell: id,
                    area,
                    seq: seq.clone(),
                    q_pin: q_pin_of(m, seq),
                    qn_pin: qn_pin_of(m),
                    setup_ps,
                };
                match seq.kind {
                    SeqKind::Flop => self.flops.push(cell),
                    SeqKind::Latch => self.latches.push(cell),
                    SeqKind::ClockGate => self.clock_gates.push(cell),
                }
            }
            return;
        }
        if let Some(tie) = tie_cell(id, m, d) {
            self.ties.push(tie);
            return;
        }
        if m.class != MasterClass::Core {
            return;
        }
        if has_tri_state_output(m) {
            self.tristates.push(TriStateCell { cell: id, area });
            return;
        }
        let Some((k, bits)) = comb_function(m) else {
            return;
        };
        // The function `!A`: row 0 gives 1, row 1 gives 0.
        if k == 1
            && bits == 0b01
            && self
                .inverter
                .is_none_or(|(c, a)| area.total_cmp(&a).then(id.cmp(&c)).is_lt())
        {
            self.inverter = Some((id, area));
        }
        if let Some(pins) = pins_of(m) {
            self.var_pins.insert(id, pins);
            self.cell_tts.insert(id, (k, bits));
        }
        let (canon, to_canonical) = canonical(bits, k);
        self.classes.entry((k, canon)).or_default().push(Member {
            cell: id,
            area,
            to_canonical,
        });
    }
}

/// The scan cells among `flops`.
fn scan_cells(flops: &[SeqCell]) -> Vec<SeqCell> {
    flops
        .iter()
        .filter(|c| c.seq.scan.is_some())
        .cloned()
        .collect()
}

/// The roles `(sel, lo, hi)`, as variable positions, in which the truth table `bits` of three
/// variables is `sel ? hi : lo`; the first in a fixed order.
fn mux_roles(bits: u64) -> Option<(usize, usize, usize)> {
    const ROLES: [(usize, usize, usize); 6] = [
        (2, 0, 1),
        (2, 1, 0),
        (1, 0, 2),
        (1, 2, 0),
        (0, 1, 2),
        (0, 2, 1),
    ];
    let bit = |r: u64, v: usize| (r >> v) & 1;
    ROLES.into_iter().find(|&(s, lo, hi)| {
        (0..8u64).all(|r| {
            let want = if bit(r, s) == 1 {
                bit(r, hi)
            } else {
                bit(r, lo)
            };
            (bits >> r) & 1 == want
        })
    })
}

/// The variable positions `(lo, sel_n, hi, sel)` in which the truth table `bits` of four variables
/// is `(lo & sel_n) | (hi & sel)`; the first in a fixed order.
fn and_or_roles(bits: u64) -> Option<(usize, usize, usize, usize)> {
    const PAIRS: [[usize; 4]; 3] = [[0, 1, 2, 3], [0, 2, 1, 3], [0, 3, 1, 2]];
    let bit = |r: u64, v: usize| (r >> v) & 1;
    PAIRS.into_iter().find_map(|[a, b, c, d]| {
        let ok = (0..16u64)
            .all(|r| (bits >> r) & 1 == (bit(r, a) & bit(r, b)) | (bit(r, c) & bit(r, d)));
        ok.then_some((a, b, c, d))
    })
}

/// The smallest usable multiplexer (the class of `s ? b : a`), else the smallest usable AND-OR
/// cell of two pairs (the class of `a&b | c&d`), by area then cell, with its pins.
fn smallest_mux(libs: &LibSet, classes: &BTreeMap<(u8, u64), Vec<Member>>) -> Option<ScanMux> {
    let native = classes
        .get(&(3, canonical(0xCA, 3).0))
        .into_iter()
        .flatten()
        .find_map(|mem| {
            let m = libs.master(mem.cell);
            let (out, vars) = comb_pins(m)?;
            let (k, bits) = comb_function(m)?;
            if k != 3 {
                return None;
            }
            let (s, lo, hi) = mux_roles(bits)?;
            Some(ScanMux {
                cell: mem.cell,
                area: mem.area,
                lo: vars[lo],
                hi: vars[hi],
                sel: vars[s],
                sel_n: None,
                out,
            })
        });
    if native.is_some() {
        return native;
    }
    // The table of `(v0 & v1) | (v2 & v3)`.
    let ao22: u64 = (0..16u64)
        .filter(|r| ((r & 1) & (r >> 1 & 1)) | ((r >> 2 & 1) & (r >> 3 & 1)) == 1)
        .fold(0, |acc, r| acc | (1 << r));
    classes
        .get(&(4, canonical(ao22, 4).0))
        .into_iter()
        .flatten()
        .find_map(|mem| {
            let m = libs.master(mem.cell);
            let (out, vars) = comb_pins(m)?;
            let (k, bits) = comb_function(m)?;
            if k != 4 {
                return None;
            }
            let (lo, sel_n, hi, sel) = and_or_roles(bits)?;
            Some(ScanMux {
                cell: mem.cell,
                area: mem.area,
                lo: vars[lo],
                hi: vars[hi],
                sel: vars[sel],
                sel_n: Some(vars[sel_n]),
                out,
            })
        })
}

/// The smallest usable buffer of the cells that have an area (area, then name).
fn smallest_buffer(libs: &LibSet, areas: &[f64], d: &DontUse) -> Option<RegionBuffer> {
    let mut best: Option<(RegionBuffer, f64, &str)> = None;
    for i in 0..libs.cell_count() {
        let id = LibCellId::new(i);
        let m = libs.master(id);
        let area = areas[id.index()];
        if area.is_nan() || m.class != MasterClass::Core || !usable(m, d) {
            continue;
        }
        let Some(r) = m.repeater().filter(|r| r.kind == Repeater::Buffer) else {
            continue;
        };
        let better = best.is_none_or(|(_, a, n)| {
            area.total_cmp(&a)
                .then_with(|| m.name.as_str().cmp(n))
                .is_lt()
        });
        if better {
            let b = RegionBuffer {
                cell: id,
                input: r.input,
                output: r.output,
            };
            best = Some((b, area, m.name.as_str()));
        }
    }
    best.map(|b| b.0)
}

/// The libraries must not hold more than `limit` cells: a candidate of the cover names its cell
/// by a 16-bit entry (`limit` is `map::MAX_CELLS`; a parameter so that a test reaches it).
///
/// # Errors
/// `SYN0306` when `count` is above `limit`.
pub(crate) fn refuse_many_cells(count: u32, limit: u32) -> Result<(), Diagnostic> {
    if count > limit {
        return Err(Diagnostic::new(
            SYN0306,
            format!("the libraries have {count} cells, and the cover names at most {limit}"),
        ));
    }
    Ok(())
}

/// The delays of the smallest usable cell of some classes ([`DelayEstimate`]).
fn delay_estimate(libs: &LibSet, classes: &BTreeMap<(u8, u64), Vec<Member>>) -> DelayEstimate {
    let delay_of = |k: u8, bits: u64| {
        classes
            .get(&(k, canonical(bits, k).0))
            .and_then(|v| v.first())
            .map(|m| {
                let lib = &libs.libs[libs.lib_of(m.cell).0].library;
                delay::cell_delay_ps(lib, libs.master(m.cell))
            })
    };
    let and2_ps = delay_of(2, 0b1000);
    let level_ps = and2_ps.unwrap_or(0.0);
    DelayEstimate {
        level_ps,
        mux_ps: delay_of(3, 0xCA).unwrap_or(2.0 * level_ps),
        and2_ps,
        xor2_ps: delay_of(2, 0b0110),
        and_or_ps: delay_of(4, delay::AND_OR_22),
    }
}

impl MatchLib {
    /// A library with no cell, for lowering a circuit that has none (the scratch circuits of the
    /// self-checks of the expand passes). It has no inverter, so it is no library to map with. Use it
    /// only for lowering combinational Word IR with no state and no tri-state.
    #[must_use]
    pub fn cellless() -> MatchLib {
        MatchLib {
            buffer: None,
            classes: BTreeMap::new(),
            inverter: (LibCellId::new(0), 0.0),
            flops: Vec::new(),
            scan_flops: Vec::new(),
            scan_mux: None,
            latches: Vec::new(),
            clock_gates: Vec::new(),
            tristates: Vec::new(),
            ties: Vec::new(),
            twins: BTreeMap::new(),
            estimate: AreaEstimate {
                and2_um2: None,
                xor2_um2: None,
            },
            delays: DelayEstimate {
                level_ps: 0.0,
                mux_ps: 0.0,
                and2_ps: None,
                xor2_ps: None,
                and_or_ps: None,
            },
            var_pins: BTreeMap::new(),
            cell_tts: BTreeMap::new(),
            excluded: BTreeMap::new(),
            signatures: BTreeSet::new(),
            areas: Vec::new(),
            multi: MultiIndex::new(Vec::new()),
            canon: CanonMemo::default(),
            tied: BTreeMap::new(),
        }
    }

    /// Reads the usable cells of `libs`.
    ///
    /// # Errors
    /// `SYN0306` when the libraries hold more cells than a candidate of the cover can name;
    /// `SYN0304` when no usable cell is an inverter. A library without a 2-input AND or XOR
    /// class is accepted; [`MatchLib::estimate`] then has no price for it.
    pub fn new(libs: &LibSet, d: &DontUse) -> Result<MatchLib, Vec<Diagnostic>> {
        refuse_many_cells(libs.cell_count(), crate::map::MAX_CELLS).map_err(|d| vec![d])?;
        let mut f = Found::default();
        let mut multi = Vec::new();
        let mut areas = vec![f64::NAN; libs.cell_count() as usize];
        for i in 0..libs.cell_count() {
            let id = LibCellId::new(i);
            let m = libs.master(id);
            multi.extend(multi::classify(
                id,
                m,
                &libs.libs[libs.lib_of(id).0].library,
                d,
            ));
            let Some(area) = m.area_um2.filter(|a| a.is_finite()) else {
                continue;
            };
            if !m.has_liberty {
                continue;
            }
            areas[id.index()] = area;
            let lib = &libs.libs[libs.lib_of(id).0].library;
            match unusable_reason(m, d) {
                None => f.add(id, m, lib, area, d),
                Some(why) => f.add_excluded(id, m, why),
            }
        }
        for v in f.classes.values_mut() {
            by_area(v, |m| (m.area, m.cell));
        }
        for v in [&mut f.flops, &mut f.latches, &mut f.clock_gates] {
            by_area(v, |c| (c.area, c.cell));
        }
        by_area(&mut f.tristates, |c| (c.area, c.cell));
        by_area(&mut f.ties, |c| (c.area, c.cell));

        let smallest = |bits: u64| {
            f.classes
                .get(&(2, canonical(bits, 2).0))
                .and_then(|v| v.first())
                .map(|m| m.area)
        };
        let (and2, xor2) = (smallest(0b1000), smallest(0b0110));
        let delays = delay_estimate(libs, &f.classes);
        let Some(inverter) = f.inverter else {
            return Err(vec![Diagnostic::new(
                SYN0304,
                "the libraries have no usable inverter: no cell with one input whose output is the negated input",
            )]);
        };
        let buffer = smallest_buffer(libs, &areas, d);
        let twins: BTreeMap<LibCellId, FlopTwin> = f
            .flops
            .iter()
            .filter_map(|a| Some((a.cell, twin_of(libs, a, &f.flops, inverter.1)?)))
            .collect();
        let signatures = f
            .classes
            .keys()
            .map(|&(k, canon)| (k, npn::signature(canon, k)))
            .collect();
        let scan_flops = scan_cells(&f.flops);
        let scan_mux = smallest_mux(libs, &f.classes);
        Ok(MatchLib {
            buffer,
            scan_flops,
            scan_mux,
            signatures,
            areas,
            multi: MultiIndex::new(multi).marking_one_drive(libs),
            canon: CanonMemo::default(),
            tied: BTreeMap::new(),
            classes: f.classes,
            inverter,
            flops: f.flops,
            latches: f.latches,
            clock_gates: f.clock_gates,
            tristates: f.tristates,
            ties: f.ties,
            twins,
            estimate: AreaEstimate {
                and2_um2: and2,
                xor2_um2: xor2,
            },
            delays,
            var_pins: f.var_pins,
            cell_tts: f.cell_tts,
            excluded: f.excluded,
        })
    }

    /// Checks that some usable cell implements the function `tt` of `k` leaves, in any input
    /// order and phase.
    ///
    /// # Errors
    /// `SYN0301` when no cell does.
    pub fn require(&self, tt: u64, k: u8) -> Result<(), Diagnostic> {
        if self.matches(tt, k).is_empty() {
            return Err(Diagnostic::new(
                SYN0301,
                format!(
                    "no usable cell implements the function {:#x} of {k} inputs, in any input order or phase",
                    tt & mask(k)
                ),
            ));
        }
        Ok(())
    }

    /// The cells that implement the function `tt` of `k` leaves (1 to 6), smallest area
    /// first, then by `LibCellId`. Row `r` of `tt` is the value when leaf `i` is bit `i` of
    /// `r`; only the low `2^k` bits count. No cell gives an empty list.
    ///
    /// The list is built per call, not borrowed: the pin assignment of a match depends on the
    /// target, not only on its class.
    #[must_use]
    pub fn matches(&self, tt: u64, k: u8) -> Vec<Match> {
        if !(1..=6).contains(&k) {
            return Vec::new();
        }
        if !self.may_match(tt, k) {
            return Vec::new();
        }
        let (canon, from_target) = self.canon.form(tt & mask(k), k);
        let Some(class) = self.classes.get(&(k, canon)) else {
            return Vec::new();
        };
        class
            .iter()
            .map(|m| {
                let t = between(&m.to_canonical, &from_target, k);
                Match {
                    cell: m.cell,
                    perm: t.perm,
                    in_neg: t.in_neg,
                    out_neg: t.out_neg,
                    area: m.area,
                }
            })
            .collect()
    }

    /// The cells that would implement the function `tt` of `k` leaves if they were usable: the
    /// members of its class that the Liberty `dont_use` flag, `synth.dont_use` or a
    /// special purpose keep out, by `LibCellId`. A mapper that finds no usable match uses this
    /// to tell "no cell at all" from "only cells that may not be chosen".
    #[must_use]
    pub fn excluded(&self, tt: u64, k: u8) -> &[Excluded] {
        if !(1..=6).contains(&k) {
            return &[];
        }
        let (canon, _) = self.canon.form(tt & mask(k), k);
        self.excluded.get(&(k, canon)).map_or(&[], Vec::as_slice)
    }

    /// False when no usable class has the NPN signature of `tt`, so no cell implements it and
    /// the canonical form (92160 transforms for six inputs) need not be searched.
    fn may_match(&self, tt: u64, k: u8) -> bool {
        self.signatures
            .contains(&(k, npn::signature(tt & mask(k), k)))
    }

    /// The pin of `Master::pins` that feeds each variable of the function of a usable
    /// combinational cell: entry `i` is the pin of the `i`-th variable of the truth table,
    /// which is the `i`-th cell input of a [`Match`]. `None` for any other cell.
    #[must_use]
    pub fn var_pins(&self, cell: LibCellId) -> Option<&[u16]> {
        self.var_pins.get(&cell).map(Vec::as_slice)
    }

    /// The truth table `(k, bits)` of a usable combinational cell: variable `i` is the pin
    /// `var_pins(cell)[i]`, row `r` has variable `i` at bit `i` of `r`. `None` for any other cell.
    #[must_use]
    pub fn cell_function(&self, cell: LibCellId) -> Option<(u8, u64)> {
        self.cell_tts.get(&cell).copied()
    }

    /// The usable combinational cells of the classes, ascending by `LibCellId`.
    pub fn comb_cells(&self) -> impl Iterator<Item = LibCellId> + '_ {
        self.var_pins.keys().copied()
    }

    /// The smallest usable cell of the NPN class of the function `tt` of `k` leaves, with its
    /// area: the cell the cover places for that class.
    #[must_use]
    pub fn smallest(&self, tt: u64, k: u8) -> Option<(LibCellId, f64)> {
        self.classes
            .get(&(k, self.canon.form(tt & mask(k), k).0))
            .and_then(|v| v.first())
            .map(|m| (m.cell, m.area))
    }

    /// As [`MatchLib::matches`], with every way to wire each cell, not only the first one the
    /// search reaches: a cell whose function has symmetries (the two data inputs of a
    /// multiplexer with the select negated, the inputs of a NAND) implements the target with
    /// different input and output negations, and a mapper that prices the inverters picks the
    /// cheapest. Cells in the order of [`MatchLib::matches`], and per cell the wirings in the
    /// order of the search; wirings of one cell that differ only by which of two equal
    /// literals feeds which pin are one entry per distinct (output negation, leaf and
    /// negation of each input). With the tied forms on ([`MatchLib::with_tied_pins`]) the
    /// cells of `k + 1` inputs that compute the function with one leaf on two inputs follow.
    #[must_use]
    pub fn matches_all(&self, tt: u64, k: u8) -> Vec<Match> {
        if !(1..=6).contains(&k) {
            return Vec::new();
        }
        if !self.may_match(tt, k) {
            return Vec::new();
        }
        let (canon, _) = self.canon.form(tt & mask(k), k);
        let class = self.classes.get(&(k, canon)).map_or(&[][..], Vec::as_slice);
        let tied = self.tied.get(&(k, canon)).map_or(&[][..], Vec::as_slice);
        if class.is_empty() && tied.is_empty() {
            return Vec::new();
        }
        // The search for every transform costs as much as the one above; only a hit needs it.
        let (_, targets) = canonical_all(tt & mask(k), k);
        let kk = usize::from(k);
        let mut out = Vec::new();
        for m in class {
            let mut seen: BTreeSet<(bool, Vec<(u8, bool)>)> = BTreeSet::new();
            for target in &targets {
                let t = between(&m.to_canonical, target, k);
                let mut wiring: Vec<(u8, bool)> = (0..kk)
                    .map(|i| (t.perm[i], t.in_neg >> i & 1 == 1))
                    .collect();
                wiring.sort_unstable();
                if seen.insert((t.out_neg, wiring)) {
                    out.push(Match {
                        cell: m.cell,
                        perm: t.perm,
                        in_neg: t.in_neg,
                        out_neg: t.out_neg,
                        area: m.area,
                    });
                }
            }
        }
        for m in tied {
            let mut seen: BTreeSet<(bool, Vec<(u8, bool)>)> = BTreeSet::new();
            for target in &targets {
                let t = between(&m.to_canonical, target, k);
                let mut perm = Transform::identity().perm;
                let mut in_neg = 0u8;
                for (p, slot) in perm.iter_mut().enumerate().take(kk + 1) {
                    let v = usize::from(m.var_of[p]);
                    *slot = t.perm[v];
                    in_neg |= ((t.in_neg >> v ^ m.neg >> p) & 1) << p;
                }
                let mut wiring: Vec<(u8, bool)> =
                    (0..=kk).map(|p| (perm[p], in_neg >> p & 1 == 1)).collect();
                wiring.sort_unstable();
                if seen.insert((t.out_neg, wiring)) {
                    out.push(Match {
                        cell: m.cell,
                        perm,
                        in_neg,
                        out_neg: t.out_neg,
                        area: m.area,
                    });
                }
            }
        }
        out
    }

    /// The library with the tied forms on or off (off after [`MatchLib::new`]). On,
    /// [`MatchLib::matches_all`] also gives, for a function of `k` leaves, each cell of
    /// `k + 1` inputs that computes it with one leaf on two of its inputs in opposite phases,
    /// when that cell is smaller than every cell of the class of the function. The negated
    /// leaf is a literal like any other, so the cover prices its inverter once for all its
    /// readers. [`MatchLib::matches`], [`MatchLib::smallest`] and [`MatchLib::require`] never
    /// read the tied forms.
    #[must_use]
    pub fn with_tied_pins(mut self, on: bool) -> MatchLib {
        self.tied = if on {
            tied_forms(&self.classes, &self.cell_tts, &self.areas)
        } else {
            BTreeMap::new()
        };
        // The signatures are those of the classes and, when on, of the tied forms.
        self.signatures = self
            .classes
            .keys()
            .chain(self.tied.keys())
            .map(|&(k, canon)| (k, npn::signature(canon, k)))
            .collect();
        self
    }

    /// The cells that have a tied form, ascending by `LibCellId`; none while the forms are
    /// off.
    #[must_use]
    pub fn tied_cells(&self) -> Vec<LibCellId> {
        let all: BTreeSet<LibCellId> = self.tied.values().flatten().map(|t| t.cell).collect();
        all.into_iter().collect()
    }

    /// Every cell that some call of [`MatchLib::matches`] can return, by `LibCellId`.
    #[must_use]
    #[doc(hidden)]
    pub fn matchable(&self) -> Vec<LibCellId> {
        let all: BTreeSet<LibCellId> = self.classes.values().flatten().map(|m| m.cell).collect();
        all.into_iter().collect()
    }

    /// The usable cells with two or more signal outputs that [`MatchLib::multi_matches`]
    /// finds, ascending by `LibCellId`. None of them is in any class of
    /// [`MatchLib::matches`].
    #[must_use]
    pub fn multi_cells(&self) -> &[MultiCell] {
        &self.multi.cells
    }

    /// Whether `cell` is one of [`MatchLib::multi_cells`] and no other of them can stand for
    /// it (the rule of the sizing families, `sc_buffer::sizes::compatible`): a cell with
    /// several outputs and one drive, which no step after the cover can size.
    #[must_use]
    pub fn multi_one_drive(&self, cell: LibCellId) -> bool {
        self.multi.one_drive(cell)
    }

    /// The cells with two or more output pins that are not matched, each with its reason,
    /// ascending by `LibCellId`. With [`MatchLib::multi_cells`] they are every such cell of the
    /// libraries.
    #[must_use]
    pub fn multi_left_out(&self) -> &[MultiLeftOut] {
        &self.multi.left_out
    }

    /// Every wiring of every multi-output cell with an output that can be the function `tt` of
    /// `k` leaves (1 to 6): see [`MultiMatch`]. Cells smallest area first, then by
    /// `LibCellId`; empty when no cell has an anchor in the class of `tt`.
    #[must_use]
    pub fn multi_matches(&self, tt: u64, k: u8) -> Vec<MultiMatch> {
        self.multi.matches(tt, k)
    }

    /// The area in square microns of a cell of the libraries that has a Liberty area; `None`
    /// for any other cell.
    #[must_use]
    pub fn cell_area(&self, cell: LibCellId) -> Option<f64> {
        self.areas
            .get(cell.index())
            .copied()
            .filter(|a| !a.is_nan())
    }

    /// The smallest usable buffer (area, then name): the cell that drives a region output
    /// with no gate of its own. `None` when no usable cell is a buffer.
    #[must_use]
    pub fn buffer(&self) -> Option<RegionBuffer> {
        self.buffer
    }

    /// The smallest inverter (area, then `LibCellId`) and its area.
    #[must_use]
    pub fn inverter(&self) -> (LibCellId, f64) {
        self.inverter
    }

    /// The twin of usable flop `cell` with an output for the complement of the stored value,
    /// when there is one that costs at most an inverter more.
    #[must_use]
    pub fn flop_twin(&self, cell: LibCellId) -> Option<FlopTwin> {
        self.twins.get(&cell).copied()
    }

    /// The usable flops, smallest first.
    #[must_use]
    pub fn flops(&self) -> &[SeqCell] {
        &self.flops
    }

    /// The usable flops that are scan cells, smallest first. They are in [`MatchLib::flops`]
    /// too; the plain mapping does not read them (their next state is a scan multiplexer).
    #[must_use]
    pub fn scan_flops(&self) -> &[SeqCell] {
        &self.scan_flops
    }

    /// The smallest usable 2-input multiplexer, if the libraries have one.
    #[must_use]
    pub fn scan_mux(&self) -> Option<&ScanMux> {
        self.scan_mux.as_ref()
    }

    /// The usable latches, smallest first.
    #[must_use]
    pub fn latches(&self) -> &[SeqCell] {
        &self.latches
    }

    /// The usable clock gates, smallest first.
    #[must_use]
    pub fn clock_gates(&self) -> &[SeqCell] {
        &self.clock_gates
    }

    /// The usable cells with a three-state output, smallest first.
    #[must_use]
    pub fn tristates(&self) -> &[TriStateCell] {
        &self.tristates
    }

    /// The usable tie cells, smallest first.
    #[must_use]
    pub fn ties(&self) -> &[TieCell] {
        &self.ties
    }

    /// The smallest usable tie cell with an output that is constant `value`, and the index of
    /// that output in `Master::pins`.
    #[must_use]
    pub fn tie(&self, value: bool) -> Option<(LibCellId, usize)> {
        best_tie(&self.ties, value)
    }

    /// The area of a 2-input AND and of a 2-input XOR, the smallest cell of each class. A class
    /// with no usable cell has no price.
    #[must_use]
    pub fn estimate(&self) -> AreaEstimate {
        self.estimate
    }

    /// The delays that the register mapping prices a build by ([`delay`]).
    #[must_use]
    pub fn delays(&self) -> DelayEstimate {
        self.delays
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::cast_possible_truncation,
        reason = "a test panics on failure; shifts and counts are small"
    )]

    use std::sync::Arc;

    use craft_db::LoadedLib;
    use sc_libbuild::{LibInputs, SourceFile, build};

    #[test]
    fn a_library_of_more_cells_than_the_cover_names_is_syn0306() {
        let d = super::refuse_many_cells(65_537, 65_536).unwrap_err();
        assert_eq!(d.code().as_str(), "SYN0306", "{d:?}");
        assert!(
            d.message.contains("65537 cells") && d.message.contains("at most 65536"),
            "{}",
            d.message
        );
        assert!(super::refuse_many_cells(65_536, 65_536).is_ok());
        assert_eq!(crate::map::MAX_CELLS, 65_536);
    }

    use super::*;

    fn sky130() -> LibSet {
        let file = |p: &std::path::Path| SourceFile {
            bytes: std::fs::read(p).unwrap(),
            path: p.display().to_string(),
        };
        let dir = craft_testdata::sky130_hd();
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
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    }

    /// A function of six inputs that no cell implements costs no search of its canonical
    /// form: its signature rules it out. Every member of every class, under a random
    /// transform, still gets the cells of its class.
    #[test]
    fn a_function_of_no_class_costs_no_search() {
        let lib = MatchLib::new(&sky130(), &DontUse::none()).unwrap();
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        // The search without the filter: every transform of six inputs once.
        let unfiltered = |tt: u64, k: u8| {
            let (canon, _) = canonical(tt & mask(k), k);
            lib.classes.get(&(k, canon)).map_or(0, Vec::len)
        };
        let before = npn::work::steps();
        for _ in 0..200 {
            let tt = next();
            assert_eq!(lib.matches(tt, 6).len(), unfiltered(tt, 6), "{tt:#x}");
            assert!(lib.matches_all(tt, 6).is_empty(), "{tt:#x}");
        }
        assert_eq!(
            npn::work::steps() - before,
            200 * 46080,
            "only the unfiltered reference searched"
        );
        for (&(k, canon), class) in &lib.classes {
            let mut perm = [0u8, 1, 2, 3, 4, 5];
            for i in (1..usize::from(k)).rev() {
                perm.swap(i, (next() % (i as u64 + 1)) as usize);
            }
            let t = npn::Transform {
                perm,
                in_neg: (next() as u8) & ((1u16 << k) - 1) as u8,
                out_neg: next() & 1 == 1,
            };
            let f = npn::apply(canon, k, &t);
            assert_eq!(
                lib.matches(f, k).len(),
                class.len(),
                "k {k} canon {canon:#x}"
            );
            assert!(lib.matches_all(f, k).len() >= class.len());
        }
    }
    /// A function that was asked for once is not searched again, whichever of the queries asks,
    /// and the answers are those of the search. The key is the number of inputs and the rows:
    /// the same rows as a function of two and of three inputs are two entries.
    #[test]
    fn the_canonical_form_of_a_function_is_searched_once() {
        let lib = MatchLib::new(&sky130(), &DontUse::none()).unwrap();
        // A function of each class, under a transform that is not the identity.
        let fs: Vec<(u8, u64)> = lib
            .classes
            .keys()
            .map(|&(k, canon)| {
                let mut perm = [0u8, 1, 2, 3, 4, 5];
                perm[..usize::from(k)].rotate_left(1);
                let t = npn::Transform {
                    perm,
                    in_neg: 1,
                    out_neg: true,
                };
                (k, npn::apply(canon, k, &t))
            })
            .collect();
        assert!(
            fs.iter().any(|f| f.0 >= 4),
            "the library has cells of four inputs"
        );
        let first: Vec<Vec<Match>> = fs.iter().map(|&(k, f)| lib.matches(f, k)).collect();
        let searched = npn::work::steps();
        for (&(k, f), want) in fs.iter().zip(&first) {
            assert_ne!(want.as_slice(), []);
            assert_eq!(&lib.matches(f, k), want);
            assert_eq!(
                lib.smallest(f, k).map(|c| c.0),
                want.first().map(|m| m.cell)
            );
            let _ = lib.excluded(f, k);
        }
        assert_eq!(npn::work::steps(), searched, "a function asked for again");
        // The memo answers as the search does: a clone starts empty and searches again.
        let fresh = lib.clone();
        for (&(k, f), want) in fs.iter().zip(&first) {
            assert_eq!(&fresh.matches(f, k), want);
        }
        assert!(npn::work::steps() > searched, "a clone has an empty memo");
        // The same rows with another number of inputs are another function: a NAND of two
        // inputs, and with a third input the NOR of it with the AND of the two.
        let direct = |k: u8| {
            let (canon, _) = canonical(0b0111, k);
            lib.classes.get(&(k, canon)).map_or(0, Vec::len)
        };
        let (two, three) = (lib.matches(0b0111, 2), lib.matches(0b0111, 3));
        assert_ne!(two.as_slice(), []);
        assert_ne!(three.as_slice(), []);
        assert_eq!((two.len(), three.len()), (direct(2), direct(3)));
        assert_ne!(two, three);
        assert_eq!(
            (lib.matches(0b0111, 2), lib.matches(0b0111, 3)),
            (two, three)
        );
    }

    /// The memo keeps at most its bound: a function past it is searched at every call and the
    /// answer is the same.
    #[test]
    fn the_memo_of_canonical_forms_stops_at_its_bound() {
        let mut lib = MatchLib::new(&sky130(), &DontUse::none()).unwrap();
        lib.canon.max = 2;
        let fs: Vec<(u8, u64)> = lib.classes.keys().map(|&(k, c)| (k, c)).take(5).collect();
        assert_eq!(fs.len(), 5);
        let first: Vec<Vec<Match>> = fs.iter().map(|&(k, f)| lib.matches(f, k)).collect();
        assert_eq!(lib.canon.forms.read().unwrap().len(), 2);
        let before = npn::work::steps();
        let again: Vec<Vec<Match>> = fs.iter().map(|&(k, f)| lib.matches(f, k)).collect();
        assert_eq!(again, first);
        assert!(
            npn::work::steps() > before,
            "the functions past the bound are searched"
        );
        assert_eq!(lib.canon.forms.read().unwrap().len(), 2);
    }

    /// The value of a match on the rows of its target: the cell function with each input on
    /// the leaf and in the phase the match names.
    #[allow(
        clippy::many_single_char_names,
        reason = "the indices of a truth table: inputs, variables and rows"
    )]
    fn table_of(lib: &MatchLib, m: &Match, k: u8) -> u64 {
        let (n, bits) = lib.cell_function(m.cell).unwrap();
        let mut f = 0u64;
        for x in 0..1u64 << k {
            let mut z = 0u64;
            for i in 0..usize::from(n) {
                z |= ((x >> m.perm[i] ^ u64::from(m.in_neg >> i)) & 1) << i;
            }
            f |= ((bits >> z ^ u64::from(m.out_neg)) & 1) << x;
        }
        f
    }

    /// With the tied forms on, the two-way multiplexer has a match on a cell of four inputs
    /// that is smaller than every multiplexer cell, with the select on two inputs in opposite
    /// phases; every match of every function of a class, tied or not, computes the function;
    /// off, no cell of another input count is given.
    #[test]
    fn a_tied_form_computes_its_function_and_beats_the_cells_of_the_class() {
        let off = MatchLib::new(&sky130(), &DontUse::none()).unwrap();
        let on = off.clone().with_tied_pins(true);
        assert_ne!(on.tied_cells(), []);
        // Row r: leaf 0 is the select, leaf 1 the value at 1, leaf 2 the value at 0.
        let mux = 0b1101_1000u64;
        let plain = off.matches_all(mux, 3);
        assert!(
            plain
                .iter()
                .all(|m| off.var_pins(m.cell).unwrap().len() == 3)
        );
        let all = on.matches_all(mux, 3);
        assert_eq!(
            &all[..plain.len()],
            &plain[..],
            "the cells of the class come first"
        );
        let tied = &all[plain.len()..];
        assert_ne!(tied, []);
        let least = plain.iter().map(|m| m.area).fold(f64::INFINITY, f64::min);
        for m in tied {
            assert!(m.area < least, "{m:?}");
            assert_eq!(on.var_pins(m.cell).unwrap().len(), 4);
            // One leaf on two inputs, in opposite phases; the other two on one each.
            let mut by_leaf = [Vec::new(), Vec::new(), Vec::new()];
            for i in 0..4 {
                by_leaf[usize::from(m.perm[i])].push(m.in_neg >> i & 1);
            }
            let mut counts: Vec<usize> = by_leaf.iter().map(Vec::len).collect();
            counts.sort_unstable();
            assert_eq!(counts, [1, 1, 2], "{m:?}");
            let pair = by_leaf.iter().find(|v| v.len() == 2).unwrap();
            assert_ne!(pair[0], pair[1], "{m:?}");
        }
        let mut checked = 0;
        for (&(k, canon), forms) in &on.tied {
            assert!(!forms.is_empty());
            for m in on.matches_all(canon, k) {
                assert_eq!(table_of(&on, &m, k), canon, "{k} {canon:#x} {m:?}");
                checked += 1;
            }
            let n = off.matches_all(canon, k).len();
            assert!(on.matches_all(canon, k).len() > n);
            assert_eq!(on.matches(canon, k), off.matches(canon, k));
        }
        assert!(checked > 0);
    }
}
