//! The miter and the cover model.
//!
//! [`build`] encodes the gold model (dual rail) and the implementation (two-valued) into one
//! AIG and returns two finished graphs of the same circuit: `model` (a bad per output bit that
//! says gold is defined and impl differs) and `cover` (a bad per output bit that says gold is
//! defined). Neither holds a constraint, a justice or a fairness item.
//!
//! # Inputs and step 0
//!
//! The top input ports are paired by the text of the port name and the position of the value
//! bit (bit 0 is the least significant); both sides read the same AIG input. The clock port is
//! the step and is not an input. A reset port is forced to its active level in step 0 by the
//! `first` latch (initial value 1, next state 0): the input the sides read is `first | in`
//! (active high) or `!first & in` (active low), so the reset is active in step 0 and free after.
//! Without a clock there is no latch and a reset is refused.
//!
//! # Library cells
//!
//! Instances of library cells are paired by instance name (the path of the instance with its
//! name). An output pin of a cell is one AIG input that both sides read, and gold treats it as
//! defined. The inputs of the cell become extra bads, one per bit, with the check of an
//! output bit. This is sound because a cell is a deterministic function of the values it has
//! read: when its inputs agree in every step (the extra bads say so for every step where gold is
//! defined), both sides would see the same outputs, so giving them the same free input loses
//! no behaviour of the pair. A cell input where gold is x is not compared, as for an output.
//! A cell with state is taken to start in the same state on both sides.
//!
//! # Cost
//!
//! Linear in the sizes of both models and in the number of ports, pins and registers: the two
//! flattenings, the two encodings, one pairing map per table (ports, pins) and one entry of the
//! rail map and the name table per signal bit and named register bit. The rail map and the name
//! table are ordered maps, so the last two cost a logarithmic factor.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;

use crate::aig::{Aig, AigBuilder, Init, Lit};
use crate::blast::logic::G;
use crate::blast::{Encoding, XLit};
use crate::codes::{EQV0323, EQV0324, EQV0325, EQV0326};
use crate::ir::{Dir, Level, Model, Port};
use crate::rules::Rules;
use crate::seq::{
    CellPin, ClockSpec, Encoded, Shared, bit_name, clock_nets_with, one_clock_shared,
};
use sc_equiv_aig::{NameTable, RailMap, Side};

/// The most diagnostics of one kind that `build` returns before it counts the rest.
const MAX_DIAGS: usize = 16;

/// What a miter is built for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MiterSpec {
    /// The clock of the run, the same for both sides.
    pub clock: ClockSpec,
    /// The reset ports (by the text of the port name) and their active levels. Each is active in
    /// step 0.
    pub resets: Vec<(String, Level)>,
}

/// The output bit (or the cell input bit) behind a bad.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutputBitRef {
    /// The port, by the text of its name; `inst:<instance>.<pin>` for a cell input.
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
    /// The same circuit; one bad per output bit that says gold is defined after step 0. These
    /// are the first `cover.bads().len()` entries of `outputs`: cell inputs have no target.
    pub cover: Aig,
    /// The literal that is 1 in step 0 only; `None` without a clock.
    pub first: Option<Lit>,
    /// What each bad of `model` stands for.
    pub outputs: Vec<OutputBitRef>,
    /// The declared bit behind each register latch, by side.
    pub names: NameTable,
    /// The x literal of each gold value literal.
    pub rails: RailMap,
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
struct Paired {
    /// The input ports of gold (the clock excluded).
    ins: Vec<usize>,
    /// The output ports: position in gold, position in impl.
    outs: Vec<(usize, usize)>,
}

struct TopPort {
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
                p.name.to_string(),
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
    gold: &Model,
    imp: &Model,
    clock: Option<&str>,
    diags: &mut Vec<Diagnostic>,
) -> Paired {
    let mut found = Paired::default();
    for dir in [Dir::In, Dir::Out] {
        let (g, i) = (ports_by_name(gold, dir), ports_by_name(imp, dir));
        let skip = |n: &str| dir == Dir::In && clock == Some(n);
        let word = if dir == Dir::In { "input" } else { "output" };
        let mut order: Vec<(&String, &TopPort)> = g.iter().collect();
        order.sort_by_key(|(_, p)| p.port);
        for (name, gp) in order {
            if skip(name) {
                continue;
            }
            match i.get(name) {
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
        for name in i.keys().filter(|n| !skip(n) && !g.contains_key(*n)) {
            diags.push(Diagnostic::new(
                EQV0323,
                format!("the {word} port `{name}` is in impl only"),
            ));
        }
    }
    found
}

type PinKey = (String, String, Dir);

fn pin_map(
    side: &str,
    pins: Vec<(String, String, Dir, u32)>,
    diags: &mut Vec<Diagnostic>,
) -> BTreeMap<PinKey, u32> {
    let mut m = BTreeMap::new();
    for (inst, port, dir, w) in pins {
        if m.insert((inst.clone(), port.clone(), dir), w).is_some() {
            diags.push(Diagnostic::new(
                EQV0325,
                format!(
                    "{side}: the pin `{port}` of the cell instance `{inst}` is bound twice \
                     under one instance name, so the instance cannot be paired by name"
                ),
            ));
        }
    }
    m
}

fn pair_cells(
    g: Vec<(String, String, Dir, u32)>,
    i: Vec<(String, String, Dir, u32)>,
    diags: &mut Vec<Diagnostic>,
) {
    let (gm, im) = (pin_map("gold", g, diags), pin_map("impl", i, diags));
    let insts = |m: &BTreeMap<PinKey, u32>| -> Vec<String> {
        let mut v: Vec<String> = m.keys().map(|k| k.0.clone()).collect();
        v.dedup();
        v
    };
    let (gi, ii) = (insts(&gm), insts(&im));
    for n in &gi {
        if ii.binary_search(n).is_err() {
            diags.push(Diagnostic::new(
                EQV0325,
                format!("the cell instance `{n}` is in gold, impl has no instance of that name"),
            ));
        }
    }
    for n in &ii {
        if gi.binary_search(n).is_err() {
            diags.push(Diagnostic::new(
                EQV0325,
                format!("the cell instance `{n}` is in impl, gold has no instance of that name"),
            ));
        }
    }
    for ((inst, port, dir), gw) in &gm {
        if ii.binary_search(inst).is_err() {
            continue;
        }
        match im.get(&(inst.clone(), port.clone(), *dir)) {
            None => diags.push(Diagnostic::new(
                EQV0323,
                format!("the pin `{port}` of the cell instance `{inst}` is in gold only"),
            )),
            Some(iw) if iw != gw => diags.push(Diagnostic::new(
                EQV0324,
                format!(
                    "the pin `{port}` of the cell instance `{inst}` has {gw} bits in gold \
                     and {iw} in impl"
                ),
            )),
            Some(_) => {}
        }
    }
    for (inst, port, dir) in im.keys() {
        if gi.binary_search(inst).is_ok() && !gm.contains_key(&(inst.clone(), port.clone(), *dir)) {
            diags.push(Diagnostic::new(
                EQV0323,
                format!("the pin `{port}` of the cell instance `{inst}` is in impl only"),
            ));
        }
    }
}

fn check_resets(
    spec: &MiterSpec,
    gold: &Model,
    imp: &Model,
    clock: Option<&str>,
    diags: &mut Vec<Diagnostic>,
) {
    if spec.resets.is_empty() {
        return;
    }
    if clock.is_none() {
        diags.push(Diagnostic::new(
            EQV0326,
            "resets are given, but the clock is `none`: there is no step 0 to force them in",
        ));
        return;
    }
    let mut seen: Vec<&str> = Vec::new();
    for (name, _) in &spec.resets {
        if seen.contains(&name.as_str()) {
            diags.push(Diagnostic::new(
                EQV0326,
                format!("the reset port `{name}` is named twice"),
            ));
            continue;
        }
        seen.push(name);
        if clock == Some(name.as_str()) {
            diags.push(Diagnostic::new(
                EQV0326,
                format!("the reset port `{name}` is the clock port"),
            ));
            continue;
        }
        for (side, m) in [("gold", gold), ("impl", imp)] {
            match ports_by_name(m, Dir::In).get(name) {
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

/// Builds the miter and the cover model.
///
/// # Errors
///
/// The diagnostics of the clock trace and of the encoder for either side (their messages start
/// with `gold:` or `impl:`), `EQV0319` among them for a clock port that is missing or not one
/// bit; `EQV0323` for a top port or a cell pin that is on one side only, `EQV0324` for a width
/// that differs, `EQV0325` for a cell instance without a partner or with a name that is not
/// unique, and `EQV0326` for a reset that cannot be forced.
///
/// # Panics
///
/// Only on a broken invariant of the encoder (a bit of a paired port without a value).
#[allow(clippy::too_many_lines, reason = "one pass per phase of the build")]
pub fn build(
    gold: &Model,
    imp: &Model,
    spec: &MiterSpec,
    rules: &Rules,
) -> Result<Miter, Vec<Diagnostic>> {
    let (gn, inn) = (
        clock_nets_with(gold, &spec.clock, rules),
        clock_nets_with(imp, &spec.clock, rules),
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
    let clock = match &spec.clock {
        ClockSpec::None => None,
        ClockSpec::One { port, .. } => Some(port.as_str()),
    };
    let mut ports = Vec::new();
    let paired = pair_ports(gold, imp, clock, &mut ports);
    let mut cells = Vec::new();
    pair_cells(gn.cell_pins(), inn.cell_pins(), &mut cells);
    let mut resets = Vec::new();
    check_resets(spec, gold, imp, clock, &mut resets);
    let mut diags = diags_cap(ports, "ports");
    diags.extend(diags_cap(cells, "cell pins"));
    diags.extend(diags_cap(resets, "resets"));
    if !diags.is_empty() {
        return Err(diags);
    }

    let mut b = AigBuilder::new();
    let first = clock.map(|_| {
        let id = b.latch("first", Init::One);
        b.set_next(id, Lit::FALSE);
        b.latch_lit(id)
    });
    let mut shared = Shared::new();
    let gtop = &gold.modules[gold.top.index()];
    for &pi in &paired.ins {
        let port = &gtop.ports[pi];
        let name = port.name.to_string();
        let w = gtop.sigs[port.sig.index()].width;
        let level = spec.resets.iter().find(|(n, _)| *n == name).map(|(_, l)| *l);
        for i in 0..w {
            let n = bit_name(&name, w, i);
            let raw = b.input(n.clone());
            let lit = match (first, level) {
                (Some(f), Some(Level::High)) => !b.and(!f, !raw),
                (Some(f), Some(Level::Low)) => b.and(!f, raw),
                _ => raw,
            };
            shared.bind_top(&n, lit);
        }
    }

    let tagged = |side: &'static str| move |d: Vec<Diagnostic>| tag(side, d).collect::<Vec<_>>();
    let ge = one_clock_shared(gold, &gn, Encoding::Dual, rules, &mut b, &mut shared)
        .map_err(tagged("gold"))?;
    let ie = one_clock_shared(imp, &inn, Encoding::Two, rules, &mut b, &mut shared)
        .map_err(tagged("impl"))?;

    let mut names = NameTable::new();
    for (side, e) in [(Side::Gold, &ge), (Side::Impl, &ie)] {
        for bit in e.regs.iter().flatten() {
            if let Some(n) = &bit.name {
                names.insert(bit.value, side, n.clone());
            }
        }
    }

    let mut model_bads: Vec<(String, Lit)> = Vec::new();
    let mut cover_bads: Vec<(String, Lit)> = Vec::new();
    let mut outputs = Vec::new();
    let itop = &imp.modules[imp.top.index()];
    {
        let mut g = G::new(&mut b);
        for &(gi, ii) in &paired.outs {
            let (gp, ip) = (&gtop.ports[gi], &itop.ports[ii]);
            let name = gp.name.to_string();
            let (gb, ib) = (&ge.sigs[&gp.sig], &ie.sigs[&ip.sig]);
            for (i, (gx, ix)) in gb.iter().zip(ib).enumerate() {
                let label = bit_label(gold, gp, u32::try_from(i).unwrap_or(u32::MAX));
                model_bads.push((label.clone(), differs(&mut g, *gx, *ix)));
                let defined = match first {
                    Some(f) => g.and(!gx.x, !f),
                    None => !gx.x,
                };
                cover_bads.push((label.clone(), defined));
                outputs.push(OutputBitRef {
                    port: name.clone(),
                    bit: label,
                });
            }
        }
        cell_input_bads(&ge.cells, &ie.cells, &mut g, &mut model_bads, &mut outputs);
    }

    let rails = rail_map(&mut b, &ge);
    let mut cover = b.clone();
    for (n, l) in model_bads {
        b.bad(n, l);
    }
    for (n, l) in cover_bads {
        cover.bad(n, l);
    }
    let model = b.finish().map_err(|e| internal(&e))?;
    let cover = cover.finish().map_err(|e| internal(&e))?;
    Ok(Miter {
        model,
        cover,
        first,
        outputs,
        names,
        rails,
    })
}

fn internal(e: &sc_equiv_aig::AigError) -> Vec<Diagnostic> {
    vec![Diagnostic::new(
        crate::codes::EQV0320,
        format!("the miter is not a valid graph: {e}"),
    )]
}

/// One bad per bit of every cell input pin, in the order of the pins of gold.
fn cell_input_bads(
    gold: &[CellPin],
    imp: &[CellPin],
    g: &mut G<'_>,
    bads: &mut Vec<(String, Lit)>,
    outputs: &mut Vec<OutputBitRef>,
) {
    let theirs: BTreeMap<(&str, &str), &CellPin> = imp
        .iter()
        .filter(|p| p.dir == Dir::In)
        .map(|p| ((p.inst.as_str(), p.port.as_str()), p))
        .collect();
    for p in gold.iter().filter(|p| p.dir == Dir::In) {
        let Some(q) = theirs.get(&(p.inst.as_str(), p.port.as_str())) else {
            continue;
        };
        let base = format!("inst:{}.{}", p.inst, p.port);
        let w = u32::try_from(p.bits.len()).unwrap_or(u32::MAX);
        for (i, (a, c)) in p.bits.iter().zip(&q.bits).enumerate() {
            let bit = bit_name(&base, w, u32::try_from(i).unwrap_or(u32::MAX));
            bads.push((bit.clone(), differs(g, *a, *c)));
            outputs.push(OutputBitRef {
                port: base.clone(),
                bit,
            });
        }
    }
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
