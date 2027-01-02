//! The miter and the cover model.
//!
//! [`build`] encodes the gold model (dual rail) and the implementation (two-valued) into one
//! AIG and returns two finished graphs of the same circuit: `model` (a bad per output bit that
//! says gold is defined and impl differs) and `cover` (a bad per output bit that says gold is
//! defined after the reset phase). Neither holds a constraint, a justice or a fairness item.
//!
//! # Inputs, step 0 and the reset phase
//!
//! The top input ports are paired by the key of the port name and the position of the
//! value bit (bit 0 is the least significant); both sides read the same AIG input. The key of a
//! port is its name without the selectors of the last piece (`DeclName::key`), so a gold port
//! declared with a range (`q[7:0]`) pairs with an impl port `q`; the widths must be equal
//! (`EQV0324`). The clock port is the step and
//! is not an input. The `first` latch (initial value 1, next state 0) is 1 in step 0 only.
//!
//! The reset phase is the steps `0..N` with `N = MiterSpec::reset_steps`: `phase` is `first`
//! or one of `N - 1` more latches that shift it on (initial value 0), so it is 1 exactly in
//! those steps. A reset port is forced to its active level while the phase lasts: the input the
//! sides read is `phase | in` (active high) or `!phase & in` (active low), so the reset is
//! active in the phase and free after. An asynchronous reset therefore acts in step 0 already.
//! The output bads are `!phase & ..` and the output cover targets `!phase & !first & ..`: the
//! comparison starts after the phase. Without a clock there is no latch and a reset is refused.
//!
//! # Several clocks
//!
//! With more than one event ([`ClockEvent`]) a step is any set of them, also none and several at
//! once. With one event and a register with an asynchronous reset a step has the event or none: the reset
//! acts between two edges too. Each event has an input, and a register whose event does not happen keeps its value
//! ([`crate::seq`]). In the graph of one step ([`crate::step`]) the inputs are free, so a claim is about every set.
//! Here the edges of one port have to alternate, as those of a real clock do: a latch holds the
//! level of the port, starts at any value, and an edge that does not fit it does not happen
//! ([`Tick`]). So a trace is a run of clocks that can be. The reset phase lasts until each event
//! happened `N` times, in any order: `N` latches for each event count them.
//!
//! # The level of a clock as data
//!
//! In the graph of one step the level is a free input that both sides read. Here it is the level of the port. In a
//! step with an edge of the port a reader gets the level from before or after it, which is a race; each side has an
//! input that says which ([`Miter::races`]). A bit is compared in the steps without an edge of such a port only.
//!
//! # Library cells
//!
//! Instances of library cells are paired by instance name (the path of the instance with its
//! name); the two instances must be the same library cell. An output pin of a cell is one AIG
//! input that both sides read, and gold treats it as defined. The inputs of the cell become
//! extra properties, one per bit, with the check of an output bit (a bad in `model.aig`, a
//! cover target in `cover.aig`). The instances that cannot change a logic value and that gold does
//! not ask for are left out before that ([`crate::left_out`]).
//!
//! Why sharing is sound: the cell is not modelled, so its real output is some function of its
//! history. In every step the shared free input can take the real output of impl's cell. The
//! real output of gold's cell may be possibly x; the defined value that gold reads from the
//! shared input is one of the values a possibly-x output stands for, so it refines gold's real
//! output and a pass proves the outputs equal wherever gold is defined. The refinement holds
//! only while both cells read the same values: the input bads compare every cell input bit of
//! gold, where gold is defined, with impl's, in every step including step 0 (the bads have no
//! `first` excuse). A gold input bit that is x is not compared; its cover target is then
//! unreachable and the run is vacuous there instead of passing.
//!
//! # Clocks at pins and ports
//!
//! A clock pin of a cell and an output port show the wave of a clock: a port, a phase and the edge that opens the
//! gates on the way (`Wave` of [`crate::seq`]), which have to be equal in both designs, and the enable of
//! these gates. The enable is compared as a bit of the pin or of the port. It counts at the opening
//! edge, so here it is compared in the steps with it. In the graph of one step the claim is about every
//! step, which is stricter.
//!
//! The kind of a bad comes from [`BadKind`], never from its label: an escaped identifier can be
//! named `inst:b`.
//!
//! # Cost
//!
//! Linear in the sizes of both models and in the number of ports, pins, resets and registers:
//! the two flattenings, the two encodings, one pairing map per table (ports, pins, resets, built
//! once) and one entry of the rail map and the name table per signal bit and named register bit.
//! The rail map and the name table are ordered maps, so the last two cost a logarithmic factor.
//! `cover.aig` is built from a clone of the builder before the bads are added, so the graph is
//! in memory twice while the miter is built (about the size of both models together) and
//! twice in the result.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;

use crate::aig::{Aig, AigBuilder, Init, Lit};
use crate::blast::logic::G;
use crate::blast::{Encoding, XLit};
use crate::codes::{
    EQV0320, EQV0323, EQV0324, EQV0325, EQV0326, EQV0327, EQV0328, EQV0329, EQV0330, EQV0331,
    EQV0335, EQV0339, EQV0340, EQV0355, EQV0356, EQV0357, EQV0358, EQV0359, EQV0360, EQV0365,
    EQV0366, EQV0367,
};
use craft_core::hier_name::HierPath;

use crate::ir::{Dir, Edge, InstTarget, Level, Model, ModuleId, Port};
use crate::left_out::{LeftOut, LeftOutCells};
use crate::rules::Rules;
use crate::seq::{
    CellPin, CellPinInfo, ClockEvent, ClockNets, ClockSpec, Encoded, MadeRoot, Shared, Wave,
    bit_name, clock_nets_of, level_name, one_clock_shared, open_name,
};
use craft_model_aig::{NameTable, RailMap, Side};

pub(crate) mod made;
pub use made::ClockPair;

/// The most diagnostics of one kind that `build` returns before it counts the rest.
const MAX_DIAGS: usize = 16;

/// An event of a run with several clocks.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Tick {
    /// The edge of the port.
    pub event: ClockEvent,
    /// The input that asks for the event, named as the event is.
    pub input: Lit,
    /// Whether the event happens: the input itself, but for a port with both edges in a graph from
    /// reset, where the edge has to fit the level of the port.
    pub on: Lit,
    /// The latch with the level of the port, for a port with both edges in a graph from reset.
    pub level: Option<Lit>,
}

/// The events of the clocks of a run, for the result of the run.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Clocks {
    /// The events, as `ClockNets::settle` decides them for [`ClockSpec::Several`]; for one clock
    /// the clock.
    pub events: Vec<ClockEvent>,
    /// The ports of the run that clock nothing.
    pub idle: Vec<String>,
}

impl Clocks {
    fn new(spec: &ClockSpec, events: Vec<ClockEvent>) -> Clocks {
        if let ClockSpec::One { port, edge } = spec {
            let (port, edge) = (port.clone(), *edge);
            return Clocks {
                events: vec![ClockEvent { port, edge }],
                idle: Vec::new(),
            };
        }
        let idle = spec.ports().into_iter().map(|p| p.port);
        let idle = idle.filter(|p| events.iter().all(|e| e.port != *p));
        Clocks {
            idle: idle.collect(),
            events,
        }
    }
}

/// What a miter is built for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MiterSpec {
    /// The clock of the run, the same for both sides.
    pub clock: ClockSpec,
    /// The reset ports (by the text of the port name) and their active levels. Each is active in
    /// every step of the reset phase.
    pub resets: Vec<(String, Level)>,
    /// The length of the reset phase in steps (rule "reset phase"): the resets are held active
    /// and the output bads and cover targets are masked in steps `0..reset_steps`. With 0 there
    /// is no phase and no reset is forced. Without a clock there are no steps and it is unused.
    /// With several events the phase lasts until each of them happened that many times.
    pub reset_steps: u32,
    /// The paired starts (rule "paired start"): each gold bit starts at the start of its impl
    /// bit. A gold bit is in at most one pair (`EQV0339`); both registers must have free starts
    /// (`EQV0340`). Without a clock there are no starts and they are unused.
    pub start_pairs: Vec<StartPair>,
    /// The held inputs (test ports): each top input port, by the text of its name, is the given
    /// constant in every step, in the sides that have the port. A port that both sides have is
    /// held in both (one shared literal), so a constant never hides a difference by acting on one
    /// side only. The port must be one bit wide, must not be the clock or a reset, and must be
    /// an input of at least one side (`EQV0355` to `EQV0358`). A non-empty list (or a non-empty
    /// `ignored_outputs`) also admits the inputs of impl that gold has not (see [`Held`]).
    pub constants: Vec<(String, bool)>,
    /// The outputs of impl that gold has not and the run leaves out of the comparison (a scan
    /// out). A name that is not an output of impl only is `EQV0359`.
    pub ignored_outputs: Vec<String>,
    /// The made clocks of the two designs that may be one (`made`): with `None` those with a name in
    /// common. A pair is a guess, and what has to hold for it is among the compared bits.
    pub clock_pairs: Option<Vec<ClockPair>>,
}

/// What the held inputs and the left out ports of a miter are, for the result of the run. Every
/// list is in name order. Nothing here is a verdict: the miter proves the equivalence under the
/// held inputs, and the run states them with its result.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Held {
    /// The held inputs and the sides they act on.
    pub constants: Vec<HeldInput>,
    /// The outputs of impl that are not compared.
    pub ignored_outputs: Vec<String>,
    /// The inputs of impl that gold has not, that no constant holds, and that no bad of the miter
    /// reads under the held inputs (checked on the finished graph, through the next-state
    /// functions of the registers). They are free inputs of impl.
    pub free_impl_inputs: Vec<String>,
    /// The library cells that are left out ([`crate::left_out`]).
    pub cells: Vec<LeftOutCells>,
}

impl Held {
    /// Whether no port is held, ignored or admitted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.constants.is_empty()
            && self.ignored_outputs.is_empty()
            && self.free_impl_inputs.is_empty()
    }
}

/// A held input of a miter.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HeldInput {
    /// The port, by the text of its name.
    pub port: String,
    /// The value it is held at.
    pub value: bool,
    /// The sides that have the port.
    pub on: HeldOn,
}

/// The sides on which a held input acts: the sides that have the port.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeldOn {
    /// Both sides read the one constant.
    Both,
    /// Only gold has the port.
    GoldOnly,
    /// Only impl has the port.
    ImplOnly,
}

impl HeldOn {
    /// The word of a message and of the verdict record.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::GoldOnly => "gold",
            Self::ImplOnly => "impl",
        }
    }
}

/// One bit of a register of the flattened design of one side: the register in the order of
/// the flattened design and the bit (0 is the least significant).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct RegBitRef {
    /// The register.
    pub reg: u32,
    /// The bit.
    pub bit: u32,
}

/// A gold register bit that starts at the start of an impl register bit, or at its complement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StartPair {
    /// The gold bit.
    pub gold: RegBitRef,
    /// The impl bit.
    pub imp: RegBitRef,
    /// The gold bit starts at the complement of the impl start (the flop is read through an
    /// inverted output).
    pub inverted: bool,
}

/// What a bad of `model.aig` stands for. Consumers read this, never the label.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BadKind {
    /// An output bit: gold is defined and impl differs.
    Output,
    /// The enable bad `port[i].en` of a three-state port bit. The bad right after it in
    /// [`Miter::outputs`] is its value bad `port[i]`, the partner built with it.
    TristateEnable,
    /// A bit of a library cell input pin.
    CellInput,
    /// What has to hold for a pair of made clocks. In a miter this bad is never 1: another clock is no
    /// difference that an output shows.
    MadeClock,
}

impl BadKind {
    /// Whether the bit is compared in every step of the reset phase, because what the two designs share rests on
    /// it: the outputs of a cell or the edges of a made clock.
    #[must_use]
    pub fn is_pin(self) -> bool {
        matches!(self, Self::CellInput | Self::MadeClock)
    }
}

/// The output bit (or the cell input bit) behind a bad.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutputBitRef {
    /// What the bad stands for.
    pub kind: BadKind,
    /// The port, by the text of its name; `inst:<instance>.<pin>` for a cell input, and
    /// `clock:<clock>.<what>` for a made clock.
    pub port: String,
    /// The bit, named by the declared index of gold (`q[7]`); `inst:<instance>.<pin>[i]` for a
    /// cell input.
    pub bit: String,
}

/// The miter and the cover model of a pair of models.
#[derive(Clone, Debug)]
pub struct Miter {
    /// The bads say that gold is defined and impl differs: one per output bit in port then bit
    /// order, then one per bit of every library cell input pin.
    pub model: Aig,
    /// The same circuit; one bad per entry of `outputs`, in the same order, that says gold is
    /// defined after the reset phase, or after step 0 for a cell input bit (cell input bits are
    /// included, so a cut point cannot hide a gold x).
    pub cover: Aig,
    /// The literal that is 1 in step 0 only; `None` without a clock.
    pub first: Option<Lit>,
    /// What each bad of `model` and each target of `cover` stands for, one to one.
    pub outputs: Vec<OutputBitRef>,
    /// The declared bit behind each register latch, by side.
    pub names: NameTable,
    /// The x literal of each gold value literal.
    pub rails: RailMap,
    /// The register bit behind each value latch (by its positive literal), by side.
    pub reg_bits: BTreeMap<Lit, (Side, RegBitRef)>,
    /// The shared start input of each paired impl bit (rule "paired start"); empty without
    /// start pairs.
    pub start_inputs: BTreeMap<RegBitRef, Lit>,
    /// The free values that the blasters add on the gold side (`free<n>`, from an `Op::Free`
    /// node). They stand for any value gold may take, so the gold start check of a trace leaves
    /// them free. The RTL mapping makes no such node today.
    pub gold_frees: Vec<Lit>,
    /// The inputs that choose, for each side, whether the readers of a clock read its level from before or after
    /// an edge. The standard allows both, so a trace shows a difference only when each choice does, and the
    /// check of a trace leaves them free.
    pub races: Vec<Lit>,
    /// The literal that is 1 in a step that shows that a trace is no run: it has an edge of a made clock that no change
    /// gave. `None` without made clocks. `races` has the inputs that ask for such edges.
    pub wrong: Option<Lit>,
    /// The edges of the made clocks of both sides, with their names.
    pub made_edges: Vec<(String, Lit)>,
    /// The steps without an edge of a port that a trace needs before and after each step with one, so that every made
    /// clock had its edges by then in either order. 0 without made clocks.
    pub idle: usize,
    /// The free values that the encoding of impl makes, in its order. It is the order of
    /// `crate::step::Step::free` for the same impl; the names differ, because they count all inputs.
    pub impl_frees: Vec<Lit>,
    /// The module and the index in its `Module::regs` of each register of the flattened gold
    /// design, in the register order of `reg_bits`: where a fact of the mapping
    /// (`crate::facts`) lands in each instance.
    pub gold_reg_origins: Vec<(ModuleId, u32)>,
    /// The held inputs, the outputs left out and the free inputs of impl: what the equivalence
    /// the miter proves is under (see [`Held`]).
    pub held: Held,
    /// The raw AIG inputs of the reset ports (the input before the reset phase forces it) with
    /// their active level (`true` is high), in port order. A simulation of the AIG holds them
    /// at the inactive level after the reset phase (`fc_search::simulate::Hold`).
    pub reset_inputs: Vec<(String, bool)>,
    /// The events, when a step can have any of them or none: with several clocks, or with an asynchronous
    /// reset. Empty for a run in which every step is the edge of the one clock.
    pub ticks: Vec<Tick>,
}

fn diags_cap(mut v: Vec<Diagnostic>, code_more: &str) -> Vec<Diagnostic> {
    if v.len() > MAX_DIAGS {
        let more = v.len() - MAX_DIAGS;
        v.truncate(MAX_DIAGS);
        if let Some(l) = v.last_mut() {
            l.message = format!("{}; and {more} more ({code_more})", l.message);
        }
    }
    v
}

fn tag(side: &str, ds: Vec<Diagnostic>) -> impl Iterator<Item = Diagnostic> + use<'_> {
    ds.into_iter().map(move |d| {
        let m = format!("{side}: {}", d.message);
        d.with_message(m)
    })
}

/// The paired ports as positions in the port lists of the tops, in the order of gold.
#[derive(Default)]
pub(crate) struct Paired {
    /// The input ports of gold (the clock excluded).
    ins: Vec<usize>,
    /// The output ports: position in gold, position in impl.
    outs: Vec<(usize, usize)>,
    /// The input ports of impl that gold has not, by name: the position in impl and whether a
    /// constant holds the port.
    impl_ins: Vec<(String, usize, bool)>,
    /// The outputs of impl that gold has not and `MiterSpec::ignored_outputs` names.
    ignored: Vec<String>,
}

/// The ports a spec holds or leaves out, by name.
pub(crate) struct Admit<'a> {
    constants: BTreeMap<&'a str, bool>,
    ignored: BTreeSet<&'a str>,
}

impl<'a> Admit<'a> {
    fn new(spec: &'a MiterSpec) -> Self {
        Self {
            constants: spec
                .constants
                .iter()
                .map(|(n, v)| (n.as_str(), *v))
                .collect(),
            ignored: spec.ignored_outputs.iter().map(String::as_str).collect(),
        }
    }

    /// Whether the spec asks for held inputs or left out outputs, which admits the inputs of
    /// impl that gold has not (they are checked on the finished graph).
    fn open(&self) -> bool {
        !self.constants.is_empty() || !self.ignored.is_empty()
    }
}

pub(crate) struct TopPort {
    width: u32,
    port: usize,
}

/// The ports of one direction of the top module, by the text of the name.
fn ports_by_name(m: &Model, dir: Dir) -> BTreeMap<String, TopPort> {
    let top = &m.modules[m.top.index()];
    top.ports
        .iter()
        .enumerate()
        .filter(|(_, p)| p.dir == dir)
        .map(|(i, p)| {
            (
                p.name.key(),
                TopPort {
                    width: top.sigs[p.sig.index()].width,
                    port: i,
                },
            )
        })
        .collect()
}

/// The declared name of bit `i` of a port of gold, for reports.
fn bit_label(m: &Model, port: &Port, i: u32) -> String {
    let top = &m.modules[m.top.index()];
    let sig = &top.sigs[port.sig.index()];
    let w = u64::from(sig.width);
    if port.name.width() == Some(w)
        && let Some(b) = port.name.try_bit(u64::from(i))
    {
        return b;
    }
    if let Some(n) = sig.name.as_ref().filter(|n| n.width() == Some(w))
        && let Some(b) = n.try_bit(u64::from(i))
    {
        return b;
    }
    bit_name(&port.name.to_string(), sig.width, i)
}

/// Checks that both tops have the same ports (inputs and outputs, except the clock) with the same
/// widths, and returns the names in the order of gold.
fn pair_ports(
    ins: &[BTreeMap<String, TopPort>; 2],
    gold: &Model,
    imp: &Model,
    clocks: &BTreeSet<String>,
    admit: &Admit<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Paired {
    let mut found = Paired::default();
    let outs = [ports_by_name(gold, Dir::Out), ports_by_name(imp, Dir::Out)];
    for dir in [Dir::In, Dir::Out] {
        let (g, i) = if dir == Dir::In {
            (&ins[0], &ins[1])
        } else {
            (&outs[0], &outs[1])
        };
        let skip = |n: &str| dir == Dir::In && clocks.contains(n);
        let word = if dir == Dir::In { "input" } else { "output" };
        let mut order: Vec<(&String, &TopPort)> = g.iter().collect();
        order.sort_by_key(|(_, p)| p.port);
        for (name, gp) in order {
            if skip(name) {
                continue;
            }
            match i.get(name) {
                // A held port of gold only: gold reads the constant.
                None if dir == Dir::In && admit.constants.contains_key(name.as_str()) => {
                    found.ins.push(gp.port);
                }
                None => diags.push(Diagnostic::new(
                    EQV0323,
                    format!("the {word} port `{name}` is in gold only"),
                )),
                Some(ip) if ip.width != gp.width => diags.push(Diagnostic::new(
                    EQV0324,
                    format!(
                        "the {word} port `{name}` has {} bits in gold and {} in impl",
                        gp.width, ip.width
                    ),
                )),
                Some(ip) => {
                    if dir == Dir::In {
                        found.ins.push(gp.port);
                    } else {
                        found.outs.push((gp.port, ip.port));
                    }
                }
            }
        }
        for (name, ip) in i.iter().filter(|(n, _)| !skip(n) && !g.contains_key(*n)) {
            if dir == Dir::In && (admit.open() || admit.constants.contains_key(name.as_str())) {
                let held = admit.constants.contains_key(name.as_str());
                found.impl_ins.push((name.clone(), ip.port, held));
            } else if dir == Dir::Out && admit.ignored.contains(name.as_str()) {
                found.ignored.push(name.clone());
            } else {
                diags.push(Diagnostic::new(
                    EQV0323,
                    format!("the {word} port `{name}` is in impl only"),
                ));
            }
        }
    }
    found
}

/// The checks of the held inputs and of the left out outputs: each name once, a constant is not
/// a clock or a reset, is an input of a side and one bit wide, and an ignored output is an
/// output of impl that gold has not.
fn check_admitted(
    spec: &MiterSpec,
    ins: [&BTreeMap<String, TopPort>; 2],
    outs: [&BTreeMap<String, TopPort>; 2],
    clocks: &BTreeSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (name, _) in &spec.constants {
        if !seen.insert(name) {
            diags.push(Diagnostic::new(
                EQV0355,
                format!("the port `{name}` is named twice in `equiv.constants`"),
            ));
            continue;
        }
        if clocks.contains(name) || spec.resets.iter().any(|(r, _)| r == name) {
            diags.push(Diagnostic::new(
                EQV0356,
                format!("the constant port `{name}` is the clock or a reset port"),
            ));
            continue;
        }
        let (g, i) = (ins[0].get(name), ins[1].get(name));
        if g.is_none() && i.is_none() {
            diags.push(Diagnostic::new(
                EQV0357,
                format!("the constant port `{name}` is an input of neither top module"),
            ));
            continue;
        }
        for (side, p) in [("gold", g), ("impl", i)] {
            if let Some(p) = p.filter(|p| p.width != 1) {
                diags.push(Diagnostic::new(
                    EQV0358,
                    format!(
                        "the constant port `{name}` has {} bits in {side}, but a constant port \
                         is one bit",
                        p.width
                    ),
                ));
            }
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for name in &spec.ignored_outputs {
        if !seen.insert(name) {
            diags.push(Diagnostic::new(
                EQV0355,
                format!("the port `{name}` is named twice in `equiv.ignore_outputs`"),
            ));
        } else if !outs[1].contains_key(name) || outs[0].contains_key(name) {
            let why = if outs[0].contains_key(name) {
                "gold has it too"
            } else {
                "impl has no such output"
            };
            diags.push(Diagnostic::new(
                EQV0359,
                format!("the ignored output `{name}` is not an output of impl only: {why}"),
            ));
        }
    }
}

/// The variables of `aig` that some bad reads: through the gates and, at a latch, through its
/// next-state literal.
fn read_by_bads(aig: &Aig) -> Vec<bool> {
    use craft_model_aig::aig::Node;
    let mut seen = vec![false; usize::try_from(aig.num_vars()).unwrap_or(0) + 1];
    let mut stack: Vec<u32> = aig.bads().iter().map(|(_, l)| l.var()).collect();
    while let Some(v) = stack.pop() {
        let Some(slot) = seen.get_mut(v as usize) else {
            continue;
        };
        if std::mem::replace(slot, true) {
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

/// What the pairing needs of a cell pin.
struct PinData {
    width: u32,
    ordinal: u32,
    /// The instance for messages.
    inst: String,
}

/// The instance path, the pin and the direction.
type PinKey = (HierPath, String, Dir);

/// The pins of one side by (instance, pin, direction). The instance is the `HierPath` key of the
/// flattened path, so no raw text can make two instances one. A pin bound twice in one instance is
/// `EQV0328`. Two instances (two ordinals) under one key are a matter of [`instances`].
fn pin_map(
    side: &str,
    pins: Vec<CellPinInfo>,
    diags: &mut Vec<Diagnostic>,
) -> BTreeMap<PinKey, PinData> {
    let mut m: BTreeMap<PinKey, PinData> = BTreeMap::new();
    for p in pins {
        let key = (p.key.clone(), p.port.clone(), p.dir);
        if let Some(old) = m.get(&key) {
            if old.ordinal == p.ordinal {
                diags.push(Diagnostic::new(
                    EQV0328,
                    format!(
                        "{side}: the pin `{}` of the cell instance `{}` is bound twice in the \
                         instance, so the instance cannot be paired by name",
                        p.port, p.inst
                    ),
                ));
            }
            continue;
        }
        m.insert(
            key,
            PinData {
                width: p.width,
                ordinal: p.ordinal,
                inst: p.inst,
            },
        );
    }
    m
}

/// The library cell instances of one side: the key, the cell and the name for messages.
type CellInsts = [(HierPath, Arc<str>, String)];

/// The cell and the name for messages of each instance of one side, by `HierPath` key. Two
/// instances under one key are `EQV0328`, once for the key and whatever pins they connect: one of
/// them would stand for both. Such a key goes into `twice`.
fn instances<'a>(
    side: &str,
    insts: &'a CellInsts,
    twice: &mut BTreeSet<&'a HierPath>,
    diags: &mut Vec<Diagnostic>,
) -> BTreeMap<&'a HierPath, (&'a Arc<str>, &'a str)> {
    let mut m = BTreeMap::new();
    let mut found = BTreeSet::new();
    for (k, c, n) in insts {
        if m.insert(k, (c, n.as_str())).is_some() && found.insert(k) {
            diags.push(Diagnostic::new(
                EQV0328,
                format!(
                    "{side}: two cell instances have the name `{n}`, so neither can be paired by \
                     name"
                ),
            ));
        }
    }
    twice.extend(found);
    m
}

/// Pairs the library cell instances by name: both sides must have the instance, with the same
/// cell, the same input pins and the same pin widths. An output pin may be on one side only: a
/// pin that an instance leaves open drives nothing, so that side has no value to compare. The
/// output is then a free input that the other side alone reads, as an output of a paired cell
/// is: any value it can have is among the values that the check asks about, and a compared bit
/// that depends on it is a difference. An open input is another matter, the cell of the other
/// side reads a value there. An instance without a connected pin needs its
/// partner too. A key that two instances of a side share is not paired. Returns the cells of the
/// instances without a partner or with another cell as the partner.
fn pair_cells(
    [g, i]: [Vec<CellPinInfo>; 2],
    [gi, ii]: [&CellInsts; 2],
    diags: &mut Vec<Diagnostic>,
) -> BTreeSet<Arc<str>> {
    let mut alone = BTreeSet::new();
    let (mut gm, mut im) = (pin_map("gold", g, diags), pin_map("impl", i, diags));
    let mut twice = BTreeSet::new();
    let mut gi = instances("gold", gi, &mut twice, diags);
    let mut ii = instances("impl", ii, &mut twice, diags);
    if !twice.is_empty() {
        gi.retain(|k, _| !twice.contains(k));
        ii.retain(|k, _| !twice.contains(k));
        gm.retain(|k, _| !twice.contains(&k.0));
        im.retain(|k, _| !twice.contains(&k.0));
    }
    for (k, (gc, n)) in &gi {
        match ii.get(k) {
            None => {
                alone.insert(Arc::clone(gc));
                diags.push(Diagnostic::new(
                    EQV0325,
                    format!(
                        "the cell instance `{n}` is in gold, impl has no instance of that name"
                    ),
                ));
            }
            Some((ic, _)) if ic != gc => {
                alone.extend([Arc::clone(gc), Arc::clone(ic)]);
                diags.push(Diagnostic::new(
                    EQV0327,
                    format!("the cell instance `{n}` is a `{gc}` in gold and a `{ic}` in impl"),
                ));
            }
            Some(_) => {}
        }
    }
    for (k, (ic, n)) in &ii {
        if !gi.contains_key(k) {
            alone.insert(Arc::clone(ic));
            diags.push(Diagnostic::new(
                EQV0325,
                format!("the cell instance `{n}` is in impl, gold has no instance of that name"),
            ));
        }
    }
    for ((key, port, dir), gd) in &gm {
        if !ii.contains_key(key) {
            continue;
        }
        match im.get(&(key.clone(), port.clone(), *dir)) {
            None if im.contains_key(&(key.clone(), port.clone(), flip(*dir))) => {
                diags.push(Diagnostic::new(
                    EQV0335,
                    format!(
                        "the pin `{port}` of the cell instance `{}` is an {dir} in gold \
                         and an {} in impl",
                        gd.inst,
                        flip(*dir)
                    ),
                ));
            }
            None if *dir == Dir::Out => {}
            None => diags.push(Diagnostic::new(
                EQV0323,
                format!(
                    "the pin `{port}` of the cell instance `{}` is in gold only",
                    gd.inst
                ),
            )),
            Some(id) if id.width != gd.width => diags.push(Diagnostic::new(
                EQV0324,
                format!(
                    "the pin `{port}` of the cell instance `{}` has {} bits in gold \
                     and {} in impl",
                    gd.inst, gd.width, id.width
                ),
            )),
            Some(_) => {}
        }
    }
    for ((key, port, dir), id) in &im {
        let other = gm.contains_key(&(key.clone(), port.clone(), flip(*dir)));
        let is_open = *dir == Dir::In && !gm.contains_key(&(key.clone(), port.clone(), *dir));
        if gi.contains_key(key) && is_open && !other {
            diags.push(Diagnostic::new(
                EQV0323,
                format!(
                    "the pin `{port}` of the cell instance `{}` is in impl only",
                    id.inst
                ),
            ));
        }
    }
    alone
}

/// Why the cells `alone`, which have an instance without a partner, are black boxes although
/// they have a function: one diagnostic for each cell, by name.
fn unmodelled(models: [&Model; 2], alone: &BTreeSet<Arc<str>>) -> Vec<Diagnostic> {
    let mut found = BTreeMap::new();
    let insts = models
        .iter()
        .flat_map(|m| &m.modules)
        .flat_map(|m| &m.insts);
    for i in insts.filter(|_| !alone.is_empty()) {
        if let InstTarget::Cell(c) = &i.target
            && let Some(u) = &c.unmodelled
            && alone.contains(&c.name)
        {
            found.entry(&c.name).or_insert(u);
        }
    }
    found
        .into_values()
        .map(|u| Diagnostic::new(u.code.clone(), u.why.clone()))
        .collect()
}

fn flip(d: Dir) -> Dir {
    match d {
        Dir::In => Dir::Out,
        Dir::Out => Dir::In,
    }
}

/// Checks the resets of the run against the input ports of both tops. The port maps are built
/// once; the cost is `R log R + R log P`.
fn check_resets(
    spec: &MiterSpec,
    ins: [(&str, &BTreeMap<String, TopPort>); 2],
    clocks: &BTreeSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    if spec.resets.is_empty() {
        return;
    }
    if clocks.is_empty() {
        diags.push(Diagnostic::new(
            EQV0329,
            "resets are given, but the clock is `none`: there is no step 0 to force them in",
        ));
        return;
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (name, _) in &spec.resets {
        if !seen.insert(name) {
            diags.push(Diagnostic::new(
                EQV0331,
                format!("the reset port `{name}` is named twice"),
            ));
            continue;
        }
        if clocks.contains(name) {
            diags.push(Diagnostic::new(
                EQV0330,
                format!("the reset port `{name}` is the clock port"),
            ));
            continue;
        }
        for (side, ports) in ins {
            match ports.get(name) {
                None => diags.push(Diagnostic::new(
                    EQV0326,
                    format!("the top module of {side} has no input port `{name}`"),
                )),
                Some(p) if p.width != 1 => diags.push(Diagnostic::new(
                    EQV0326,
                    format!(
                        "the reset port `{name}` has {} bits in {side}, but a reset is one bit",
                        p.width
                    ),
                )),
                Some(_) => {}
            }
        }
    }
}

/// `!gx & (gv != iv)`: gold is defined and the sides differ.
fn differs(g: &mut G<'_>, gold: XLit, imp: XLit) -> Lit {
    let d = g.xor(gold.v, imp.v);
    g.and(!gold.x, d)
}

/// The two encoded sides of a run over shared inputs, before any property is made.
pub(crate) struct Sides<'a> {
    pub(crate) b: AigBuilder,
    /// The literal that is 1 in step 0 only; `None` without a clock and for one step.
    first: Option<Lit>,
    /// The literal that is 1 in the reset phase.
    phase: Option<Lit>,
    paired: Paired,
    admit: Admit<'a>,
    /// The input ports of each side by name.
    ins: [BTreeMap<String, TopPort>; 2],
    pub(crate) ge: Encoded,
    pub(crate) ie: Encoded,
    pub(crate) shared: Shared,
    /// The inputs that the encoding of gold made.
    gold_inputs: std::ops::Range<usize>,
    /// The last variable of the gold side.
    pub(crate) gold_end: u32,
    pub(crate) gold_reg_origins: Vec<(ModuleId, u32)>,
    /// The input bits of the library cells of gold that are not modelled, counted before the
    /// encoding.
    pub(crate) cell_input_bits: u64,
    /// The width of each register of gold and whether it has an initial value.
    pub(crate) gold_registers: Vec<(u32, bool)>,
    /// The input of each reset port with its name and its active level (`true` is high). The names
    /// of inputs are not unique: a free value or the output of a cell can have the name of a port.
    pub(crate) reset_inputs: Vec<(String, bool, Lit)>,
    /// The inputs of impl that gold has not and no constant holds, with their literals.
    free_impl: Vec<(String, Vec<Lit>)>,
    start_inputs: BTreeMap<RegBitRef, Lit>,
    /// The events of a run with several, in their order.
    pub(crate) ticks: Vec<Tick>,
    /// The clock ports whose level something reads.
    pub(crate) levels: Vec<LevelOf>,
    pub(crate) clocks: Clocks,
    /// For each register of gold and of impl the position of its event in `ticks`; none for one on a made clock.
    pub(crate) reg_events: [Vec<Option<u32>>; 2],
    /// For each register of gold and of impl whether it is on a made clock.
    pub(crate) on_made: [Vec<bool>; 2],
    /// For each side the made clocks, and the classes of those that share their edges.
    pub(crate) made: [Vec<MadeRoot>; 2],
    pub(crate) classes: Vec<made::Class>,
    pub(crate) clock_pairs: Vec<ClockPair>,
    /// What their edges are in a graph from reset.
    run: Option<made::Run>,
    /// The library cells that are left out.
    left_out: Vec<LeftOutCells>,
}

/// A bit of an output port.
struct OutputRow {
    port: String,
    label: String,
    gold: XLit,
    imp: XLit,
    /// The drives of the two sides when one has one.
    drives: Option<(XLit, XLit)>,
    /// For the enable of a clock the event that reads it, by position ([`Encoded::port_edges`]).
    edge: Option<u32>,
}

/// The two values of a compared bit: gold and impl, each with its x literal.
pub(crate) struct Compared {
    pub(crate) kind: BadKind,
    pub(crate) port: String,
    pub(crate) bit: String,
    /// Gold; its x is 1 where the bit is not compared.
    pub(crate) gold: XLit,
    pub(crate) imp: Lit,
    /// For the enable of a clock the event that reads it, by position in those of the run.
    pub(crate) edge: Option<u32>,
}

impl Sides<'_> {
    /// The declared bit behind each register latch, by side.
    pub(crate) fn names(&self) -> NameTable {
        let mut names = NameTable::new();
        for (side, e) in [(Side::Gold, &self.ge), (Side::Impl, &self.ie)] {
            for bit in e.regs.iter().flatten() {
                if let Some(n) = &bit.name {
                    names.insert(bit.value, side, n.clone());
                    if let Some(f) = &bit.flat {
                        names.insert_flat(bit.value, f.clone());
                    }
                    if bit.inverted {
                        names.mark_inverted(bit.value);
                    }
                }
            }
        }
        names
    }

    /// The positions of the inputs that the encoding of the implementation made, its free values: all since
    /// that of gold. It is for a caller that has not added one since.
    pub(crate) fn inputs_of_impl(&self) -> std::ops::Range<usize> {
        self.gold_inputs.end..self.b.num_inputs()
    }

    /// The bits of the ports below the top that both sides have under one name, gold first.
    pub(crate) fn port_nets(&self) -> Vec<(Lit, Lit)> {
        let mut nets: Vec<(Lit, Lit)> = Vec::new();
        for (name, gold) in &self.ge.ports {
            if let Some(imp) = self.ie.ports.get(name).filter(|i| i.len() == gold.len()) {
                nets.extend(gold.iter().zip(imp).map(|(g, i)| (g.v, i.v)));
            }
        }
        nets.sort_unstable();
        nets.dedup();
        nets
    }

    /// `EQV0360` for each input of impl only that `read` (by variable) says is read.
    pub(crate) fn check_free_impl(&self, read: &[bool]) -> Result<(), Vec<Diagnostic>> {
        let diags: Vec<Diagnostic> = self
            .free_impl
            .iter()
            .filter(|(_, lits)| lits.iter().any(|l| read[l.var() as usize]))
            .map(|(name, _)| {
                Diagnostic::new(
                    EQV0360,
                    format!(
                        "the input port `{name}` is only in the implementation and a compared \
                         output depends on it; hold it in `equiv.constants`"
                    ),
                )
            })
            .collect();
        if diags.is_empty() {
            Ok(())
        } else {
            Err(diags_cap(diags, "inputs of impl only"))
        }
    }

    /// What the held inputs and the left out ports are.
    pub(crate) fn held(&self) -> Held {
        Held {
            constants: self
                .admit
                .constants
                .iter()
                .map(|(&n, &value)| HeldInput {
                    port: n.to_owned(),
                    value,
                    on: match (self.ins[0].contains_key(n), self.ins[1].contains_key(n)) {
                        (true, true) => HeldOn::Both,
                        (true, false) => HeldOn::GoldOnly,
                        _ => HeldOn::ImplOnly,
                    },
                })
                .collect(),
            ignored_outputs: self.paired.ignored.clone(),
            free_impl_inputs: self.free_impl.iter().map(|(n, _)| n.clone()).collect(),
            cells: self.left_out.clone(),
        }
    }

    /// The bits of the paired output ports with the drive of each side, in port then bit order:
    /// the port, the label, gold and impl with their drives. A side without a drive drives the
    /// bit; `None` when neither has one.
    fn outputs(&self, gold: &Model, imp: &Model) -> Result<Vec<OutputRow>, Vec<Diagnostic>> {
        let gtop = &gold.modules[gold.top.index()];
        let itop = &imp.modules[imp.top.index()];
        let mut out = Vec::new();
        for &(gi, ii) in &self.paired.outs {
            let (gp, ip) = (&gtop.ports[gi], &itop.ports[ii]);
            let name = gp.name.to_string();
            let (Some(gb), Some(ib)) = (self.ge.sigs.get(&gp.sig), self.ie.sigs.get(&ip.sig))
            else {
                return Err(internal_msg(format!(
                    "the output port `{name}` has no value"
                )));
            };
            if gb.len() != ib.len() {
                return Err(internal_msg(format!(
                    "the output port `{name}` has {} bits in gold and {} in impl after encoding",
                    gb.len(),
                    ib.len()
                )));
            }
            let (gd, id) = (self.ge.drives.get(&gp.sig), self.ie.drives.get(&ip.sig));
            for (i, (gx, ix)) in gb.iter().zip(ib).enumerate() {
                let label = bit_label(gold, gp, u32::try_from(i).unwrap_or(u32::MAX));
                let drives = (gd.is_some() || id.is_some()).then(|| {
                    // Either side can leave the bit undriven: a bit that has no drive entry is
                    // driven (a plain net).
                    let driven = XLit::defined(Lit::TRUE);
                    (
                        gd.and_then(|d| d.get(i)).copied().unwrap_or(driven),
                        id.and_then(|d| d.get(i)).copied().unwrap_or(driven),
                    )
                });
                let bit = u32::try_from(i).unwrap_or(u32::MAX);
                let edges = [(&self.ge, gp.sig), (&self.ie, ip.sig)];
                let edge = edges.iter().find_map(|(e, s)| e.port_edges.get(&(*s, bit)));
                out.push(OutputRow {
                    port: name.clone(),
                    label,
                    gold: *gx,
                    imp: *ix,
                    drives,
                    edge: edge.copied(),
                });
            }
        }
        Ok(out)
    }

    /// Every compared bit: the output bits (a bit that either side can leave undriven gives its
    /// enable, then its value where gold drives it), then the bits of the cell input pins.
    pub(crate) fn compared(
        &mut self,
        gold: &Model,
        imp: &Model,
    ) -> Result<Vec<Compared>, Vec<Diagnostic>> {
        let mut out = Vec::new();
        for row in self.outputs(gold, imp)? {
            let (port, bit, gx, ix, drives) = (row.port, row.label, row.gold, row.imp, row.drives);
            let mut value = gx;
            if let Some((gd, id)) = drives {
                out.push(Compared {
                    kind: BadKind::TristateEnable,
                    port: port.clone(),
                    bit: format!("{bit}.en"),
                    gold: gd,
                    imp: id.v,
                    edge: None,
                });
                // Gold drives a defined value: `gd.v` implies `!gd.x`.
                let compared = self.b.and(gd.v, !gx.x);
                value.x = !compared;
            }
            out.push(Compared {
                kind: BadKind::Output,
                port,
                bit,
                gold: value,
                imp: ix.v,
                edge: row.edge,
            });
        }
        for p in cell_input_bits(&self.ge.cells, &self.ie.cells)? {
            out.push(Compared {
                kind: p.kind,
                port: p.base,
                bit: p.bit,
                gold: p.gold,
                imp: p.imp.v,
                edge: p.edge,
            });
        }
        Ok(out)
    }
}

/// Makes the inputs of both designs.
struct Inputs<'a, 's> {
    shared: &'a mut Shared,
    admit: &'a Admit<'s>,
    /// The resets are plain inputs, for one step from any state.
    free: bool,
    /// The marker of the reset phase.
    phase: Option<Lit>,
}

impl Inputs<'_, '_> {
    /// The inputs of the ports of gold. Returns the input of each reset port with its name and
    /// whether its active level is high.
    fn of_gold(
        &mut self,
        b: &mut AigBuilder,
        gold: &Model,
        paired: &Paired,
        spec: &MiterSpec,
    ) -> Result<Vec<(String, bool, Lit)>, Vec<Diagnostic>> {
        let mut reset_inputs = Vec::new();
        let gtop = &gold.modules[gold.top.index()];
        let levels: BTreeMap<&str, Level> =
            spec.resets.iter().map(|(n, l)| (n.as_str(), *l)).collect();
        for &pi in &paired.ins {
            let port = &gtop.ports[pi];
            let name = port.name.key();
            let w = gtop.sigs[port.sig.index()].width;
            let level = levels.get(name.as_str()).copied();
            for i in 0..w {
                if let Some(&v) = self.admit.constants.get(name.as_str()) {
                    let held = if v { Lit::TRUE } else { Lit::FALSE };
                    self.shared.bind_top(&name, i, held)?;
                    continue;
                }
                let n = bit_name(&name, w, i);
                let raw = b.input(n.clone());
                if let Some(l) = level.filter(|_| self.phase.is_some() || self.free) {
                    reset_inputs.push((n, l == Level::High, raw));
                }
                let lit = match (self.phase, level) {
                    (Some(p), Some(Level::High)) => !b.and(!p, !raw),
                    (Some(p), Some(Level::Low)) => b.and(!p, raw),
                    _ => raw,
                };
                self.shared.bind_top(&name, i, lit)?;
            }
        }
        Ok(reset_inputs)
    }

    /// The inputs of impl that gold has not: held at their constant, or free inputs that the
    /// finished graph is checked for ([`Sides::check_free_impl`]).
    fn of_impl(
        &mut self,
        b: &mut AigBuilder,
        imp: &Model,
        paired: &Paired,
    ) -> Result<Vec<(String, Vec<Lit>)>, Vec<Diagnostic>> {
        let itop = &imp.modules[imp.top.index()];
        let mut free = Vec::new();
        for (name, pi, held) in &paired.impl_ins {
            let w = itop.sigs[itop.ports[*pi].sig.index()].width;
            let mut lits = Vec::new();
            for i in 0..w {
                if *held {
                    let v = self.admit.constants.get(name.as_str()).copied();
                    let held = if v == Some(true) {
                        Lit::TRUE
                    } else {
                        Lit::FALSE
                    };
                    self.shared.bind_top(name, i, held)?;
                } else {
                    let lit = b.input(bit_name(name, w, i));
                    self.shared.bind_top(name, i, lit)?;
                    lits.push(lit);
                }
            }
            if !*held {
                free.push((name.clone(), lits));
            }
        }
        Ok(free)
    }
}

/// Compares the clock pins of the cells that are not modelled. The outputs of a cell are one value for both
/// sides, so the cell has to see the same wave in both: the same port (`EQV0365`), and the same phase and
/// gate edge (`EQV0366`). What is left is the enable of a gated clock, which is a compared bit
/// ([`CellPin::edge`]). A pin that one side does not have is a matter of [`pair_cells`].
///
/// Gives the pins that are on a made clock. Which made clocks are one is a guess, so another one is no error here: the
/// cell gets claims about its clock ([`clock_pins`]).
fn check_cell_clocks(
    gold: &ClockNets,
    imp: &ClockNets,
    diags: &mut Vec<Diagnostic>,
) -> Vec<MadePin> {
    let mut made = Vec::new();
    let roots = [gold, imp].map(ClockNets::made_of_pins);
    let theirs = imp.cell_clocks();
    for (key, wave) in gold.cell_clocks() {
        let Some(other) = theirs.get(&key) else {
            continue;
        };
        if wave.made || other.made {
            let of = |k: usize| roots[k].get(&key).copied();
            let both = of(0).zip(of(1)).filter(|_| wave.fits(other));
            made.push(MadePin { key, both });
            continue;
        }
        if wave.fits(other) {
            continue;
        }
        let (inst, pin) = key;
        let code = if wave.port == other.port {
            EQV0366
        } else {
            EQV0365
        };
        diags.push(Diagnostic::new(
            code,
            format!(
                "the clock pin `{pin}` of the cell instance `{}` is on {wave} in gold and on {other} \
                 in impl",
                inst.display()
            ),
        ));
    }
    made
}

/// A clock pin of a cell that a made clock is at in one of the designs.
struct MadePin {
    key: (HierPath, String),
    /// The clocks of gold and impl, by position among the made ones, when they share their edges.
    both: Option<(usize, usize)>,
}

impl MadePin {
    /// The number of bits that [`clock_pins`] gives for it.
    fn count(&self, rules: Rules) -> u64 {
        if self.both.is_none() || made::has(&rules, made::Fault::NoValue) {
            1
        } else {
            2
        }
    }
}

/// What a cell on made clocks rests on beside its input pins: that the clocks of the two designs have one value, as for the
/// registers on them, and that gold defines it. When they are no pair, gold has 1 and impl 0, which no proof can
/// have, so nothing that reads the cell is proved.
fn clock_pins(
    of: &[MadePin],
    inverted: &[Vec<bool>; 2],
    values: [&[XLit]; 2],
    rules: Rules,
) -> [Vec<CellPin>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    for MadePin { key, both } in of {
        let bits = match both {
            None => vec![(
                "clock",
                [XLit::defined(Lit::TRUE), XLit::defined(Lit::FALSE)],
            )],
            Some((g, i)) => {
                let value = |side: usize, k: usize| {
                    let x = values[side][k];
                    let v = if inverted[side][k] { !x.v } else { x.v };
                    XLit { v, ..x }
                };
                let x = XLit::defined(values[0][*g].x);
                vec![
                    ("clock value", [value(0, *g), value(1, *i)]),
                    ("clock defined", [x, XLit::defined(Lit::FALSE)]),
                ]
            }
        };
        let is_asked =
            |b: &(&str, _)| b.0 != "clock value" || !made::has(&rules, made::Fault::NoValue);
        for (what, bits) in bits.into_iter().filter(is_asked) {
            for (out, bit) in out.iter_mut().zip(bits) {
                out.push(CellPin {
                    inst: key.0.display(),
                    key: key.0.clone(),
                    port: format!("{} {what}", key.1),
                    dir: Dir::In,
                    bits: vec![bit],
                    edge: None,
                    made_edge: None,
                    is_made: true,
                });
            }
        }
    }
    out
}

/// `EQV0367` for each bit of an output port of both designs that is a clock in one of them and not the same
/// one in the other. The enable of a gated clock is the value that is compared.
fn check_port_clocks(gold: &ClockNets, imp: &ClockNets, diags: &mut Vec<Diagnostic>) {
    let (ours, theirs) = (gold.port_clocks(), imp.port_clocks());
    let text = |w: Option<&Wave>| w.map_or_else(|| "no clock".to_owned(), ToString::to_string);
    let bits: BTreeSet<&(String, u32)> = ours.keys().chain(theirs.keys()).collect();
    for at in bits
        .into_iter()
        .filter(|at| gold.has_output(&at.0) && imp.has_output(&at.0))
    {
        let (a, b) = (ours.get(at), theirs.get(at));
        if !matches!((a, b), (Some(a), Some(b)) if a.fits(b)) {
            diags.push(Diagnostic::new(
                EQV0367,
                format!(
                    "bit {} of the output port `{}` is {} in gold and {} in impl",
                    at.1,
                    at.0,
                    text(a),
                    text(b)
                ),
            ));
        }
    }
}

/// Makes the inputs of the events. In a graph from reset the edges of a port with both of them
/// alternate: the level of the port decides which one can happen.
///
/// With made clocks (`later`) an edge of a port waits for theirs, so `on` is the input itself until
/// [`made::derive`] puts the edge in its place.
fn make_ticks(
    b: &mut AigBuilder,
    events: &[ClockEvent],
    (one_step, later): (bool, bool),
) -> Vec<Tick> {
    let mut out: Vec<Tick> = Vec::new();
    for e in events {
        let input = b.input(e.to_string());
        out.push(Tick {
            event: e.clone(),
            input,
            on: input,
            level: None,
        });
    }
    for k in (1..out.len()).filter(|_| !one_step) {
        // The rising edge comes right before the falling one.
        if out[k - 1].event.port != out[k].event.port {
            continue;
        }
        let id = b.latch(format!("level {}", out[k].event.port), Init::Free);
        let level = b.latch_lit(id);
        let [rises, falls] = if later {
            [out[k - 1].input, out[k].input]
        } else {
            let rises = b.and(out[k - 1].input, !level);
            [rises, b.and(out[k].input, level)]
        };
        let stays = b.and(level, !falls);
        let next = !b.and(!rises, !stays);
        b.set_next(id, next);
        for (t, on) in [(k - 1, rises), (k, falls)] {
            out[t].on = on;
            out[t].level = Some(level);
        }
    }
    debug_assert!(
        events
            .windows(2)
            .all(|w| w[0].port != w[1].port || w[0].edge == Edge::Pos)
    );
    out
}

/// The level of a clock port that something reads as data.
#[derive(Clone, Debug)]
pub(crate) struct LevelOf {
    pub(crate) port: String,
    /// What gold and impl read. In a graph of one step one free input.
    pub(crate) read: [Lit; 2],
    /// For the rising and the falling edge of the port whether the latches that open there still follow their enables, for each side;
    /// `None` where nothing reads the clock of such a gate.
    pub(crate) opens: [Option<[Lit; 2]>; 2],
    /// In a graph from reset whether the level changes in the step, and the inputs that choose which of its two values
    /// each side reads in such a step.
    changes: Lit,
    pub(crate) choices: Vec<Lit>,
}

/// Makes the levels of the clocks that something reads. In a graph from reset each side reads the level of the
/// port, and in a step with an edge of the port the one before or the one after it, by an input of its own
/// (the race of IEEE 1800-2023 4.8). A latch that opens at this edge still follows its enable for a reader that gets the
/// level after it, and for no other one.
fn make_levels(
    b: &mut AigBuilder,
    nets: [&ClockNets; 2],
    ticks: &[Tick],
    one_step: bool,
) -> Result<Vec<LevelOf>, Vec<Diagnostic>> {
    let ports: BTreeSet<String> = nets.iter().flat_map(|n| n.level_ports()).collect();
    let edges: BTreeSet<(String, bool)> = nets.iter().flat_map(|n| n.open_edges(false)).collect();
    let mut out = Vec::new();
    for port in ports {
        if one_step {
            let l = b.input(level_name(&port));
            let opens = [false, true].map(|falls| {
                let at = edges.get(&(port.clone(), falls))?;
                Some([b.input(open_name(at)); 2])
            });
            out.push(LevelOf {
                port,
                read: [l, l],
                opens,
                changes: Lit::FALSE,
                choices: Vec::new(),
            });
            continue;
        }
        let mut of = ticks.iter().filter(|t| t.event.port == port);
        let (Some(rise), Some(fall)) = (of.next(), of.next()) else {
            return Err(internal_msg(format!("the clock `{port}` has no level")));
        };
        let Some(level) = rise.level else {
            return Err(internal_msg(format!("the clock `{port}` has no level")));
        };
        let (rise, fall) = (rise.on, fall.on);
        let mut g = G::new(b);
        let changes = g.or(rise, fall);
        let mut choices = Vec::new();
        let mut opens = [Vec::new(), Vec::new()];
        let read = ["gold", "impl"].map(|side| {
            let late = g.aig.input(format!("late {port} {side}"));
            choices.push(late);
            for (of, on) in opens.iter_mut().zip([rise, fall]) {
                of.push(g.and(late, on));
            }
            let flips = g.and(late, changes);
            g.xor(level, flips)
        });
        out.push(LevelOf {
            opens: [false, true].map(|falls| {
                let is_read = edges.contains(&(port.clone(), falls));
                let [gold, imp] = opens[usize::from(falls)][..] else {
                    return None;
                };
                is_read.then_some([gold, imp])
            }),
            port,
            read,
            changes,
            choices,
        });
    }
    Ok(out)
}

/// The clock nets of both designs, or the diagnostics of both.
fn both_nets(
    gold: &Model,
    imp: &Model,
    spec: &MiterSpec,
    rules: Rules,
    left: &LeftOut,
) -> Result<(ClockNets, ClockNets), Vec<Diagnostic>> {
    let clock = (&spec.clock, spec.constants.as_slice());
    let (gn, inn) = (
        clock_nets_of(gold, clock, &rules, (Side::Gold, true), left),
        clock_nets_of(imp, clock, &rules, (Side::Impl, true), left),
    );
    let (gn, inn) = match (gn, inn) {
        (Ok(g), Ok(i)) => (g, i),
        (g, i) => {
            let mut d = Vec::new();
            d.extend(tag("gold", g.err().unwrap_or_default()));
            d.extend(tag("impl", i.err().unwrap_or_default()));
            return Err(d);
        }
    };
    Ok((gn, inn))
}

/// The latch that is 1 in step 0 only.
fn first_step(b: &mut AigBuilder) -> Lit {
    let id = b.latch("first", Init::One);
    b.set_next(id, Lit::FALSE);
    b.latch_lit(id)
}

/// Pairs the ports and the cells of the two models and checks the resets. Gives the clock pins of
/// [`check_cell_clocks`] too.
fn pair_all(
    [gold, imp]: [&Model; 2],
    nets: [&ClockNets; 2],
    ins: &[BTreeMap<String, TopPort>; 2],
    clock: &BTreeSet<String>,
    admit: &Admit<'_>,
    spec: &MiterSpec,
) -> Result<(Paired, Vec<MadePin>), Vec<Diagnostic>> {
    let mut ports = Vec::new();
    let paired = pair_ports(ins, gold, imp, clock, admit, &mut ports);
    {
        let outs = [ports_by_name(gold, Dir::Out), ports_by_name(imp, Dir::Out)];
        check_admitted(
            spec,
            [&ins[0], &ins[1]],
            [&outs[0], &outs[1]],
            clock,
            &mut ports,
        );
    }
    let mut cells = Vec::new();
    let insts = nets.map(ClockNets::cell_instances);
    let pins = nets.map(ClockNets::cell_pins);
    let alone = pair_cells(pins, [&insts[0], &insts[1]], &mut cells);
    let on_made = check_cell_clocks(nets[0], nets[1], &mut cells);
    check_port_clocks(nets[0], nets[1], &mut ports);
    let mut resets = Vec::new();
    check_resets(
        spec,
        [("gold", &ins[0]), ("impl", &ins[1])],
        clock,
        &mut resets,
    );
    let mut diags = diags_cap(ports, "ports");
    diags.extend(diags_cap(cells, "cell pins"));
    diags.extend(diags_cap(unmodelled([gold, imp], &alone), "cells"));
    diags.extend(diags_cap(resets, "resets"));
    if !diags.is_empty() {
        return Err(diags);
    }
    Ok((paired, on_made))
}

/// Pairs the ports, the cells and the resets of the two models and encodes both. With `one_step`
/// (the gold register bits that read as x, [`Shared::one_step`]) the graph is one step from any state: the resets are plain inputs
/// and there is no step counter. With `ports_only` the bits of the inner signals are not kept
/// ([`Shared::ports_only`]).
pub(crate) fn sides<'a>(
    gold: &Model,
    imp: &Model,
    spec: &'a MiterSpec,
    rules: Rules,
    (one_step, ports_only): (Option<&BTreeSet<RegBitRef>>, bool),
) -> Result<Sides<'a>, Vec<Diagnostic>> {
    let mut shared = match one_step {
        Some(stuck) => Shared::one_step(stuck.iter().map(|b| (b.reg, b.bit)).collect()),
        None => Shared::new(),
    };
    if ports_only {
        shared = shared.ports_only();
    }
    let one_step = one_step.is_some();
    let rules = &rules;
    let left = LeftOut::of(gold, imp);
    let (mut gn, mut inn) = both_nets(gold, imp, spec, *rules, &left)?;
    let (clock_pairs, classes) = pair_clocks([&mut gn, &mut inn], spec, *rules);
    let (events, free) = ClockNets::settle(&mut gn, &mut inn, !one_step);
    let clock: BTreeSet<String> = spec.clock.ports().into_iter().map(|p| p.port).collect();
    let clock = &clock;
    let gold_reg_origins = gn.reg_origins();
    let (cell_input_bits, gold_registers) = gn.census();
    let ins = [ports_by_name(gold, Dir::In), ports_by_name(imp, Dir::In)];
    let admit = Admit::new(spec);
    let (paired, on_made) = pair_all([gold, imp], [&gn, &inn], &ins, clock, &admit, spec)?;
    let cell_input_bits = cell_input_bits + claims_of_made(&classes, &on_made, *rules);
    let inverted = [&gn, &inn].map(|n| n.made.iter().map(|m| m.inverted).collect::<Vec<_>>());
    let later = !one_step && makes_own_edges([&mut gn, &mut inn], *rules);

    let mut b = AigBuilder::new();
    let how = (one_step, later);
    let moments = Moments::new(&mut b, [&gn, &inn], spec, (&events, &free), how)?;
    let (first, phase) = (moments.first, moments.phase);
    shared.set_ticks(moments.ticks.iter().map(|t| t.on).collect());
    let mut inputs = Inputs {
        shared: &mut shared,
        admit: &admit,
        free: one_step,
        phase,
    };
    let reset_inputs = inputs.of_gold(&mut b, gold, &paired, spec)?;
    let free_impl = inputs.of_impl(&mut b, imp, &paired)?;

    let tagged = |side: &'static str| move |d: Vec<Diagnostic>| tag(side, d).collect::<Vec<_>>();
    let (gold_starts, imp_starts) = start_maps(&spec.start_pairs)?;
    let pairs = first.filter(|_| !spec.start_pairs.is_empty());
    if let Some(f) = pairs {
        shared.set_starts(f, gold_starts.clone());
    }
    moments.give(&mut shared, 0);
    let gold_inputs = b.num_inputs();
    let mut ge = one_clock_shared(gold, &gn, Encoding::Dual, rules, &mut b, &mut shared)
        .map_err(tagged("gold"))?;
    let gold_inputs = gold_inputs..b.num_inputs();
    let gold_end = b.num_vars();
    check_starts_used(&shared, pairs, gold_starts.len(), "gold")?;
    if let Some(f) = pairs {
        shared.set_starts(f, imp_starts.clone());
    }
    moments.give(&mut shared, 1);
    let mut ie = one_clock_shared(imp, &inn, Encoding::Two, rules, &mut b, &mut shared)
        .map_err(tagged("impl"))?;
    check_starts_used(&shared, pairs, imp_starts.len(), "impl")?;
    let start_inputs = shared
        .start_inputs()
        .iter()
        .map(|(&(reg, bit), &l)| (RegBitRef { reg, bit }, l))
        .collect();
    let on_cells = clock_pins(&on_made, &inverted, [&ge.made, &ie.made], *rules);
    let own = moments.shared(one_step);
    add_made([&mut ge, &mut ie], (&classes, &own), on_cells, rules)?;
    let mut sides = Sides {
        b,
        run: None,
        on_made: [gn.on_made(), inn.on_made()],
        made: [gn.made.clone(), inn.made.clone()],
        classes,
        clock_pairs,
        first,
        phase,
        paired,
        admit,
        ins,
        ge,
        ie,
        shared,
        gold_inputs,
        gold_end,
        gold_reg_origins,
        cell_input_bits,
        gold_registers,
        reset_inputs,
        free_impl,
        start_inputs,
        ticks: moments.ticks,
        levels: moments.levels,
        clocks: Clocks::new(&spec.clock, events),
        reg_events: [gn.reg_events(), inn.reg_events()],
        left_out: left.cells(),
    };
    if later {
        let on = [&gn, &inn].map(ClockNets::made_of_regs);
        let of = (&on, moments.phase_vars);
        run_made(&mut sides, &moments.stubs, of, ports_only, *rules)?;
    }
    Ok(sides)
}

/// Pairs the made clocks of the two designs and names them.
fn pair_clocks(
    [gn, inn]: [&mut ClockNets; 2],
    spec: &MiterSpec,
    rules: Rules,
) -> (Vec<ClockPair>, Vec<made::Class>) {
    let pairs = match &spec.clock_pairs {
        Some(p) => p.clone(),
        None => made::by_name(&gn.made, &inn.made),
    };
    let mut classes = made::classes([gn, inn], &pairs, &rules);
    made::label([gn, inn], &mut classes, &rules);
    (pairs, classes)
}

/// The number of bits that are compared about made clocks.
fn claims_of_made(classes: &[made::Class], pins: &[MadePin], rules: Rules) -> u64 {
    let of_pins = pins.iter().map(|p| p.count(rules));
    made::count(classes, &rules) + of_pins.sum::<u64>()
}

/// Names the made clocks for a graph from reset, in which each side makes its own edges. Whether there is one.
fn makes_own_edges([gn, inn]: [&mut ClockNets; 2], rules: Rules) -> bool {
    let is_some = !gn.made.is_empty() || !inn.made.is_empty();
    if is_some {
        made::label([gn, inn], &mut [], &rules);
    }
    is_some
}

/// What is in the graph before the two designs: the reset phase, and what says when each clock has its edges.
struct Moments {
    /// See [`Sides`].
    first: Option<Lit>,
    phase: Option<Lit>,
    /// The variables of the latches that count the reset phase.
    phase_vars: std::ops::Range<u32>,
    ticks: Vec<Tick>,
    levels: Vec<LevelOf>,
    /// The inputs that stand for the made clocks in a graph from reset.
    stubs: [Vec<made::Stub>; 2],
    /// For each side the edges of its made clocks, and what says whether the latches that open there still follow.
    made: [MadeEdges; 2],
    made_opens: [MadeEdges; 2],
}

impl Moments {
    /// `free` are the events that a step can have any of. With `later` the made clocks get their edges when both sides are
    /// encoded.
    fn new(
        b: &mut AigBuilder,
        nets: [&ClockNets; 2],
        spec: &MiterSpec,
        (events, free): (&[ClockEvent], &[ClockEvent]),
        (one_step, later): (bool, bool),
    ) -> Result<Moments, Vec<Diagnostic>> {
        let has_clock = !spec.clock.ports().is_empty();
        let first = (has_clock && !one_step).then(|| first_step(b));
        // The graph of one step gets the edge of a single clock at its end.
        let is_last = one_step && events.len() == 1;
        let free = if is_last { &[] } else { free };
        let ticks = make_ticks(b, free, (one_step, later));
        // An edge that only changes a level is not one that the phase waits for.
        let counted = ticks.iter().filter(|t| events.contains(&t.event));
        let before = b.num_vars();
        let phase = first.map(|f| match ticks[..] {
            [] => reset_phase(b, f, spec.reset_steps),
            _ => phase_of_ticks(b, &counted.collect::<Vec<_>>(), spec.reset_steps),
        });
        let phase_vars = before + 1..b.num_vars() + 1;
        let levels = make_levels(b, nets, &ticks, one_step)?;
        let stubs = if later {
            made::stubs(b, nets)
        } else {
            [Vec::new(), Vec::new()]
        };
        let made = made_inputs(b, nets, later.then_some(&stubs));
        Ok(Moments {
            // From reset, what gates leave of a made clock follows the enable at the edge that opens them.
            made_opens: if one_step {
                made_opens(b, nets)
            } else {
                made.clone()
            },
            first,
            phase,
            phase_vars,
            ticks,
            levels,
            stubs,
            made,
        })
    }

    /// In a graph of one step the inputs that are the edges of the made clocks, and those that say whether a latch still
    /// follows. Both sides have the same ones for a class, and a clock of one design alone has its own.
    fn shared(&self, one_step: bool) -> [MadeEdges; 2] {
        [&self.made, &self.made_opens].map(|of| {
            let all = of.iter().flatten().filter(|_| one_step);
            all.map(|(k, l)| (k.clone(), *l)).collect()
        })
    }

    /// Gives the side that is encoded next the levels of the ports and the edges of its made clocks.
    fn give(&self, shared: &mut Shared, side: usize) {
        let of = { self.levels.iter() }.map(|l| (l.port.clone(), l.read[side]));
        let opens = self.levels.iter().flat_map(|l| {
            let of = [false, true].into_iter().zip(l.opens);
            of.filter_map(move |(falls, w)| Some(((l.port.clone(), falls), w?[side])))
        });
        let own = self.made_opens[side].iter().map(|(k, l)| (k.clone(), *l));
        shared.set_levels(of.collect(), opens.chain(own).collect());
        shared.set_made(self.made[side].clone());
    }
}

/// Adds what is compared about the made clocks of `classes` with the inputs `own` that are their edges, and the claims of the
/// cells on made clocks.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "as in the module of the made clocks"
)]
fn add_made(
    [ge, ie]: [&mut Encoded; 2],
    (classes, own): (&[made::Class], &[MadeEdges; 2]),
    on_cells: [Vec<CellPin>; 2],
    rules: &Rules,
) -> Result<(), Vec<Diagnostic>> {
    let pins = made::pins(classes, (ge, ie), own, rules)?;
    let cells: BTreeSet<&HierPath> = ge.cells.iter().map(|c| &c.key).collect();
    if pins[0].iter().any(|p| cells.contains(&p.key)) {
        let text = "a cell has the name of a made clock";
        return Err(internal_msg(text.to_owned()));
    }
    for (e, (pins, cells)) in [ge, ie].into_iter().zip(pins.into_iter().zip(on_cells)) {
        e.cells.extend(pins.into_iter().chain(cells));
    }
    Ok(())
}

/// For each side and each edge of its made clocks the literal: with `stubs` its own, else an input for each edge of a
/// label, which both sides share.
type MadeEdges = BTreeMap<(String, bool), Lit>;

fn made_inputs(
    b: &mut AigBuilder,
    nets: [&ClockNets; 2],
    stubs: Option<&[Vec<made::Stub>; 2]>,
) -> [MadeEdges; 2] {
    let mut all = MadeEdges::new();
    let mut out = [MadeEdges::new(), MadeEdges::new()];
    for (side, n) in nets.into_iter().enumerate() {
        for (k, m) in n.made.iter().enumerate() {
            for falls in [false, true] {
                let at = (m.label.clone(), falls);
                let edge = if falls { "negedge" } else { "posedge" };
                let l = match stubs {
                    Some(s) => s[side][k].edges[usize::from(falls)],
                    None => *{ all.entry(at.clone()) }
                        .or_insert_with(|| b.input(format!("{edge} {}", m.label))),
                };
                out[side].insert(at, l);
            }
        }
    }
    out
}

/// In a graph of one step for each side and each edge of a made clock at which gates open, whose clock something reads,
/// the input that says whether their latches still follow the enables. Both sides share it.
fn made_opens(b: &mut AigBuilder, nets: [&ClockNets; 2]) -> [MadeEdges; 2] {
    let mut all = MadeEdges::new();
    nets.map(|n| {
        let edges = n.open_edges(true).into_iter();
        edges
            .map(|at| {
                let l = *{ all.entry(at.clone()) }.or_insert_with(|| b.input(open_name(&at)));
                (at, l)
            })
            .collect()
    })
}

/// Puts the edges of the made clocks into a graph from reset.
fn run_made(
    s: &mut Sides<'_>,
    stubs: &[Vec<made::Stub>; 2],
    (on, phase): (&[Vec<Option<usize>>; 2], std::ops::Range<u32>),
    gold_only: bool,
    rules: Rules,
) -> Result<(), Vec<Diagnostic>> {
    let b = std::mem::take(&mut s.b);
    let first = s
        .first
        .ok_or_else(|| internal_msg("a made clock without a clock".to_owned()))?;
    let mut clocks = BTreeMap::new();
    let mut resets = BTreeMap::new();
    for (side, (e, on)) in [&s.ge, &s.ie].into_iter().zip(on).enumerate() {
        for (bits, on) in e.regs.iter().zip(on) {
            for r in bits {
                for id in [Some(r.value), r.x].into_iter().flatten() {
                    let v = b.latch_lit(id).var();
                    clocks.insert(v, on.map(|k| (side, k)));
                    resets.insert(v, r.reset);
                }
            }
        }
    }
    let plan = made::Plan {
        stubs,
        names: [0, 1].map(|k| s.made[k].iter().map(|m| m.label.clone()).collect()),
        values: [&s.ge.made, &s.ie.made],
        on: clocks,
        resets,
        ticks: &s.ticks,
        late: { s.levels.iter() }
            .flat_map(|l| l.choices.iter().copied())
            .collect(),
        first,
        phase: phase.chain([first.var()]).collect(),
        gold_only,
        rules: &rules,
    };
    let (b, moved, run) = made::derive(b, &plan)?;
    moved.sides(s);
    (s.b, s.run) = (b, Some(run));
    Ok(())
}

/// Builds the miter and the cover model.
///
/// # Errors
///
/// The diagnostics of the clock trace and of the encoder for either side (their messages start
/// with `gold:` or `impl:`), `EQV0319` among them for a clock port that is missing or not one
/// bit; `EQV0323` for a top port or a cell pin that is on one side only, `EQV0324` for a width
/// that differs, `EQV0325` for a cell instance without a partner, `EQV0327` for paired
/// instances of different cells, `EQV0328` for an instance name bound twice on one side,
/// `EQV0326` for a reset port that is not a one-bit input, `EQV0329` for resets without a
/// clock, `EQV0330` for a reset that names the clock and `EQV0331` for a reset named twice.
/// `EQV0320` for a broken invariant of the encoding (a missing value, a bit count that differs
/// after pairing, an input bound twice).
///
/// # Panics
///
/// Never on a valid model; an index of a paired port is checked by the pairing.
pub fn build(
    gold: &Model,
    imp: &Model,
    spec: &MiterSpec,
    rules: &Rules,
) -> Result<Miter, Vec<Diagnostic>> {
    let mut sides = sides(gold, imp, spec, *rules, (None, false))?;
    let names = sides.names();
    let impl_inputs = sides.inputs_of_impl();
    let outputs = sides.outputs(gold, imp)?;
    let mut b = std::mem::take(&mut sides.b);
    let first = sides.first;
    let mut reg_bits = BTreeMap::new();
    for (side, e) in [(Side::Gold, &sides.ge), (Side::Impl, &sides.ie)] {
        for (ri, bits) in e.regs.iter().enumerate() {
            for (k, bit) in bits.iter().enumerate() {
                let r = RegBitRef {
                    reg: u32::try_from(ri).unwrap_or(u32::MAX),
                    bit: u32::try_from(k).unwrap_or(u32::MAX),
                };
                reg_bits.insert(b.latch_lit(bit.value), (side, r));
            }
        }
    }

    let mut props = Props::default();
    props.add_all(&sides, &mut b, outputs)?;
    let Props {
        model_bads,
        cover_bads,
        outputs,
    } = props;

    let rails = rail_map(&mut b, &sides.ge);
    let mut cover = b.clone();
    for (n, l) in model_bads {
        b.bad(n, l);
    }
    for (n, l) in cover_bads {
        cover.bad(n, l);
    }
    let model = b.finish().map_err(|e| internal(&e))?;
    let gold_frees = model
        .inputs()
        .enumerate()
        .filter(|(k, (name, _))| sides.gold_inputs.contains(k) && name.starts_with("free"))
        .map(|(_, (_, var))| Lit::new(var, false))
        .collect();
    let starts: BTreeSet<u32> = sides.start_inputs.values().map(|l| l.var()).collect();
    let impl_frees = { model.inputs().skip(impl_inputs.start) }
        .take(impl_inputs.len())
        .filter(|(_, var)| !starts.contains(var))
        .map(|(_, var)| Lit::new(var, false))
        .collect();
    let cover = cover.finish().map_err(|e| internal(&e))?;
    if !sides.free_impl.is_empty() {
        sides.check_free_impl(&read_by_bads(&model))?;
    }
    let held = sides.held();
    Ok(Miter {
        ticks: sides.ticks,
        model,
        cover,
        first,
        outputs,
        names,
        rails,
        reg_bits,
        start_inputs: sides.start_inputs,
        gold_frees,
        races: { sides.levels.iter() }
            .flat_map(|l| l.choices.iter().copied())
            .chain(sides.run.iter().flat_map(|r| r.choices.iter().copied()))
            .collect(),
        wrong: sides.run.as_ref().map(|r| r.wrong),
        idle: sides.made.iter().map(Vec::len).max().unwrap_or(0),
        made_edges: sides.run.map_or_else(Vec::new, |r| r.edges),
        impl_frees,
        gold_reg_origins: sides.gold_reg_origins,
        held,
        reset_inputs: sides
            .reset_inputs
            .into_iter()
            .map(|(n, high, _)| (n, high))
            .collect(),
    })
}

/// The cover model alone: the graph of [`Miter::cover`], for a caller that needs no miter.
#[derive(Clone, Debug)]
pub struct Cover {
    /// Both designs from reset, with the targets of [`Miter::cover`] in the same order.
    pub aig: Aig,
    /// The literal that is 1 in step 0 only; `None` without a clock.
    pub first: Option<Lit>,
    /// The value latches of the register bits of gold without an initial value, which start at any
    /// value.
    pub free_starts: BTreeMap<RegBitRef, Lit>,
    /// As [`Miter::reset_inputs`].
    pub reset_inputs: Vec<(String, bool)>,
    /// For each clock port whose level something reads the literal that is 1 in a step in which the level changes. No
    /// output bit is compared in such a step.
    pub changes: Vec<Lit>,
}

/// Builds the cover model of `gold` and `imp`.
///
/// # Errors
/// As [`build`].
pub fn cover(
    gold: &Model,
    imp: &Model,
    spec: &MiterSpec,
    rules: &Rules,
) -> Result<Cover, Vec<Diagnostic>> {
    let mut sides = sides(gold, imp, spec, *rules, (None, true))?;
    let outputs = sides.outputs(gold, imp)?;
    let mut b = std::mem::take(&mut sides.b);
    let mut props = Props::default();
    props.add_all(&sides, &mut b, outputs)?;
    let mut free_starts = BTreeMap::new();
    for ((bits, (_, has_init)), reg) in sides.ge.regs.iter().zip(&sides.gold_registers).zip(0..) {
        for (r, bit) in bits.iter().zip(0..).filter(|_| !has_init) {
            free_starts.insert(RegBitRef { reg, bit }, b.latch_lit(r.value));
        }
    }
    for (n, l) in props.cover_bads {
        b.bad(n, l);
    }
    Ok(Cover {
        first: sides.first,
        free_starts,
        reset_inputs: (sides.reset_inputs.into_iter())
            .map(|(n, high, _)| (n, high))
            .collect(),
        changes: sides.levels.iter().map(|l| l.changes).collect(),
        aig: b.finish().map_err(|e| internal(&e))?,
    })
}

/// `!marker & lit`, or `lit` without a marker.
fn after(g: &mut G<'_>, marker: Option<Lit>, lit: Lit) -> Lit {
    match marker {
        Some(m) => g.and(!m, lit),
        None => lit,
    }
}

/// The literal that is 1 exactly in steps `0..steps` (rule "reset phase"): `first` and
/// `steps - 1` more latches, each starting at 0 and taking the one before, joined by or. With 0
/// steps it is constant 0.
fn reset_phase(b: &mut AigBuilder, first: Lit, steps: u32) -> Lit {
    if steps == 0 {
        return Lit::FALSE;
    }
    let mut prev = first;
    let mut phase = first;
    for k in 1..steps {
        let id = b.latch(format!("reset_phase{k}"), Init::Zero);
        b.set_next(id, prev);
        prev = b.latch_lit(id);
        phase = !b.and(!phase, !prev);
    }
    phase
}

/// The literal that is 1 until each event of `ticks` happened `steps` times: for each event a row of
/// latches, the `k`-th one set when it happened `k` times.
fn phase_of_ticks(b: &mut AigBuilder, ticks: &[&Tick], steps: u32) -> Lit {
    let mut phase = Lit::FALSE;
    for t in ticks {
        let mut before = Lit::TRUE;
        for k in 1..=steps {
            let id = b.latch(format!("count {} {k}", t.event), Init::Zero);
            let done = b.latch_lit(id);
            let now = b.and(before, t.on);
            let next = !b.and(!done, !now);
            b.set_next(id, next);
            before = done;
        }
        phase = !b.and(!phase, before);
    }
    phase
}

/// The paired bits of each side: gold (register, bit) to the impl bit and the polarity, and
/// each impl bit to itself. `EQV0339` for a gold bit in two pairs.
#[allow(clippy::type_complexity, reason = "two maps of the same shape")]
fn start_maps(
    pairs: &[StartPair],
) -> Result<
    (
        BTreeMap<(u32, u32), ((u32, u32), bool)>,
        BTreeMap<(u32, u32), ((u32, u32), bool)>,
    ),
    Vec<Diagnostic>,
> {
    let mut gold = BTreeMap::new();
    let mut imp = BTreeMap::new();
    for p in pairs {
        let g = (p.gold.reg, p.gold.bit);
        let i = (p.imp.reg, p.imp.bit);
        if gold.insert(g, (i, p.inverted)).is_some() {
            return Err(vec![Diagnostic::new(
                EQV0339,
                format!(
                    "gold register {} bit {} is in more than one start pair",
                    g.0, g.1
                ),
            )]);
        }
        imp.insert(i, (i, false));
    }
    Ok((gold, imp))
}

/// `EQV0340` when the encoding of a side met fewer paired bits than it was given: a pair names
/// a bit the design does not have.
fn check_starts_used(
    shared: &Shared,
    pairs: Option<Lit>,
    want: usize,
    side: &str,
) -> Result<(), Vec<Diagnostic>> {
    if pairs.is_none() || shared.starts_used() == want {
        return Ok(());
    }
    Err(vec![Diagnostic::new(
        EQV0340,
        format!(
            "{side}: {} of the {want} paired register bits are not in the design",
            want - shared.starts_used().min(want)
        ),
    )])
}

pub(crate) fn internal(e: &craft_model_aig::AigError) -> Vec<Diagnostic> {
    internal_msg(format!("the miter is not a valid graph: {e}"))
}

pub(crate) fn internal_msg(message: String) -> Vec<Diagnostic> {
    vec![Diagnostic::new(EQV0320, message)]
}

/// The value `gold` in the steps with `on`, and x, so not compared, in the others. Without a condition it is
/// `gold`.
fn read_at(g: &mut G<'_>, gold: XLit, on: Option<Lit>) -> XLit {
    let Some(on) = on else { return gold };
    let known = g.and(on, !gold.x);
    XLit { x: !known, ..gold }
}

/// The properties of the miter: for each output bit and each cell input bit a bad of
/// `model.aig` and a target of `cover.aig`, and what each stands for.
#[derive(Default)]
struct Props {
    model_bads: Vec<(String, Lit)>,
    cover_bads: Vec<(String, Lit)>,
    outputs: Vec<OutputBitRef>,
}

impl Props {
    /// Adds the properties of the output bits and of the cell input bits.
    fn add_all(
        &mut self,
        sides: &Sides<'_>,
        b: &mut AigBuilder,
        outputs: Vec<OutputRow>,
    ) -> Result<(), Vec<Diagnostic>> {
        let (first, phase) = (sides.first, sides.phase);
        // The enable of a clock is read at one event, so it is compared in the steps with it.
        let tick_of = |edge: Option<u32>| sides.ticks.get(edge? as usize);
        let mut g = G::new(b);
        // A level that changes in the step has two values, so nothing is compared there. The enable of a clock is read
        // at an edge of its port, and it does not depend on the level of that port.
        let on = |g: &mut G<'_>, edge: Option<u32>| {
            let tick = tick_of(edge);
            let port = tick.map(|t| t.event.port.as_str());
            let others = sides
                .levels
                .iter()
                .filter(|l| Some(l.port.as_str()) != port);
            let mut at = tick.map(|t| t.on);
            for l in others {
                at = Some(at.map_or(!l.changes, |a| g.and(a, !l.changes)));
            }
            // Between the edges of made clocks nothing is settled.
            if let Some(run) = &sides.run {
                at = Some(at.map_or(run.quiet, |a| g.and(a, run.quiet)));
            }
            at
        };
        for row in outputs {
            let (name, label, ix) = (row.port, row.label, row.imp);
            let at = on(&mut g, row.edge);
            let gx = read_at(&mut g, row.gold, at);
            match row.drives {
                None => self.add(&mut g, first, phase, BadKind::Output, gx, ix, &name, label),
                Some((gd, id)) => {
                    let gd = read_at(&mut g, gd, at);
                    self.add_tristate(&mut g, first, phase, (gx, gd), (ix, id), &name, label);
                }
            }
        }
        for p in cell_input_bits(&sides.ge.cells, &sides.ie.cells)? {
            if p.kind == BadKind::MadeClock {
                let defined = after(&mut g, first, Lit::TRUE);
                self.model_bads.push((p.bit.clone(), Lit::FALSE));
                self.cover_bads.push((p.bit.clone(), defined));
                self.outputs.push(OutputBitRef {
                    kind: p.kind,
                    port: p.base,
                    bit: p.bit,
                });
                continue;
            }
            // No reset phase mask: the shared cell outputs are sound only while the cell inputs agree
            // in every step (see the module description).
            let mut at = on(&mut g, p.edge);
            // The enable of a made clock counts when both clocks have the edge that opens their gates.
            if let (Some(run), Some(edge)) = (&sides.run, p.made_edge) {
                at = Some(g.and(edge, run.alive));
            }
            let a = read_at(&mut g, p.gold, at);
            self.add(&mut g, first, None, p.kind, a, p.imp, &p.base, p.bit);
        }
        Ok(())
    }

    /// Adds the two properties of an output bit that either side can leave undriven. The enable
    /// bad `port[i].en` says gold's drive is known and differs from impl's enable; the value bad
    /// `port[i]` says gold drives a defined value and impl's differs. The targets of the cover
    /// model are the same conditions at a step after step 0 with the value or the enable
    /// replaced by its defined case: the drive is known, and the value is driven and defined.
    #[allow(
        clippy::too_many_arguments,
        reason = "the two step markers and the bit"
    )]
    fn add_tristate(
        &mut self,
        g: &mut G<'_>,
        first: Option<Lit>,
        phase: Option<Lit>,
        gold: (XLit, XLit),
        imp: (XLit, XLit),
        port: &str,
        label: String,
    ) {
        let ((gv, gd), (iv, id)) = (gold, imp);
        // Enable: gold's drive is known and the sides differ.
        let en_label = format!("{label}.en");
        let diff = g.xor(gd.v, id.v);
        let en_bad = g.and(!gd.x, diff);
        let en_bad = after(g, phase, en_bad);
        self.model_bads.push((en_label.clone(), en_bad));
        let known = after(g, first, !gd.x);
        let known = after(g, phase, known);
        self.cover_bads.push((en_label.clone(), known));
        self.outputs.push(OutputBitRef {
            kind: BadKind::TristateEnable,
            port: port.to_owned(),
            bit: en_label,
        });
        // Value: gold drives a defined value and the sides differ. `gd.v` implies `!gd.x`.
        let vdiff = g.xor(gv.v, iv.v);
        let vbad = {
            let t = g.and(gd.v, !gv.x);
            g.and(t, vdiff)
        };
        let vbad = after(g, phase, vbad);
        self.model_bads.push((label.clone(), vbad));
        let defined = {
            let t = g.and(gd.v, !gv.x);
            let t = after(g, first, t);
            after(g, phase, t)
        };
        self.cover_bads.push((label.clone(), defined));
        self.outputs.push(OutputBitRef {
            kind: BadKind::Output,
            port: port.to_owned(),
            bit: label,
        });
    }

    /// Adds the bad `!phase & !gx & (gv != iv)` and the target `!phase & !first & !gx` of one
    /// bit. A cell input bit passes `None` as `phase`: it is compared in every step.
    #[allow(
        clippy::too_many_arguments,
        reason = "the two step markers and the bit"
    )]
    fn add(
        &mut self,
        g: &mut G<'_>,
        first: Option<Lit>,
        phase: Option<Lit>,
        kind: BadKind,
        gold: XLit,
        imp: XLit,
        port: &str,
        label: String,
    ) {
        let bad = differs(g, gold, imp);
        let bad = after(g, phase, bad);
        self.model_bads.push((label.clone(), bad));
        let defined = after(g, first, !gold.x);
        let defined = after(g, phase, defined);
        self.cover_bads.push((label.clone(), defined));
        self.outputs.push(OutputBitRef {
            kind,
            port: port.to_owned(),
            bit: label,
        });
    }
}

/// A bit of a cell input pin.
struct PinBit {
    kind: BadKind,
    /// The name of the pin and of the bit.
    base: String,
    bit: String,
    gold: XLit,
    imp: XLit,
    /// The event of [`CellPin::edge`], and the edge of [`CellPin::made_edge`]: that of gold.
    edge: Option<u32>,
    made_edge: Option<Lit>,
}

/// Every bit of every cell input pin, in the order of the pins of gold: the name of the pin, the
/// name of the bit, gold and impl. The
/// pairing has checked that both sides have the pins with the same widths, so a pin without a
/// partner, without values or with another number of bits is an internal error.
fn cell_input_bits(gold: &[CellPin], imp: &[CellPin]) -> Result<Vec<PinBit>, Vec<Diagnostic>> {
    let mut out = Vec::new();
    let theirs: BTreeMap<(&HierPath, &str), &CellPin> = imp
        .iter()
        .filter(|p| p.dir == Dir::In)
        .map(|p| ((&p.key, p.port.as_str()), p))
        .collect();
    let mut used = 0usize;
    for p in gold.iter().filter(|p| p.dir == Dir::In) {
        let Some(q) = theirs.get(&(&p.key, p.port.as_str())) else {
            return Err(internal_msg(format!(
                "the cell input `{}.{}` of gold has no partner in impl after pairing",
                p.inst, p.port
            )));
        };
        if p.bits.len() != q.bits.len() || p.bits.is_empty() {
            return Err(internal_msg(format!(
                "the cell input `{}.{}` has {} bits in gold and {} in impl after encoding",
                p.inst,
                p.port,
                p.bits.len(),
                q.bits.len()
            )));
        }
        used += 1;
        let (kind, what) = if p.is_made {
            (BadKind::MadeClock, "clock")
        } else {
            (BadKind::CellInput, "inst")
        };
        let base = format!("{what}:{}.{}", p.inst, p.port);
        let w = u32::try_from(p.bits.len()).unwrap_or(u32::MAX);
        for (i, (a, c)) in p.bits.iter().zip(&q.bits).enumerate() {
            let bit = bit_name(&base, w, u32::try_from(i).unwrap_or(u32::MAX));
            out.push(PinBit {
                kind,
                base: base.clone(),
                bit,
                gold: *a,
                imp: *c,
                edge: p.edge.or(q.edge),
                made_edge: p.made_edge,
            });
        }
    }
    if used != theirs.len() {
        return Err(internal_msg(format!(
            "impl has {} cell input pins and gold {used} after pairing",
            theirs.len()
        )));
    }
    Ok(out)
}

/// The x literal of every non-constant gold value literal that can be x. When two bits share a
/// value literal with different x literals the entry is the or of both: a lemma guarded by it
/// is weaker, so it stays valid for each bit.
fn rail_map(b: &mut AigBuilder, gold: &Encoded) -> RailMap {
    let mut rails = RailMap::new();
    let mut bits: Vec<XLit> = gold
        .regs
        .iter()
        .flatten()
        .filter_map(|r| {
            r.x.map(|x| XLit {
                v: b.latch_lit(r.value),
                x: b.latch_lit(x),
            })
        })
        .collect();
    bits.extend(gold.all.iter().copied());
    let mut g = G::new(b);
    for bit in &bits {
        if bit.v.is_const() || bit.x == Lit::FALSE {
            continue;
        }
        let x = match rails.get(bit.v) {
            Some(old) if old != bit.x => g.or(old, bit.x),
            _ => bit.x,
        };
        rails.insert(bit.v, x);
    }
    rails
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]
mod tests {
    use super::*;
    use crate::seq::Shared;

    fn pin(inst: &str, port: &str, dir: Dir, bits: Vec<XLit>) -> CellPin {
        CellPin {
            inst: inst.to_owned(),
            key: crate::ir::net_inst_name(inst).unwrap(),
            port: port.to_owned(),
            dir,
            bits,
            edge: None,
            made_edge: None,
            is_made: false,
        }
    }

    fn run(gold: &[CellPin], imp: &[CellPin]) -> Result<usize, Vec<Diagnostic>> {
        Ok(cell_input_bits(gold, imp)?.len())
    }

    fn lits(n: usize) -> Vec<XLit> {
        let mut b = AigBuilder::new();
        (0..n)
            .map(|i| XLit::defined(b.input(format!("i{i}"))))
            .collect()
    }

    #[test]
    fn cell_input_helper_refuses_what_pairing_should_have_caught() {
        let two = || pin("u0", "I", Dir::In, lits(2));
        // The happy path: two bits make two properties.
        assert_eq!(run(&[two()], &[two()]).unwrap(), 2);
        // A pin of gold without a partner, a bit count that differs and a pin of impl without a
        // partner are internal errors, never a dropped property.
        let d = run(&[two()], &[]).unwrap_err();
        assert_eq!(d[0].code().as_str(), "EQV0320");
        assert!(
            d[0].message.contains("no partner in impl"),
            "{}",
            d[0].message
        );
        let d = run(&[two()], &[pin("u0", "I", Dir::In, lits(1))]).unwrap_err();
        assert_eq!(d[0].code().as_str(), "EQV0320");
        assert!(
            d[0].message.contains("2 bits in gold and 1 in impl"),
            "{}",
            d[0].message
        );
        let d = run(&[two()], &[two(), pin("u0", "E", Dir::In, lits(1))]).unwrap_err();
        assert_eq!(d[0].code().as_str(), "EQV0320");
        assert!(
            d[0].message.contains("2 cell input pins"),
            "{}",
            d[0].message
        );
        // Output pins are not compared.
        assert_eq!(
            run(&[two()], &[two(), pin("u0", "Z", Dir::Out, lits(1))]).unwrap(),
            2
        );
    }

    #[test]
    fn a_pin_bound_twice_in_one_instance_is_eqv0328() {
        let info = |ordinal: u32, port: &str| CellPinInfo {
            inst: "u0".to_owned(),
            key: crate::ir::net_inst_name("u0").unwrap(),
            ordinal,
            port: port.to_owned(),
            dir: Dir::In,
            width: 1,
            cell: Arc::from("BUF"),
        };
        let mut d = Vec::new();
        // Two instances under one key (no matter of the pins), a pin bound twice in one instance,
        // and a fine pin.
        let m = pin_map(
            "gold",
            vec![info(0, "I"), info(1, "I"), info(1, "J"), info(1, "J")],
            &mut d,
        );
        assert_eq!(m.len(), 2);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code().as_str(), "EQV0328");
        let part = "the pin `J` of the cell instance `u0` is bound twice in the instance";
        assert!(d[0].message.contains(part), "{}", d[0].message);
    }

    #[test]
    fn shared_table_refuses_a_second_binding() {
        let mut s = Shared::new();
        s.bind_top("a", 0, Lit::TRUE).unwrap();
        s.bind_top("a", 1, Lit::TRUE).unwrap();
        s.bind_top("a[0]", 0, Lit::TRUE).unwrap();
        let d = s.bind_top("a", 0, Lit::FALSE).unwrap_err();
        assert_eq!(d[0].code().as_str(), "EQV0320");
        assert!(
            d[0].message.contains("`a` bit 0 is bound twice"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn rail_map_merges_two_x_rails_of_one_value_literal_with_or() {
        // Two bits share the value literal `v` and have the x literals `p` and `q`.
        let mut b = AigBuilder::new();
        let v = b.input("v");
        let p = b.input("p");
        let q = b.input("q");
        let enc = Encoded {
            drives: BTreeMap::new(),
            sigs: BTreeMap::new(),
            ports: BTreeMap::new(),
            cells: Vec::new(),
            port_edges: BTreeMap::new(),
            regs: Vec::new(),
            all: vec![XLit { v, x: p }, XLit { v: !v, x: q }],
            made: Vec::new(),
        };
        let rails = rail_map(&mut b, &enc);
        let x = rails.get(v).unwrap();
        assert_ne!(x, p);
        assert_ne!(x, q);
        b.bad("x", x);
        let aig = b.finish().unwrap();
        // The merged literal is p | q on all four combinations.
        for (pv, qv) in [(false, false), (true, false), (false, true), (true, true)] {
            let t = craft_model_aig::Trace {
                init: vec![],
                steps: vec![vec![false, pv, qv]],
            };
            assert_eq!(
                craft_model_aig::eval(&aig, &t).bad_at(0, 0),
                pv || qv,
                "{pv} {qv}"
            );
        }
    }
}
