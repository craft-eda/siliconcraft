//! The usable cells of the loaded libraries, ready for mapping.
//!
//! [`MatchLib::new`] reads a [`LibSet`] once and keeps:
//!
//! - every usable combinational cell with one output and a truth table of at most 6 inputs,
//!   grouped by NPN class (Burch and Long, ICCAD 1992) and sorted by area, then by `LibCellId`;
//! - the smallest inverter;
//! - the usable flops, latches and clock gates with their [`Sequential`] data;
//! - the usable cells with a three-state output;
//! - the usable tie cells.
//!
//! A cell is usable when its Liberty `dont_use` flag is off and no pattern of
//! `synth.dont_use` matches its name ([`usable`]). A cell without a Liberty area cannot be
//! priced and is left out.

pub mod dont_use;
pub mod npn;

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{
    FnVar, Function, Master, MasterClass, PinDirection, PinUse, SeqKind, Sequential,
};

pub use dont_use::{DontUse, tie_output, usable};

use crate::codes::{SYN0301, SYN0304};
use npn::{Transform, between, canonical, mask};

/// A library cell that implements a target function.
///
/// With `f` the target of `k` leaves: variable `i` of the cell function (the `i`-th entry of
/// `vars` of the truth table of its output pin) is fed by leaf `perm[i]`, negated when bit `i`
/// of `in_neg` is set, and the output is negated when `out_neg` is set. Then
/// `f(x) = out_neg ^ cell(x[perm[0]] ^ in_neg[0], x[perm[1]] ^ in_neg[1], ...)`. Entries of
/// `perm` from `k` on are the identity.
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

/// A usable flop, latch or clock gate.
#[derive(Clone, Debug, PartialEq)]
pub struct SeqCell {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
    /// Its sequential data: clock, next state, clear, preset and the clock-gate roles.
    pub seq: Sequential,
}

/// A usable cell with a three-state output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriStateCell {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
}

/// A usable tie cell: no signal input and a constant output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TieCell {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
    /// The index in `Master::pins` of the output that is constant 0, if any.
    pub low: Option<usize>,
    /// The index in `Master::pins` of the output that is constant 1, if any.
    pub high: Option<usize>,
}

/// The areas that the technology-independent optimisation prices a node by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaEstimate {
    /// The smallest area of a usable cell whose function is a 2-input AND in any phase (an
    /// AND, NAND, OR or NOR of two inputs, each input negated or not), in square microns.
    pub and2_um2: f64,
    /// The smallest area of a usable 2-input XOR or XNOR cell, in square microns.
    pub xor2_um2: f64,
}

/// The usable cells of a library set. See the module documentation.
#[derive(Clone, Debug)]
pub struct MatchLib {
    classes: BTreeMap<(u8, u64), Vec<Member>>,
    inverter: (LibCellId, f64),
    flops: Vec<SeqCell>,
    latches: Vec<SeqCell>,
    clock_gates: Vec<SeqCell>,
    tristates: Vec<TriStateCell>,
    ties: Vec<TieCell>,
    estimate: AreaEstimate,
}

/// The truth table `(k, bits)` of a single-output combinational cell with 1 to 6 inputs.
fn comb_function(m: &Master) -> Option<(u8, u64)> {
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
}

impl Found {
    /// Files a usable cell of area `area` under its kind.
    fn add(&mut self, id: LibCellId, m: &Master, area: f64) {
        if let Some(seq) = &m.seq {
            if m.class == MasterClass::Core {
                let cell = SeqCell {
                    cell: id,
                    area,
                    seq: seq.clone(),
                };
                match seq.kind {
                    SeqKind::Flop => self.flops.push(cell),
                    SeqKind::Latch => self.latches.push(cell),
                    SeqKind::ClockGate => self.clock_gates.push(cell),
                }
            }
            return;
        }
        let tie = TieCell {
            cell: id,
            area,
            low: tie_output(m, false),
            high: tie_output(m, true),
        };
        let tie_class = matches!(
            m.class,
            MasterClass::Core | MasterClass::CoreTieHigh | MasterClass::CoreTieLow
        );
        if tie_class && (tie.low.is_some() || tie.high.is_some()) {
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
        let (canon, to_canonical) = canonical(bits, k);
        self.classes.entry((k, canon)).or_default().push(Member {
            cell: id,
            area,
            to_canonical,
        });
    }
}

impl MatchLib {
    /// Reads the usable cells of `libs`.
    ///
    /// # Errors
    /// `SYN0304` when no usable cell is an inverter. `SYN0301` when no usable cell is a
    /// 2-input AND in any phase, or none is a 2-input XOR in any phase, because
    /// [`MatchLib::estimate`] prices nodes by them. Every error found is returned.
    pub fn new(libs: &LibSet, d: &DontUse) -> Result<MatchLib, Vec<Diagnostic>> {
        let mut f = Found::default();
        for i in 0..libs.cell_count() {
            let id = LibCellId::new(i);
            let m = libs.master(id);
            let Some(area) = m.area_um2.filter(|a| a.is_finite()) else {
                continue;
            };
            if m.has_liberty && usable(m, d) {
                f.add(id, m, area);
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
        let mut diags = Vec::new();
        if f.inverter.is_none() {
            diags.push(Diagnostic::new(
                SYN0304,
                "the libraries have no usable inverter: no cell with one input whose output is the negated input",
            ));
        }
        for (v, what) in [
            (and2, "a 2-input AND in any phase (AND, NAND, OR or NOR)"),
            (xor2, "a 2-input XOR or XNOR"),
        ] {
            if v.is_none() {
                diags.push(Diagnostic::new(
                    SYN0301,
                    format!("no usable cell is {what}; the area estimate needs one"),
                ));
            }
        }
        match (f.inverter, and2, xor2) {
            (Some(inverter), Some(and2_um2), Some(xor2_um2)) => Ok(MatchLib {
                classes: f.classes,
                inverter,
                flops: f.flops,
                latches: f.latches,
                clock_gates: f.clock_gates,
                tristates: f.tristates,
                ties: f.ties,
                estimate: AreaEstimate { and2_um2, xor2_um2 },
            }),
            _ => Err(diags),
        }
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
        let (canon, from_target) = canonical(tt & mask(k), k);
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

    /// Every cell that some call of [`MatchLib::matches`] can return, by `LibCellId`.
    #[must_use]
    pub fn matchable(&self) -> Vec<LibCellId> {
        let all: BTreeSet<LibCellId> = self.classes.values().flatten().map(|m| m.cell).collect();
        all.into_iter().collect()
    }

    /// The smallest inverter (area, then `LibCellId`) and its area.
    #[must_use]
    pub fn inverter(&self) -> (LibCellId, f64) {
        self.inverter
    }

    /// The usable flops, smallest first.
    #[must_use]
    pub fn flops(&self) -> &[SeqCell] {
        &self.flops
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
        self.ties
            .iter()
            .find_map(|t| (if value { t.high } else { t.low }).map(|p| (t.cell, p)))
    }

    /// The area of a 2-input AND and of a 2-input XOR, the smallest cell of each class.
    #[must_use]
    pub fn estimate(&self) -> AreaEstimate {
        self.estimate
    }
}
