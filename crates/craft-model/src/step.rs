//! One step of the two designs from any state: the graph of the check of one cone at a time.
//!
//! [`one_step`] encodes gold and the implementation into one AIG over shared inputs, without a
//! step counter, a reset phase or a property. The registers of both sides are latches, which the
//! caller reads as free variables. A gold register holds a 0 or a 1 and has no x rail: the x of a
//! bit starts at the sources of x inside its own cone. So every compared bit ([`Compare`]) and
//! every next value of a gold register ([`GoldBit`]) is a value and an "undefined" literal.
//!
//! The list of the compared bits and of the gold register bits is trusted bookkeeping: a bit that
//! is missing here is a bit that nobody checks. [`Step::expected`] is counted from the models
//! alone, for a second look.
//!
//! Cost: the two encodings, and one pass over the ports, the pins and the registers.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::hier_name::HierPath;
use craft_model_aig::{NameTable, Side};

use crate::aig::aig::{Latch, LatchId};
use crate::aig::{Aig, AigBuilder, Init, Lit};
use crate::blast::XLit;
use crate::blast::fill::Fills;
use crate::ir::{Dir, Model, ModuleId, Op};
use crate::miter::{
    BadKind, ClockPair, Clocks, Held, MiterSpec, RegBitRef, Sides, Tick, internal, internal_msg,
    sides,
};
use crate::rules::Rules;
use crate::seq::CellPin;

/// A bit that both sides have: the claim is `undefined | (gold == imp)`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Compare {
    /// What the bit is.
    pub kind: BadKind,
    /// The port, `inst:<instance>.<pin>` for a cell input, or `clock:<clock>.<what>` for a made clock.
    pub port: String,
    /// The bit, named by the declared index of gold; with `.en` for the enable of a three-state
    /// bit.
    pub bit: String,
    /// The value of gold.
    pub gold: Lit,
    /// 1 where gold is x, or does not drive the bit.
    pub undefined: Lit,
    /// The value of the implementation.
    pub imp: Lit,
    /// For the enable of a gated clock at a pin or an output port the event that reads it, by position in
    /// [`Step::ticks`]. The claim is about every step; a run shows a difference in a step with the event.
    pub edge: Option<u32>,
}

/// One bit of a gold register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GoldBit {
    /// The bit in the flattened design.
    pub bit: RegBitRef,
    /// Its latch.
    pub latch: Lit,
    /// Its next value. With one clock that a step can be without, the one of a step with the edge: see
    /// [`Step::next_of`].
    pub next: Lit,
    /// 1 where the next value is x, in the same step.
    pub undefined: Lit,
    /// The same for a step without an edge: the stored value or the asynchronous reset. Another one than
    /// `next` with one clock only.
    pub rest: (Lit, Lit),
    /// 1 where the next value of the latch in `aig` is x, with the edge or without.
    pub any_undefined: Lit,
    /// Its start: free without an initial value and for an x in it.
    pub start: Init,
    /// Whether the register has an initial value, so the start is no choice of the check.
    pub has_init: bool,
}

/// A clock that one of the designs makes. What the two designs share of it is a [`BlackBox`], with the edges as its
/// outputs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MadeClock {
    /// The design that makes it.
    pub side: Side,
    /// Its position among those of its design, for [`crate::miter::ClockPair`].
    pub index: u32,
    /// The names of its net.
    pub names: Vec<String>,
    /// The clocks with one label have one pair of edges.
    pub label: String,
    /// The clock ports whose level its logic reads.
    pub ports: Vec<String>,
    /// Its value.
    pub value: Lit,
    /// Whether it shares its edges with a clock of the other design.
    pub is_paired: bool,
}

/// A library cell that is not modelled, or a made clock with the input pins that its edges rest on. Both sides read the
/// same free outputs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BlackBox {
    /// The instance.
    pub inst: String,
    /// The compared bits of its input pins, by position in [`Step::compares`].
    pub inputs: Vec<usize>,
    /// The free inputs of the graph that are its outputs.
    pub outputs: Vec<Lit>,
}

/// What the models say there is to compare.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Expected {
    /// The output ports of gold with their widths, in port order.
    pub outputs: Vec<(String, u32)>,
    /// The bits of the input pins of the library cells of gold that are not modelled.
    pub cell_input_bits: u64,
    /// The register bits of gold.
    pub register_bits: u64,
}

/// One step of both designs.
#[derive(Clone, Debug)]
pub struct Step {
    /// Both sides. The latches are the register bits, gold first; there is no bad.
    pub aig: Aig,
    /// The last variable of the gold side.
    pub gold_end: u32,
    /// For each register of the flattened gold design the module it is from and its position there.
    pub gold_origins: Vec<(ModuleId, u32)>,
    /// The compared bits: the output bits in port then bit order, then the cell input bits.
    pub compares: Vec<Compare>,
    /// The gold register bits, in register then bit order.
    pub gold: Vec<GoldBit>,
    /// The latches of the register bits of the implementation.
    pub imp: Vec<Lit>,
    /// The bits behind `imp`, in the flattened design of the implementation.
    pub imp_bits: Vec<RegBitRef>,
    /// The library cells that are not modelled, then the made clocks.
    pub boxes: Vec<BlackBox>,
    /// The clocks that the designs make, gold first.
    pub made: Vec<MadeClock>,
    /// The pairs of them that the step was made with: [`MiterSpec::clock_pairs`], or those of the names.
    pub clock_pairs: Vec<ClockPair>,
    /// The free inputs that stand for the undefined bits of gold ([`crate::blast::fill`]).
    pub undefined: Vec<Lit>,
    /// Where these bits come from. It says which values are worth a try; nothing rests on it.
    pub fills: Fills,
    /// The free inputs that the encoding of the implementation made, for what the Word IR leaves open.
    pub free: Vec<Lit>,
    /// The bits of the ports of the modules below the top that both sides have, with an instance of one
    /// path and a port of one name and width: gold and the implementation. They can be one signal, and
    /// nothing rests on it.
    pub nets: Vec<(Lit, Lit)>,
    /// The names of the register bits.
    pub names: NameTable,
    /// The reset inputs: the name, the active level (`true` is high) and the input itself. An
    /// input is never found by its name, because names of inputs are not unique.
    pub resets: Vec<(String, bool, Lit)>,
    /// The held inputs and the ports left out.
    pub held: Held,
    /// What there is to compare, counted from the models.
    pub expected: Expected,
    /// The events, when a step can have any of them or none. Their inputs are free, so a claim is about every set of
    /// them. Empty for a run in which every step is the edge of the one clock: no register has an
    /// asynchronous reset.
    pub ticks: Vec<Tick>,
    /// For each bit in `gold` and in `imp` the position of its event in `ticks`; none without them. A register on a
    /// made clock reads none of them and has the first one here.
    pub gold_ticks: Vec<u32>,
    /// See `gold_ticks`.
    pub imp_ticks: Vec<u32>,
    /// The events and the ports of the clocks.
    pub clocks: Clocks,
    /// The clock ports whose level something reads, each with the free input that is the level.
    pub levels: Vec<(String, Lit)>,
    /// The free inputs that say whether a latch still follows its enable at an edge at which gates open, where something
    /// reads the clock of such a gate, each with its port.
    pub opens: Vec<(String, Lit)>,
    /// With one clock that a step can be without, for each latch its next value in a step with the edge and
    /// in one without it. Empty otherwise.
    pub halves: Vec<[Lit; 2]>,
}

impl Step {
    /// The next value of the register bit of variable `v`; `None` for another variable. With one clock that a
    /// step can be without, it is the one of a step with the edge, the same logic as when every step
    /// has it.
    #[must_use]
    pub fn next_of(&self, v: u32) -> Option<Lit> {
        self.half(v, 0)
    }

    /// The next value of the register bit of variable `v` in a step without the edge of the one clock.
    #[must_use]
    pub fn rest_of(&self, v: u32) -> Option<Lit> {
        self.half(v, 1)
    }

    fn half(&self, v: u32, k: usize) -> Option<Lit> {
        use crate::aig::aig::Node;
        let Some(Node::Latch(id)) = self.aig.node(v) else {
            return None;
        };
        match self.halves.get(id.index()) {
            Some(of) => Some(of[k]),
            None => self.aig.latch(id).map(|l| l.next),
        }
    }
}

/// The variables of `aig` that the roots of `step` read, through the next values of the latches.
fn read_by(aig: &Aig, compares: &[Compare], gold: &[GoldBit]) -> Vec<bool> {
    use crate::aig::aig::Node;
    let mut seen = vec![false; aig.num_vars() as usize + 1];
    let mut stack: Vec<u32> = compares
        .iter()
        .flat_map(|c| [c.gold, c.undefined, c.imp])
        .chain(gold.iter().flat_map(|g| [g.next, g.undefined]))
        .map(Lit::var)
        .collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        match aig.node(v) {
            Some(Node::And(a, b)) => stack.extend([a.var(), b.var()]),
            Some(Node::Latch(id)) => stack.extend(aig.latch(id).map(|l| l.next.var())),
            Some(Node::Input(_)) | None => {}
        }
    }
    seen
}

/// The library cells of gold that are not modelled, with their compared input bits, which come in the
/// order of the input pins of gold.
fn black_boxes(cells: &[CellPin], compares: &[Compare]) -> Result<Vec<BlackBox>, Vec<Diagnostic>> {
    let mut boxes: Vec<BlackBox> = Vec::new();
    let mut at: BTreeMap<&HierPath, usize> = BTreeMap::new();
    let mut next = compares
        .iter()
        .position(|c| c.kind.is_pin())
        .unwrap_or(compares.len());
    for p in cells {
        let k = *at.entry(&p.key).or_insert_with(|| {
            boxes.push(BlackBox {
                inst: p.inst.clone(),
                inputs: Vec::new(),
                outputs: Vec::new(),
            });
            boxes.len() - 1
        });
        if p.dir == Dir::In {
            boxes[k].inputs.extend(next..next + p.bits.len());
            next += p.bits.len();
        } else {
            boxes[k].outputs.extend(p.bits.iter().map(|b| b.v));
        }
    }
    if next != compares.len() {
        return Err(internal_msg(
            "the cell input bits do not line up with the pins of gold".to_owned(),
        ));
    }
    Ok(boxes)
}

/// For each register bit of gold and of the implementation the position of its clock event; none in a
/// run in which every step has the one event.
fn bit_events(s: &Sides<'_>) -> Result<[Vec<u32>; 2], Vec<Diagnostic>> {
    let mut out = [Vec::new(), Vec::new()];
    if s.ticks.is_empty() {
        return Ok(out);
    }
    let sides = [&s.ge.regs, &s.ie.regs].into_iter().zip(&s.reg_events);
    for ((to, (regs, of)), on_made) in out.iter_mut().zip(sides).zip(&s.on_made) {
        for ((bits, e), on_made) in regs.iter().zip(of).zip(on_made) {
            let e = on_made.then_some(0).or(*e);
            let e = e.ok_or_else(|| internal_msg("a register has no event".to_owned()))?;
            to.extend(bits.iter().map(|_| e));
        }
    }
    Ok(out)
}

/// What [`split`] makes for a register bit: the next value in a step with the edge, in one without it, and in
/// any step.
type Halves = [XLit; 3];

/// With one clock that a step can be without, adds the steps without its edge to the graph: an input for
/// the edge, and for each register bit its next value without it. They come last, so every variable before
/// them has the number that it has when every step has the edge. The search draws its values by these
/// numbers, and so it takes the same course. Gives the halves of each bit, gold first.
fn split(
    s: &mut Sides<'_>,
    b: &mut AigBuilder,
    rules: Rules,
) -> Result<Vec<Halves>, Vec<Diagnostic>> {
    let regs = || s.ge.regs.iter().chain(&s.ie.regs).flatten();
    let bits: Vec<_> = regs().filter_map(|r| Some((r.value, r.rest?))).collect();
    let [event] = s.clocks.events.as_slice() else {
        return Ok(Vec::new());
    };
    if bits.is_empty() {
        return Ok(Vec::new());
    }
    let input = b.input(event.to_string());
    let tick = Tick {
        event: event.clone(),
        input,
        on: input,
        level: None,
    };
    let mut out = Vec::with_capacity(bits.len());
    for (id, r) in bits {
        if id.index() != out.len() {
            return Err(internal_msg("the latches are in another order".to_owned()));
        }
        let [rest, any] = r.split(b, &rules, input);
        b.set_next(id, any.v);
        out.push([r.edge, rest, any]);
    }
    s.ticks = vec![tick];
    Ok(out)
}

/// The made clocks of both designs.
fn made_clocks(s: &Sides<'_>) -> Vec<MadeClock> {
    let mut out = Vec::new();
    let values = [&s.ge.made, &s.ie.made];
    for ((side, made), values) in [Side::Gold, Side::Impl]
        .into_iter()
        .zip(&s.made)
        .zip(values)
    {
        for ((m, value), index) in made.iter().zip(values).zip(0..) {
            let at = index as usize;
            let of = |c: &crate::miter::made::Class| {
                let of = if side == Side::Gold { &c.gold } else { &c.imp };
                of.iter().any(|x| x.0 == at)
            };
            out.push(MadeClock {
                side,
                index,
                names: m.names.clone(),
                label: m.label.clone(),
                ports: m.ports.iter().cloned().collect(),
                value: value.v,
                is_paired: s.classes.iter().any(of),
            });
        }
    }
    out
}

fn latch_of(aig: &Aig, id: LatchId) -> Result<&Latch, Vec<Diagnostic>> {
    let l = aig.latch(id);
    l.ok_or_else(|| internal_msg("a register bit has no latch".to_owned()))
}

/// The gold register bits, with what [`split`] made for them.
fn gold_bits(s: &Sides<'_>, aig: &Aig, halves: &[Halves]) -> Result<Vec<GoldBit>, Vec<Diagnostic>> {
    let mut bits = Vec::new();
    for (ri, r) in s.ge.regs.iter().enumerate() {
        for (k, bit) in r.iter().enumerate() {
            bits.push((
                RegBitRef {
                    reg: u32::try_from(ri).unwrap_or(u32::MAX),
                    bit: u32::try_from(k).unwrap_or(u32::MAX),
                },
                bit.value,
                bit.undefined,
                s.gold_registers[ri].1,
            ));
        }
    }
    let mut out = Vec::with_capacity(bits.len());
    for (bit, id, undefined, has_init) in bits {
        let l = latch_of(aig, id)?;
        let own = [(l.next, undefined); 3];
        let of = halves.get(out.len());
        let of = of.map_or(own, |h| h.map(|x| (x.v, x.x)));
        let [(next, undefined), rest, (_, any_undefined)] = of;
        out.push(GoldBit {
            bit,
            latch: Lit::new(l.var, false),
            next,
            undefined,
            rest,
            any_undefined,
            start: l.init,
            has_init,
        });
    }
    Ok(out)
}

/// Refuses a gold model that the argument for the check of one step does not cover.
fn refuse(gold: &Model) -> Result<(), Vec<Diagnostic>> {
    for m in &gold.modules {
        // `TwoState` reads an x as 0, so more x can define a bit; a free value of gold would be
        // asked for every value, where gold may choose one.
        if let Some(n) = m
            .nodes
            .iter()
            .find(|n| matches!(n.op, Op::TwoState | Op::Free))
        {
            return Err(internal_msg(format!(
                "module `{}` of gold has the op {:?}, which the check of one step does not allow",
                m.name, n.op
            )));
        }
    }
    Ok(())
}

/// Encodes one step of `gold` and `imp`. `spec` gives the clock, the resets (plain inputs here),
/// the held inputs and the outputs left out; its reset phase and its start pairs are not used. The
/// register bits in `stuck` read as x: the caller knows that they always store one.
///
/// # Errors
/// As [`crate::miter::build`]. `EQV0320` for a gold model with `TwoState`
/// (map the RTL with [`Rules::with_plain_aggregates`]) or with `Free`.
pub fn one_step(
    gold: &Model,
    imp: &Model,
    spec: &MiterSpec,
    rules: &Rules,
    stuck: &BTreeSet<RegBitRef>,
) -> Result<Step, Vec<Diagnostic>> {
    refuse(gold)?;
    let spec = MiterSpec {
        start_pairs: Vec::new(),
        ..spec.clone()
    };
    let mut s = sides(gold, imp, &spec, *rules, (Some(stuck), true))?;
    let (free, nets) = (s.inputs_of_impl(), s.port_nets());
    let gtop = &gold.modules[gold.top.index()];
    let expected = Expected {
        outputs: gtop
            .ports
            .iter()
            .filter(|p| p.dir == Dir::Out)
            .map(|p| (p.name.to_string(), gtop.sigs[p.sig.index()].width))
            .collect(),
        cell_input_bits: s.cell_input_bits,
        register_bits: s.gold_registers.iter().map(|r| u64::from(r.0)).sum(),
    };
    let compares: Vec<Compare> = s
        .compared(gold, imp)?
        .into_iter()
        .map(|c| Compare {
            kind: c.kind,
            port: c.port,
            bit: c.bit,
            gold: c.gold.v,
            undefined: c.gold.x,
            imp: c.imp,
            edge: c.edge,
        })
        .collect();

    let boxes = black_boxes(&s.ge.cells, &compares)?;
    let names = s.names();
    let made = made_clocks(&s);
    let fills = s.shared.take_fills();
    let mut b = std::mem::take(&mut s.b);
    let halves = split(&mut s, &mut b, *rules)?;
    let imp_ids: Vec<_> = s.ie.regs.iter().flatten().map(|r| r.value).collect();
    let mut imp_bits = Vec::with_capacity(imp_ids.len());
    for (r, reg) in s.ie.regs.iter().zip(0..) {
        imp_bits.extend((0..).zip(r).map(|(bit, _)| RegBitRef { reg, bit }));
    }
    let aig = b.finish().map_err(|e| internal(&e))?;
    let gold_bits = gold_bits(&s, &aig, &halves)?;
    let mut imps = Vec::with_capacity(imp_ids.len());
    for id in imp_ids {
        imps.push(Lit::new(latch_of(&aig, id)?.var, false));
    }
    let [gold_ticks, imp_ticks] = bit_events(&s)?;
    s.check_free_impl(&read_by(&aig, &compares, &gold_bits))?;
    Ok(Step {
        gold_end: s.gold_end,
        gold_origins: std::mem::take(&mut s.gold_reg_origins),
        compares,
        gold: gold_bits,
        imp: imps,
        imp_bits,
        boxes,
        made,
        clock_pairs: std::mem::take(&mut s.clock_pairs),
        undefined: fills.bits.iter().map(|b| b.var).collect(),
        fills,
        free: { aig.inputs().skip(free.start).take(free.len()) }
            .map(|(_, v)| Lit::new(v, false))
            .collect(),
        nets,
        names,
        resets: std::mem::take(&mut s.reset_inputs),
        held: s.held(),
        expected,
        ticks: std::mem::take(&mut s.ticks),
        gold_ticks,
        imp_ticks,
        levels: { s.levels.iter() }
            .map(|l| (l.port.clone(), l.read[0]))
            .collect(),
        opens: { s.levels.iter() }
            .flat_map(|l| l.opens.iter().flatten().map(|w| (l.port.clone(), w[0])))
            .collect(),
        clocks: std::mem::take(&mut s.clocks),
        halves: halves.iter().map(|[e, r, _]| [e.v, r.v]).collect(),
        aig,
    })
}
