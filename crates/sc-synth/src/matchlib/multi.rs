//! Library cells with two or more signal outputs (full and half adders and their negated
//! variants), indexed for a mapper that matches several nodes with one cell.
//!
//! A multi-output cell is a candidate when it is a usable combinational core cell without a
//! three-state output or a signal `inout`, every output is a truth table over input pins, no
//! output is constant, the cell has 1 to 6 signal inputs and every input is read by some
//! output. The outputs are tabled over all signal inputs of the cell in pin order (the union of
//! the variables), so every output of a cell is a function of the same `k` leaves.
//!
//! The index is keyed by the NPN class of each output that reads every input (a node whose table
//! is such an output fixes the leaf set; an output that reads fewer inputs is not queried). A cell
//! with no such output is left out ([`MultiReason::AnchorMissesInput`]).
//! [`MatchLib::multi_matches`](super::MatchLib::multi_matches) gives, for a target table, every
//! wiring of every cell with an output in its class (all input permutations, input negations and
//! the output negation of the queried output that make it equal the target) with the table each
//! output has under that wiring. A partner node is any node whose table over the same leaves is
//! that table or its complement ([`MultiMatch::phase`]); a partner may be missing (an open
//! output).
//!
//! Every cell with several output pins is either in `multi_cells` or in `multi_left_out` with a
//! [`MultiReason`]; none is dropped without a record. A flop or latch with a second output is
//! classified too ([`MultiReason::Sequential`]). Delays come from the Liberty arcs only
//! ([`delay::arc_delays_ps`]).

use std::collections::{BTreeMap, BTreeSet};

use craft_core::id::LibCellId;
use craft_db::library::{FnVar, Function, Library, Master, MasterClass, PinDirection, PinUse};

use super::delay::{self, ArcDelay};
use super::dont_use::{DontUse, Reason, unusable_reason};
use super::npn::{self, Transform, apply, between, canonical, canonical_all, mask};

/// Why a cell with several outputs is not matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultiReason {
    /// A flop, latch or clock gate.
    Sequential,
    /// Not a core cell (a block, a pad, a filler).
    NotCore,
    /// The library has no Liberty data for the cell.
    NoLiberty,
    /// The cell has no finite area, so it cannot be priced.
    NoArea,
    /// The cell may not be chosen (flag, pattern or special purpose).
    Unusable(Reason),
    /// An output is three-state.
    ThreeState,
    /// A signal pin is an `inout`.
    SignalInout,
    /// An output has no truth table over input pins (no function, an AIG, a state variable or
    /// a variable that is not an input pin).
    NoFunction,
    /// The cell has more than 6 signal inputs.
    TooManyInputs,
    /// The cell has no signal input (a tie cell: the stage `ties` places those).
    NoInputs,
    /// An output is constant.
    ConstantOutput,
    /// A signal input is read by no output, so it would float.
    InputUnread,
    /// The output that reads the most inputs does not read all of them.
    AnchorMissesInput,
}

impl MultiReason {
    /// The reason as it reads in a message.
    #[must_use]
    pub fn text(self) -> String {
        match self {
            MultiReason::Sequential => "it is a flop, latch or clock gate".into(),
            MultiReason::NotCore => "it is not a core cell".into(),
            MultiReason::NoLiberty => "it has no Liberty data".into(),
            MultiReason::NoArea => "it has no finite area".into(),
            MultiReason::Unusable(r) => format!("it is not usable: {}", r.text()),
            MultiReason::ThreeState => "an output is three-state".into(),
            MultiReason::SignalInout => "a signal pin is an inout".into(),
            MultiReason::NoFunction => "an output has no truth table over input pins".into(),
            MultiReason::TooManyInputs => "it has more than 6 signal inputs".into(),
            MultiReason::NoInputs => "it has no signal input".into(),
            MultiReason::ConstantOutput => "an output is constant".into(),
            MultiReason::InputUnread => "a signal input is read by no output".into(),
            MultiReason::AnchorMissesInput => "no output reads all signal inputs".into(),
        }
    }
}

/// One output of a multi-output cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MultiOutput {
    /// The pin in `Master::pins`.
    pub pin: u16,
    /// The truth table over the cell inputs ([`MultiCell::inputs`] in order): row `r` has input
    /// `i` at bit `i`.
    pub bits: u64,
}

/// An indexed multi-output cell.
#[derive(Clone, Debug, PartialEq)]
pub struct MultiCell {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
    /// The signal input pins in `Master::pins`, ascending: variable `i` of every output table
    /// is `inputs[i]`.
    pub inputs: Vec<u16>,
    /// The outputs, ascending by pin.
    pub outputs: Vec<MultiOutput>,
    /// The index in `outputs` of the anchor: the output that reads every input and has the
    /// lowest pin.
    pub anchor: usize,
    /// The delay of each (input pin, output pin) arc at the gain [`delay::GAIN`], ascending by
    /// (input, output). A pair without a combinational arc is absent.
    pub arcs: Vec<ArcDelay>,
}

/// A cell with several outputs that is not matched, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct MultiLeftOut {
    /// The cell.
    pub cell: LibCellId,
    /// The cell name.
    pub name: String,
    /// Why.
    pub reason: MultiReason,
}

/// The table of one output of a [`MultiMatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchedOutput {
    /// The pin in `Master::pins`.
    pub pin: u16,
    /// The function the output has of the target leaves under the wiring, without any output
    /// negation. For the queried output it is the target table with `out_neg` undone.
    pub table: u64,
}

/// One wiring of a multi-output cell onto `k` target leaves.
///
/// With the leaf values `x`, cell input `i` is `x[perm[i]]` negated when bit `i` of `in_neg` is
/// set, and output `j` of the cell then equals `outputs[j].table`. The queried output satisfies
/// `target == outputs[queried].table`, negated when `out_neg` (the semantics of `Match`).
#[derive(Clone, Debug, PartialEq)]
pub struct MultiMatch {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
    /// The number of leaves (= the cell inputs).
    pub k: u8,
    /// The leaf that feeds each cell input.
    pub perm: [u8; 6],
    /// Bit `i` negates the leaf at input `i`.
    pub in_neg: u8,
    /// The queried output is negated to give the target.
    pub out_neg: bool,
    /// The index in `outputs` of the output that equals the target.
    pub queried: usize,
    /// The table of each output, ascending by pin.
    pub outputs: Vec<MatchedOutput>,
}

impl MultiMatch {
    /// Whether a node with the table `tt` over the leaves can take output `i`: `Some(false)`
    /// when `tt` is the table of the output, `Some(true)` when it is its complement (the node
    /// reads the output through an inverter), `None` otherwise.
    #[must_use]
    pub fn phase(&self, i: usize, tt: u64) -> Option<bool> {
        let m = mask(self.k);
        let t = self.outputs.get(i)?.table & m;
        let tt = tt & m;
        if tt == t {
            Some(false)
        } else if tt == !t & m {
            Some(true)
        } else {
            None
        }
    }
}

/// An output of a cell in a class.
#[derive(Clone, Debug)]
pub(super) struct MultiMember {
    /// The index in the list of indexed cells.
    index: usize,
    /// The index in `outputs` of the output in the class.
    output: usize,
    to_canonical: Transform,
}

/// The classification of every cell with two or more output pins.
#[derive(Clone, Debug, Default)]
pub(super) struct MultiIndex {
    pub(super) cells: Vec<MultiCell>,
    pub(super) left_out: Vec<MultiLeftOut>,
    classes: BTreeMap<(u8, u64), Vec<MultiMember>>,
    /// The NPN signatures of the classes, so a table of no class costs no search.
    signatures: BTreeSet<(u8, u128)>,
    /// The cells of `cells` with no other drive, ascending ([`MultiIndex::one_drive`]).
    one_drive: Vec<LibCellId>,
}

fn output_pins(m: &Master) -> usize {
    m.pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output)
        .count()
}

/// The function `bits` of the input pins `vars`, as a table over `inputs`.
fn expand(vars: &[u16], bits: u64, inputs: &[u16]) -> Option<u64> {
    let pos: Vec<usize> = vars
        .iter()
        .map(|v| inputs.iter().position(|i| i == v))
        .collect::<Option<_>>()?;
    let mut out = 0u64;
    for r in 0..(1u32 << inputs.len()) {
        let mut s = 0u32;
        for (j, &p) in pos.iter().enumerate() {
            s |= ((r >> p) & 1) << j;
        }
        out |= ((bits >> s) & 1) << r;
    }
    Some(out)
}

/// The inputs (bit `i`) that the function of `k` variables depends on.
fn support(bits: u64, k: u8) -> u8 {
    let mut s = 0u8;
    for i in 0..k {
        let moved = (0..(1u32 << k)).any(|r| (bits >> r) & 1 != (bits >> (r ^ (1 << i))) & 1);
        if moved {
            s |= 1 << i;
        }
    }
    s
}

/// The inputs, outputs and anchor of a multi-output cell, or why it has none.
fn structure(m: &Master) -> Result<(Vec<u16>, Vec<MultiOutput>, usize), MultiReason> {
    if m.pins
        .iter()
        .any(|p| p.direction == PinDirection::Inout && p.use_ == PinUse::Signal)
    {
        return Err(MultiReason::SignalInout);
    }
    if m.pins
        .iter()
        .any(|p| p.direction == PinDirection::Output && p.three_state.is_some())
    {
        return Err(MultiReason::ThreeState);
    }
    let inputs: Vec<u16> = (0u16..)
        .zip(&m.pins)
        .filter(|(_, p)| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
        .map(|(i, _)| i)
        .collect();
    if inputs.is_empty() {
        return Err(MultiReason::NoInputs);
    }
    let k = u8::try_from(inputs.len())
        .ok()
        .filter(|k| *k <= 6)
        .ok_or(MultiReason::TooManyInputs)?;
    let mut outputs = Vec::new();
    for (i, p) in (0u16..).zip(&m.pins) {
        if p.direction != PinDirection::Output {
            continue;
        }
        let Some(Function::TruthTable { vars, bits }) = &p.function else {
            return Err(MultiReason::NoFunction);
        };
        let vars: Vec<u16> = vars
            .iter()
            .map(|v| match v {
                FnVar::Pin(q) if inputs.contains(q) => Some(*q),
                _ => None,
            })
            .collect::<Option<_>>()
            .ok_or(MultiReason::NoFunction)?;
        let bits = expand(&vars, *bits, &inputs).ok_or(MultiReason::NoFunction)?;
        outputs.push(MultiOutput { pin: i, bits });
    }
    let full = u8::try_from((1u16 << k) - 1).unwrap_or(0xFF);
    let mut read = 0u8;
    let mut anchor = None;
    for (j, o) in outputs.iter().enumerate() {
        let sup = support(o.bits, k);
        if sup == 0 {
            return Err(MultiReason::ConstantOutput);
        }
        read |= sup;
        if sup == full && anchor.is_none() {
            anchor = Some(j);
        }
    }
    if read != full {
        return Err(MultiReason::InputUnread);
    }
    let anchor = anchor.ok_or(MultiReason::AnchorMissesInput)?;
    Ok((inputs, outputs, anchor))
}

/// Classifies one master. `None` when it has fewer than two output pins.
pub(super) fn classify(
    id: LibCellId,
    m: &Master,
    lib: &Library,
    d: &DontUse,
) -> Option<Result<MultiCell, MultiLeftOut>> {
    if output_pins(m) < 2 {
        return None;
    }
    let left = |reason| {
        Some(Err(MultiLeftOut {
            cell: id,
            name: m.name.clone(),
            reason,
        }))
    };
    if m.seq.is_some() {
        return left(MultiReason::Sequential);
    }
    if m.class != MasterClass::Core {
        return left(MultiReason::NotCore);
    }
    if !m.has_liberty {
        return left(MultiReason::NoLiberty);
    }
    let Some(area) = m.area_um2.filter(|a| a.is_finite()) else {
        return left(MultiReason::NoArea);
    };
    if let Some(r) = unusable_reason(m, d) {
        return left(MultiReason::Unusable(r));
    }
    let (inputs, outputs, anchor) = match structure(m) {
        Ok(s) => s,
        Err(r) => return left(r),
    };
    Some(Ok(MultiCell {
        cell: id,
        area,
        inputs,
        outputs,
        anchor,
        arcs: delay::arc_delays_ps(lib, m, delay::GAIN),
    }))
}

impl MultiIndex {
    /// The same index with the cells of one drive marked: a cell of `cells` that no other cell
    /// of `cells` can stand for (`sc_buffer::sizes::compatible`, the rule of the sizing
    /// families), so no step after the cover can size it. Serial: the pairs of the usable
    /// cells with several outputs of a library, a few tens of cells.
    pub(super) fn marking_one_drive(mut self, libs: &craft_db::LibSet) -> MultiIndex {
        let ids: Vec<LibCellId> = self.cells.iter().map(|c| c.cell).collect();
        self.one_drive = ids
            .iter()
            .filter(|&&a| {
                !ids.iter().any(|&b| {
                    b != a && sc_buffer::sizes::compatible(libs.master(a), libs.master(b))
                })
            })
            .copied()
            .collect();
        self
    }

    /// Whether `cell` is a usable cell with several outputs that has one drive.
    pub(super) fn one_drive(&self, cell: LibCellId) -> bool {
        self.one_drive.binary_search(&cell).is_ok()
    }

    /// The index of the classified cells, in the order given (ascending `LibCellId`).
    pub(super) fn new(found: Vec<Result<MultiCell, MultiLeftOut>>) -> MultiIndex {
        let mut cells = Vec::new();
        let mut left_out = Vec::new();
        for f in found {
            match f {
                Ok(c) => cells.push(c),
                Err(l) => left_out.push(l),
            }
        }
        let mut classes: BTreeMap<(u8, u64), Vec<MultiMember>> = BTreeMap::new();
        let mut signatures = BTreeSet::new();
        for (index, c) in cells.iter().enumerate() {
            let k = u8::try_from(c.inputs.len()).unwrap_or(6);
            let full = (1u16 << k) - 1;
            for (output, o) in c.outputs.iter().enumerate() {
                if u16::from(support(o.bits, k)) != full {
                    continue;
                }
                let (canon, to_canonical) = canonical(o.bits, k);
                signatures.insert((k, npn::signature(canon, k)));
                classes.entry((k, canon)).or_default().push(MultiMember {
                    index,
                    output,
                    to_canonical,
                });
            }
        }
        for v in classes.values_mut() {
            v.sort_by(|a, b| {
                let (ca, cb) = (&cells[a.index], &cells[b.index]);
                ca.area
                    .total_cmp(&cb.area)
                    .then(ca.cell.cmp(&cb.cell))
                    .then(a.output.cmp(&b.output))
            });
        }
        MultiIndex {
            cells,
            left_out,
            classes,
            signatures,
            one_drive: Vec::new(),
        }
    }

    /// Every wiring of every cell with an output in the class of `tt`, cells smallest area
    /// first, then by `LibCellId` and output, and per output in the order of the search.
    pub(super) fn matches(&self, tt: u64, k: u8) -> Vec<MultiMatch> {
        if !(1..=6).contains(&k) {
            return Vec::new();
        }
        let tt = tt & mask(k);
        if !self.signatures.contains(&(k, npn::signature(tt, k))) {
            return Vec::new();
        }
        let (canon, targets) = canonical_all(tt, k);
        let Some(class) = self.classes.get(&(k, canon)) else {
            return Vec::new();
        };
        let kk = usize::from(k);
        let mut out = Vec::new();
        for member in class {
            let c = &self.cells[member.index];
            for target in &targets {
                let t = between(&member.to_canonical, target, k);
                let plain = Transform {
                    out_neg: false,
                    ..t
                };
                let mut perm = [0u8, 1, 2, 3, 4, 5];
                perm[..kk].copy_from_slice(&t.perm[..kk]);
                out.push(MultiMatch {
                    cell: c.cell,
                    area: c.area,
                    k,
                    perm,
                    in_neg: t.in_neg,
                    out_neg: t.out_neg,
                    queried: member.output,
                    outputs: c
                        .outputs
                        .iter()
                        .map(|o| MatchedOutput {
                            pin: o.pin,
                            table: apply(o.bits, k, &plain),
                        })
                        .collect(),
                });
            }
        }
        out
    }
}
