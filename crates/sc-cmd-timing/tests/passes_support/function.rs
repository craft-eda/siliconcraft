//! The function check of a netlist case: the netlist before and after a command give the same
//! values at every observed point for every value of the free points, by exhaustive
//! simulation of the Liberty truth tables.
//!
//! A free point is an input port or the output pin of a sequential cell (named by instance and
//! pin). An observed point is an output port or an input pin of a sequential cell. The netlist
//! is flat (the top module only), and a cell function is a truth table; anything else is an
//! error of the check, never a pass. At most `MAX_FREE` free points.

use std::collections::BTreeMap;

use sc_core::id::{InstId, NetId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::{FnVar, Function, PinDirection};
use sc_db::{Design, MasterRef, PortDir};

const MAX_FREE: usize = 20;

/// The driver of a net.
#[derive(Clone, Copy)]
enum Source {
    /// An input port, by free-point number.
    Free(usize),
    /// A combinational cell output: the instance and the pin index of its master.
    Cell(InstId, u16),
    Constant(bool),
}

/// The netlist as the check reads it.
struct Flat<'a> {
    d: &'a Design,
    /// The net each net is joined to through the ports of module instances (its root).
    root: Vec<u32>,
    /// The driver of each net.
    source: BTreeMap<u32, Source>,
    /// The free points by name.
    free: Vec<String>,
    /// The observed points by name: the net.
    observed: BTreeMap<String, NetId>,
}

/// The root of each net: nets that a port of a module instance joins to the net of the pin are
/// one.
fn roots(d: &Design) -> Vec<u32> {
    fn find(up: &mut [u32], mut x: u32) -> u32 {
        while up[x as usize] != x {
            up[x as usize] = up[up[x as usize] as usize];
            x = up[x as usize];
        }
        x
    }
    let mut up: Vec<u32> = (0..d.nets.len()).collect();
    for i in 0..d.insts.len() {
        let inst = InstId::new(i);
        if !d.insts.is_alive(inst) {
            continue;
        }
        let MasterRef::Module(sub) = *d.insts.master.get(i) else {
            continue;
        };
        for p in d.pins_of(inst) {
            let Some(n) = *d.pins.net.get(p.raw()) else {
                continue;
            };
            let (name, bit) = (*d.pins.port.get(p.raw()), d.pins.bit_of(p));
            for q in 0..d.ports.len() {
                let id = PortId::new(q);
                if *d.ports.alive.get(q)
                    && *d.ports.module.get(q) == sub
                    && *d.ports.name.get(q) == name
                    && d.ports.bit_of(id) == bit
                    && let Some(m) = d.ports.net_of(id)
                {
                    let (a, b) = (find(&mut up, n.raw()), find(&mut up, m.raw()));
                    up[a as usize] = b;
                }
            }
        }
    }
    (0..d.nets.len()).map(|x| find(&mut up, x)).collect()
}

fn lib_cell(
    d: &Design,
    i: u32,
) -> Result<(sc_core::id::LibCellId, &sc_db::library::Master), String> {
    let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
        return Err("the netlist is not flat".to_owned());
    };
    let libs = d.libs.as_deref().ok_or("no library")?;
    Ok((c, libs.master(c)))
}

fn pin_name(d: &Design, p: u32) -> &str {
    d.name(*d.pins.port.get(p))
}

impl<'a> Flat<'a> {
    fn new(d: &'a Design) -> Result<Flat<'a>, String> {
        let mut f = Flat {
            d,
            root: roots(d),
            source: BTreeMap::new(),
            free: Vec::new(),
            observed: BTreeMap::new(),
        };
        for p in 0..d.ports.len() {
            let id = PortId::new(p);
            if !*d.ports.alive.get(p) || d.top.is_some_and(|t| *d.ports.module.get(p) != t) {
                continue;
            }
            let Some(net) = d.ports.net_of(id) else {
                continue;
            };
            let name = d.name(*d.ports.name.get(p)).to_owned();
            match *d.ports.dir.get(p) {
                PortDir::Input => {
                    f.source
                        .insert(f.root[net.raw() as usize], Source::Free(f.free.len()));
                    f.free.push(name);
                }
                PortDir::Output => {
                    f.observed.insert(format!("port {name}"), net);
                }
                PortDir::Inout => return Err(format!("port `{name}` is bidirectional")),
            }
        }
        for i in 0..d.insts.len() {
            if !d.insts.is_alive(InstId::new(i)) {
                continue;
            }
            if matches!(*d.insts.master.get(i), MasterRef::Module(_)) {
                continue;
            }
            let (_, m) = lib_cell(d, i)?;
            let parent = *d.insts.parent.get(i);
            let name = if Some(parent) == d.top {
                d.name(*d.insts.name.get(i)).to_owned()
            } else {
                format!(
                    "{}/{}",
                    d.name(*d.modules.name.get(parent.raw())),
                    d.name(*d.insts.name.get(i))
                )
            };
            for p in d.pins_of(InstId::new(i)) {
                let Some(net) = *d.pins.net.get(p.raw()) else {
                    continue;
                };
                let pn = pin_name(d, p.raw());
                let idx = m
                    .pins
                    .iter()
                    .position(|q| q.name == pn)
                    .ok_or_else(|| format!("`{name}` has no pin `{pn}`"))?;
                let dir = m.pins[idx].direction;
                if dir == PinDirection::Output {
                    let src = if m.seq.is_some() {
                        f.free.push(format!("{name}/{pn}"));
                        Source::Free(f.free.len() - 1)
                    } else {
                        Source::Cell(
                            InstId::new(i),
                            u16::try_from(idx).map_err(|e| e.to_string())?,
                        )
                    };
                    if f.source.insert(f.root[net.raw() as usize], src).is_some() {
                        return Err(format!("net of `{name}/{pn}` has two drivers"));
                    }
                } else if m.seq.is_some() && dir == PinDirection::Input {
                    f.observed.insert(format!("{name}/{pn}"), net);
                }
            }
        }
        for n in 0..d.nets.len() {
            let id = NetId::new(n);
            if d.nets.is_alive(id)
                && let Some(v) = d.nets.constant_of(id)
            {
                f.source
                    .entry(f.root[n as usize])
                    .or_insert(Source::Constant(v));
            }
        }
        Ok(f)
    }

    /// The value of `net` for the values `vals` of the free points.
    fn value(&self, net: NetId, vals: u32, memo: &mut BTreeMap<u32, bool>) -> Result<bool, String> {
        let net = NetId::new(self.root[net.raw() as usize]);
        if let Some(v) = memo.get(&net.raw()) {
            return Ok(*v);
        }
        let v = match self.source.get(&net.raw()) {
            None => {
                return Err(format!(
                    "net `{}` has no driver",
                    self.d.name(*self.d.nets.name.get(net.raw()))
                ));
            }
            Some(Source::Constant(v)) => *v,
            Some(Source::Free(k)) => (vals >> k) & 1 == 1,
            Some(Source::Cell(inst, out)) => self.cell(*inst, *out, vals, memo)?,
        };
        memo.insert(net.raw(), v);
        Ok(v)
    }

    fn cell(
        &self,
        inst: InstId,
        out: u16,
        vals: u32,
        memo: &mut BTreeMap<u32, bool>,
    ) -> Result<bool, String> {
        let (_, m) = lib_cell(self.d, inst.raw())?;
        let name = self.d.name(*self.d.insts.name.get(inst.raw()));
        let Some(Function::TruthTable { vars, bits }) = &m.pins[usize::from(out)].function else {
            return Err(format!("`{name}` has no truth table for its output"));
        };
        let mut row = 0u32;
        for (k, v) in vars.iter().enumerate() {
            let FnVar::Pin(pin) = v else {
                return Err(format!("`{name}` has a state variable"));
            };
            let pn = &m.pins[usize::from(*pin)].name;
            let net = self
                .d
                .pins_of(inst)
                .into_iter()
                .find(|p| pin_name(self.d, p.raw()) == pn)
                .and_then(|p| *self.d.pins.net.get(p.raw()))
                .ok_or_else(|| format!("input `{name}/{pn}` is not connected"))?;
            if self.value(net, vals, memo)? {
                row |= 1 << k;
            }
        }
        Ok((bits >> row) & 1 == 1)
    }

    /// The observed values for `vals`.
    fn observe(&self, vals: u32) -> Result<BTreeMap<&str, bool>, String> {
        let mut memo = BTreeMap::new();
        self.observed
            .iter()
            .map(|(k, n)| Ok((k.as_str(), self.value(*n, vals, &mut memo)?)))
            .collect()
    }
}

/// `Ok` when `after` gives at every observed point the value that `before` gives, for every
/// value of the free points.
pub(crate) fn same_function(before: &Design, after: &Design) -> Result<(), String> {
    let (b, a) = (Flat::new(before)?, Flat::new(after)?);
    let (mut bf, mut af) = (b.free.clone(), a.free.clone());
    bf.sort();
    af.sort();
    if bf != af {
        return Err(format!("the free points differ: {bf:?} and {af:?}"));
    }
    if b.free.len() > MAX_FREE {
        return Err(format!(
            "{} free points; the check takes {MAX_FREE}",
            b.free.len()
        ));
    }
    // The free points of `after` in the order of `before`.
    let order: Vec<usize> = b
        .free
        .iter()
        .map(|n| a.free.iter().position(|m| m == n).unwrap_or(0))
        .collect();
    for vals in 0..(1u32 << b.free.len()) {
        let mut avals = 0u32;
        for (k, &j) in order.iter().enumerate() {
            avals |= ((vals >> k) & 1) << j;
        }
        let (x, y) = (b.observe(vals)?, a.observe(avals)?);
        if x != y {
            let first = x.iter().find(|(k, v)| y.get(*k) != Some(v));
            return Err(format!(
                "values {vals:#b} of {bf:?}: `{}` differs (or is missing after)",
                first.map_or("?", |(k, _)| *k)
            ));
        }
    }
    Ok(())
}
