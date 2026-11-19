//! The registers of the routed reference netlist, by structure, and the two rules of a register
//! output evaluated by hand (`bench timing-correlate --power`).
//!
//! The structure is read from the netlist and the compiled library, not from names. For each
//! flop (a cell with a flop description that is no clock gate), the next-state function is
//! composed with the cells that drive its inputs, up to [`DEPTH`] levels of combinational cells
//! (the look-through of `sc-power`), into a table over the stored state `q` and the nets that
//! are left (the leaves). The classes of a register output are:
//!
//! - `inverted`: the output pin carries the complement of the state (`Q_N`);
//! - `register file`: a flop that holds (see below) and has at least [`SHARED_LEAVES`] leaves
//!   that [`SHARE`] or more hold flops have as a leaf (buffers and the buffer trees of a fanout
//!   are looked through, so the leaf is the net they all copy). Such a flop sits in a two-dimensional
//!   array: its word select is shared along the word and its data input along the bits;
//! - `enable`: any other flop that holds;
//! - `plain`: a flop that does not hold.
//!
//! A flop **holds** when some assignment of the leaves gives the next state `q` for both values
//! of `q` (a hold multiplexer outside the flop, or inside it as in the enable flops of the
//! library). A toggle flop does not hold.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "cells, pins, nets and table rows are named by one letter, as in the rules they follow"
)]

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sc_core::id::LibCellId;
use sc_db::library::{FnVar, Function, PinDirection, SeqKind};
use sc_db::{Db, LibSet, MasterRef};

/// The levels of combinational cells looked through on a data input, as `sc-power` does.
const DEPTH: u32 = 4;

/// The most leaves of one cone: its table has `2^(leaves + 1)` rows.
const MAX_LEAVES: usize = 12;

/// A leaf net is shared when this many hold flops (or more) read it.
const SHARE: usize = 24;

/// The leaves a register-file flop must share.
const SHARED_LEAVES: usize = 2;

/// The class of a register output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    RegisterFile,
    Enable,
    Plain,
    Inverted,
    /// A cone with more leaves than a table holds.
    Unclassified,
}

impl Class {
    /// The classes in table order.
    pub const ALL: [Class; 5] = [
        Class::RegisterFile,
        Class::Enable,
        Class::Plain,
        Class::Inverted,
        Class::Unclassified,
    ];

    /// The name in the table.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Class::RegisterFile => "register file",
            Class::Enable => "other enable flops",
            Class::Plain => "plain flops",
            Class::Inverted => "inverted outputs",
            Class::Unclassified => "unclassified",
        }
    }
}

/// The next-state function of a flop over its state and its leaves: row `(leaf << 1) | q`.
#[derive(Debug, Clone)]
pub struct Cone {
    /// The leaf nets, by name.
    pub leaves: Vec<String>,
    /// The next state by row.
    pub next: Vec<bool>,
}

/// One flop.
#[derive(Debug, Clone)]
pub struct Flop {
    pub name: String,
    pub cell: String,
    /// The class of the flop (never `Inverted`).
    pub class: Class,
    /// The net of the output that carries the state, if it is connected.
    pub q: Option<String>,
    /// The net of the clock pin.
    pub clock: Option<String>,
    /// The net of the first pin the next-state function reads.
    pub data: Option<String>,
    pub cone: Option<Cone>,
}

/// One register output net.
#[derive(Debug, Clone)]
pub struct RegOut {
    pub net: String,
    pub class: Class,
}

/// The registers of a netlist.
#[derive(Debug)]
pub struct Registers {
    pub flops: Vec<Flop>,
    pub outs: Vec<RegOut>,
}

/// The name of net `i` as `power.report` writes it: `name`, or `name[bit]` for a bus bit.
fn net_name(d: &sc_db::Design, i: u32) -> String {
    let name = d.names.get(d.nets.name.get(i).raw()).to_string();
    let bit = *d.nets.bit.get(i);
    if bit == i32::MIN {
        name
    } else {
        format!("{name}[{bit}]")
    }
}

fn vars_of(f: &Function) -> &[FnVar] {
    match f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(a) => &a.vars,
    }
}

/// The value of `f` when the variable `v` has the value `val(v)`.
fn eval(f: &Function, val: &dyn Fn(FnVar) -> bool) -> bool {
    let p: Vec<f64> = vars_of(f)
        .iter()
        .map(|&v| if val(v) { 1.0 } else { 0.0 })
        .collect();
    sc_power::signal_prob(f, &p).is_some_and(|x| x > 0.5)
}

/// An instance of a library cell with its pins.
struct Inst {
    name: String,
    lc: LibCellId,
    /// The net of each pin of the cell, by pin index.
    nets: Vec<Option<u32>>,
}

struct Netlist<'a> {
    libs: &'a LibSet,
    insts: Vec<Inst>,
    /// The driver of a net: instance and pin.
    driver: HashMap<u32, (usize, usize)>,
    names: Vec<String>,
}

impl Netlist<'_> {
    /// Whether `net` is an output of the register or a combinational output that reads one
    /// within `depth` levels of cells: only such cells are looked through (as `sc-power` does);
    /// the others are leaves, however deep their own cones.
    fn reaches_own(&self, net: u32, depth: u32, own: &HashMap<u32, bool>) -> bool {
        if own.contains_key(&net) {
            return true;
        }
        let Some(&(i, p)) = self.driver.get(&net) else {
            return false;
        };
        if depth == 0 || !self.is_comb(i, p) {
            return false;
        }
        let m = self.libs.master(self.insts[i].lc);
        m.pins[p].function.as_ref().is_some_and(|f| {
            vars_of(f).iter().any(|v| match *v {
                FnVar::Pin(k) => self.insts[i].nets[usize::from(k)]
                    .is_some_and(|n| self.reaches_own(n, depth - 1, own)),
                FnVar::State(_) => false,
            })
        })
    }

    /// The net that the buffers on `net` copy: a cell with one input that returns it.
    fn root(&self, mut net: u32) -> u32 {
        for _ in 0..64 {
            let Some(&(i, p)) = self.driver.get(&net) else {
                break;
            };
            let m = self.libs.master(self.insts[i].lc);
            let Some(f) = m.pins[p].function.as_ref().filter(|_| self.is_comb(i, p)) else {
                break;
            };
            let [FnVar::Pin(k)] = vars_of(f) else {
                break;
            };
            let Some(next) = self.insts[i].nets[usize::from(*k)] else {
                break;
            };
            if eval(f, &|_| true) && !eval(f, &|_| false) {
                net = next;
            } else {
                break;
            }
        }
        net
    }

    fn is_comb(&self, inst: usize, pin: usize) -> bool {
        let m = self.libs.master(self.insts[inst].lc);
        m.seq.is_none()
            && m.pins[pin].direction == PinDirection::Output
            && m.pins[pin].function.is_some()
    }

    /// The leaves of the cone of `net` (see the module comment), in the order they are met.
    fn collect(&self, net: u32, depth: u32, own: &HashMap<u32, bool>, leaves: &mut Vec<u32>) {
        if own.contains_key(&net) {
            return;
        }
        if depth > 0
            && let Some(&(i, p)) = self.driver.get(&net)
            && self.is_comb(i, p)
            && self.reaches_own(net, depth, own)
        {
            let m = self.libs.master(self.insts[i].lc);
            if let Some(f) = &m.pins[p].function {
                for v in vars_of(f) {
                    if let FnVar::Pin(k) = *v
                        && let Some(n) = self.insts[i].nets[usize::from(k)]
                    {
                        self.collect(n, depth - 1, own, leaves);
                    }
                }
            }
            return;
        }
        if !leaves.contains(&net) {
            leaves.push(net);
        }
    }

    /// The value of `net` for the state `q` and the leaf values `leaf`.
    fn value(
        &self,
        net: u32,
        depth: u32,
        own: &HashMap<u32, bool>,
        q: bool,
        leaf: &dyn Fn(u32) -> bool,
    ) -> bool {
        if let Some(&inv) = own.get(&net) {
            return q != inv;
        }
        if depth > 0
            && let Some(&(i, p)) = self.driver.get(&net)
            && self.is_comb(i, p)
            && self.reaches_own(net, depth, own)
        {
            let m = self.libs.master(self.insts[i].lc);
            if let Some(f) = &m.pins[p].function {
                return eval(f, &|v| match v {
                    FnVar::Pin(k) => self.insts[i].nets[usize::from(k)]
                        .is_some_and(|n| self.value(n, depth - 1, own, q, leaf)),
                    FnVar::State(_) => false,
                });
            }
        }
        leaf(net)
    }
}

impl Registers {
    /// Reads the flops of the netlist `path` (top module `top`) on the library `libs`.
    ///
    /// # Errors
    /// A netlist that does not read or load.
    pub fn load(path: &Path, top: &str, libs: &LibSet) -> Result<Registers> {
        let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
        let (netlist, _) = sc_verilog::read(&bytes, "netlist.v")
            .map_err(|d| anyhow::anyhow!("netlist.v: {d:?}"))?;
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libs.clone())
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let _ = t.commit("libs");
        let mut t = db.begin();
        sc_io::verilog::load(&[netlist], Some(top), &mut t)
            .map_err(|d| anyhow::anyhow!("load: {d:?}"))?;
        let _ = t.commit("netlist");
        let snap = db.snapshot();
        let d = &snap.design;
        let n_nets = d.nets.len();
        let names: Vec<String> = (0..n_nets).map(|i| net_name(d, i)).collect();
        // The instances of library cells and their pins.
        let mut insts: Vec<Inst> = Vec::new();
        let mut index: HashMap<u32, usize> = HashMap::new();
        for i in 0..d.insts.name.len() {
            if !*d.insts.alive.get(i) {
                continue;
            }
            let MasterRef::LibCell(lc) = *d.insts.master.get(i) else {
                continue;
            };
            let m = libs.master(lc);
            index.insert(i, insts.len());
            insts.push(Inst {
                name: d.names.get(d.insts.name.get(i).raw()).to_string(),
                lc,
                nets: vec![None; m.pins.len()],
            });
        }
        for p in 0..d.pins.len() {
            if !*d.pins.alive.get(p) {
                continue;
            }
            let Some(&k) = index.get(&d.pins.inst.get(p).raw()) else {
                continue;
            };
            let port = d.names.get(d.pins.port.get(p).raw());
            let m = libs.master(insts[k].lc);
            if let Some(pi) = m.pins.iter().position(|x| x.name == **port) {
                insts[k].nets[pi] = d.pins.net.get(p).map(sc_core::id::NetId::raw);
            }
        }
        let mut driver = HashMap::new();
        for (k, inst) in insts.iter().enumerate() {
            let m = libs.master(inst.lc);
            for (pi, mp) in m.pins.iter().enumerate() {
                if mp.direction == PinDirection::Output
                    && let Some(n) = inst.nets[pi]
                {
                    driver.insert(n, (k, pi));
                }
            }
        }
        let nl = Netlist {
            libs,
            insts,
            driver,
            names,
        };
        nl.registers()
    }
}

impl Netlist<'_> {
    #[allow(
        clippy::too_many_lines,
        reason = "the cones, the sharing of the leaves and the classes of one netlist, in order"
    )]
    fn registers(&self) -> Result<Registers> {
        struct Raw {
            inst: usize,
            cone: Option<(Vec<u32>, Vec<bool>)>,
            outs: Vec<(u32, bool)>,
            holds: bool,
        }
        let mut raws: Vec<Raw> = Vec::new();
        for (k, inst) in self.insts.iter().enumerate() {
            let m = self.libs.master(inst.lc);
            let Some(seq) = m.seq.as_ref() else {
                continue;
            };
            if seq.kind != SeqKind::Flop || seq.clock_gate.is_some() {
                continue;
            }
            let Some(next) = seq.next_state.as_ref() else {
                continue;
            };
            // The outputs that carry the state, and whether each is its complement.
            let mut own: HashMap<u32, bool> = HashMap::new();
            for (pi, mp) in m.pins.iter().enumerate() {
                let (Some(f), Some(n)) = (mp.function.as_ref(), inst.nets[pi]) else {
                    continue;
                };
                if mp.direction == PinDirection::Output
                    && vars_of(f).iter().all(|v| matches!(v, FnVar::State(_)))
                {
                    let one = eval(f, &|v| matches!(v, FnVar::State(0)));
                    own.insert(n, !one);
                }
            }
            let mut leaves: Vec<u32> = Vec::new();
            for v in vars_of(next) {
                if let FnVar::Pin(p) = *v
                    && let Some(n) = inst.nets[usize::from(p)]
                {
                    self.collect(n, DEPTH, &own, &mut leaves);
                }
            }
            let outs: Vec<(u32, bool)> = own.iter().map(|(&n, &inv)| (n, inv)).collect();
            if leaves.len() > MAX_LEAVES {
                raws.push(Raw {
                    inst: k,
                    cone: None,
                    outs,
                    holds: false,
                });
                continue;
            }
            let rows = 1_usize << (leaves.len() + 1);
            let table: Vec<bool> = (0..rows)
                .map(|r| {
                    let q = r & 1 == 1;
                    let leaf = |n: u32| {
                        leaves
                            .iter()
                            .position(|&l| l == n)
                            .is_some_and(|i| (r >> (i + 1)) & 1 == 1)
                    };
                    eval(next, &|v| match v {
                        FnVar::Pin(p) => inst.nets[usize::from(p)]
                            .is_some_and(|n| self.value(n, DEPTH, &own, q, &leaf)),
                        FnVar::State(0) => q,
                        FnVar::State(_) => !q,
                    })
                })
                .collect();
            let holds = (0..rows / 2).any(|a| !table[a << 1] && table[(a << 1) | 1]);
            raws.push(Raw {
                inst: k,
                cone: Some((leaves, table)),
                outs,
                holds,
            });
        }
        // The leaves that many hold flops read.
        let mut readers: HashMap<u32, usize> = HashMap::new();
        for r in raws.iter().filter(|r| r.holds) {
            if let Some((leaves, _)) = &r.cone {
                let mut roots: Vec<u32> = leaves.iter().map(|&l| self.root(l)).collect();
                roots.sort_unstable();
                roots.dedup();
                for l in roots {
                    *readers.entry(l).or_default() += 1;
                }
            }
        }
        let mut flops = Vec::new();
        let mut outs = Vec::new();
        for r in raws {
            let inst = &self.insts[r.inst];
            let m = self.libs.master(inst.lc);
            let class = match &r.cone {
                None => Class::Unclassified,
                Some((leaves, _)) if r.holds => {
                    let mut roots: Vec<u32> = leaves.iter().map(|&l| self.root(l)).collect();
                    roots.sort_unstable();
                    roots.dedup();
                    let shared = roots
                        .iter()
                        .filter(|l| readers.get(l).copied().unwrap_or(0) >= SHARE)
                        .count();
                    if shared >= SHARED_LEAVES {
                        Class::RegisterFile
                    } else {
                        Class::Enable
                    }
                }
                Some(_) => Class::Plain,
            };
            let clock = m
                .seq
                .as_ref()
                .and_then(|s| s.clocked_on.as_ref())
                .and_then(|f| {
                    vars_of(f).iter().find_map(|v| match *v {
                        FnVar::Pin(p) => inst.nets[usize::from(p)],
                        FnVar::State(_) => None,
                    })
                })
                .map(|n| self.names[n as usize].clone());
            let data = m
                .seq
                .as_ref()
                .and_then(|s| s.next_state.as_ref())
                .and_then(|f| {
                    vars_of(f).iter().find_map(|v| match *v {
                        FnVar::Pin(p) => inst.nets[usize::from(p)],
                        FnVar::State(_) => None,
                    })
                })
                .map(|n| self.names[n as usize].clone());
            let mut q = None;
            for (n, inv) in &r.outs {
                let net = self.names[*n as usize].clone();
                outs.push(RegOut {
                    net: net.clone(),
                    class: if *inv { Class::Inverted } else { class },
                });
                if !*inv {
                    q = Some(net);
                }
            }
            flops.push(Flop {
                name: inst.name.clone(),
                cell: m.name.clone(),
                class,
                q,
                clock,
                data,
                cone: r.cone.map(|(l, next)| Cone {
                    leaves: l.iter().map(|&n| self.names[n as usize].clone()).collect(),
                    next,
                }),
            });
        }
        outs.sort_by(|a, b| a.net.cmp(&b.net));
        if outs.is_empty() {
            bail!("the netlist has no flop output");
        }
        Ok(Registers { flops, outs })
    }
}

/// Our rule for one register, from the activities of its leaves and of its clock.
#[derive(Debug, Clone, Copy)]
pub struct OursRule {
    /// `P(next = 1 | q = 0)`.
    pub a: f64,
    /// `P(next = 0 | q = 1)`.
    pub b: f64,
    /// The probability of the state, `a / (a + b)`.
    pub prob: f64,
    /// The closed form: `2ab / (a + b)` changes per capture times the capture rate.
    pub closed: f64,
    /// The bound `d_in + P(self-toggle) * capture`.
    pub bound: f64,
    /// The density: the smaller of the two.
    pub density: f64,
}

/// Our rule (the closed form and the bound of `sc-power`) for the cone `c` with the
/// probabilities `p` and densities `d` of its leaves and the clock density `d_clk` in toggles
/// per ns.
#[must_use]
pub fn ours_rule(c: &Cone, p: &[f64], d: &[f64], d_clk: f64) -> Option<OursRule> {
    let k = c.leaves.len();
    let weight = |a: usize, skip: Option<usize>| -> f64 {
        (0..k)
            .filter(|&i| Some(i) != skip)
            .map(|i| if (a >> i) & 1 == 1 { p[i] } else { 1.0 - p[i] })
            .product()
    };
    let (mut a, mut b, mut self_toggle) = (0.0, 0.0, 0.0);
    for r in 0..1_usize << k {
        let w = weight(r, None);
        let (n0, n1) = (c.next[r << 1], c.next[(r << 1) | 1]);
        if n0 {
            a += w;
        }
        if !n1 {
            b += w;
        }
        if n0 && !n1 {
            self_toggle += w;
        }
    }
    let sum = a + b;
    if sum <= 0.0 {
        return None;
    }
    let prob = a / sum;
    let capture = d_clk / 2.0;
    let closed = 2.0 * a * b / sum * capture;
    // The density of the next state over the leaves, with the state at its probability.
    let mut d_in = 0.0;
    for (i, d_i) in d.iter().enumerate().take(k) {
        let mut sens = 0.0;
        for r in 0..1_usize << k {
            if (r >> i) & 1 == 1 {
                continue;
            }
            let w = weight(r, Some(i));
            for (q, pq) in [(0, 1.0 - prob), (1, prob)] {
                let lo = c.next[(r << 1) | q];
                let hi = c.next[((r | (1 << i)) << 1) | q];
                if lo != hi {
                    sens += w * pq;
                }
            }
        }
        d_in += sens * d_i;
    }
    let bound = d_in + self_toggle * capture;
    Some(OursRule {
        a,
        b,
        prob,
        closed,
        bound,
        density: closed.min(bound),
    })
}

/// The rule of the reference tool (`power/Power.cc`, 1024 to 1058): the density of the data,
/// or `2 p (1 - p)` times the clock density when the data is faster than half the clock.
#[must_use]
pub fn reference_rule(in_density: f64, in_duty: f64, clk_density: f64) -> f64 {
    if in_density > clk_density / 2.0 {
        2.0 * in_duty * (1.0 - in_duty) * clk_density
    } else {
        in_density
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain D flop: the next state is the leaf.
    fn plain() -> Cone {
        Cone {
            leaves: vec!["d".to_owned()],
            next: vec![false, false, true, true],
        }
    }

    /// A hold flop `q <= we ? d : q`; leaves `we` (bit 0), `d` (bit 1).
    fn hold() -> Cone {
        let mut next = Vec::new();
        for r in 0..8_usize {
            let (q, we, d) = (r & 1 == 1, (r >> 1) & 1 == 1, (r >> 2) & 1 == 1);
            next.push(if we { d } else { q });
        }
        Cone {
            leaves: vec!["we".to_owned(), "d".to_owned()],
            next,
        }
    }

    /// For a plain flop the closed form is `2 p (1 - p)` per capture, and the bound is the
    /// density of the data.
    #[test]
    fn a_plain_flop_has_the_change_probability_of_its_data() {
        let r = ours_rule(&plain(), &[0.5], &[0.01], 0.2).unwrap();
        assert!((r.prob - 0.5).abs() < 1e-12);
        assert!((r.closed - 0.5 * 0.1).abs() < 1e-12, "{r:?}");
        assert!((r.bound - 0.01).abs() < 1e-12, "{r:?}");
        assert!((r.density - 0.01).abs() < 1e-12);
    }

    /// For a hold flop the change probability carries the enable probability: `a = P(we) p`,
    /// `b = P(we)(1 - p)`, so `2ab/(a+b) = 2 P(we) p (1 - p)`.
    #[test]
    fn a_hold_flop_scales_with_the_enable_probability() {
        let r = ours_rule(&hold(), &[0.25, 0.5], &[0.0, 0.0], 0.2).unwrap();
        assert!(
            (r.a - 0.125).abs() < 1e-12 && (r.b - 0.125).abs() < 1e-12,
            "{r:?}"
        );
        assert!((r.closed - 2.0 * 0.25 * 0.25 * 0.1).abs() < 1e-12, "{r:?}");
        // Nothing moves its inputs, so nothing moves the state: the bound is 0.
        assert_eq!(r.density, 0.0);
    }

    #[test]
    fn the_reference_rule_passes_slow_data_and_caps_fast_data() {
        assert_eq!(reference_rule(0.01, 0.5, 0.2), 0.01);
        assert!((reference_rule(0.5, 0.5, 0.2) - 0.1).abs() < 1e-12);
        assert!((reference_rule(0.5, 0.25, 0.2) - 0.075).abs() < 1e-12);
    }

    /// A hold flop holds, a plain one and a toggle flop do not.
    #[test]
    fn only_a_cone_with_a_hold_assignment_holds() {
        let holds =
            |c: &Cone| (0..c.next.len() / 2).any(|a| !c.next[a << 1] && c.next[(a << 1) | 1]);
        assert!(holds(&hold()));
        assert!(!holds(&plain()));
        let toggle = Cone {
            leaves: Vec::new(),
            next: vec![true, false],
        };
        assert!(!holds(&toggle));
    }
}
