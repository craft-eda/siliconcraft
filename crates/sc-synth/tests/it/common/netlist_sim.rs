//! A functional check of a written netlist, for tests only.
//!
//! [`check`] reads a design (the written one, or the same design read back from its Verilog) and
//! compares every module with the Bit IR it was made from, on 64 fixed patterns:
//!
//! - the cells are evaluated from the Liberty functions of their masters, never from the
//!   cover, so a wrong pin, a wrong net or a name clash that joins two nets shows up;
//! - flops, latches, clock gates, fixed cells and instances of modules are cut points: the net
//!   on their output pin takes the pattern of the Bit IR node;
//! - each output port, each input pin of a cell with a binding (the `SeqBinding` literals, the
//!   pins of fixed cells, instances and tri-state cells) must hold the value of the literal it
//!   is bound to;
//! - a net with two drivers is an error.
//!
//! [`pin_sets`] lists the pins that share a net, for comparing a design with its read-back.

#![allow(
    dead_code,
    clippy::too_many_lines,
    reason = "a test helper that not every test file uses"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::{BModuleId, BPortId, BitIr, BitPortDir, CellId, Lit, NodeId, NodeKind};
use sc_core::id::{InstId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_core::reg_name::make as reg_name;
use sc_db::library::{FnVar, Function, PinDirection};
use sc_db::{Design, LibSet, MasterRef, PortDir};
use sc_synth::SeqMap;

type Res<T> = Result<T, String>;

fn mix(x: u64) -> u64 {
    let mut x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The 64 patterns of a cut point.
fn leaf(n: NodeId) -> u64 {
    mix(u64::from(n.raw()) ^ 0x5EED_0000_0000)
}

/// The value of a literal of the Bit IR.
fn bv(ir: &BitIr, l: Lit, memo: &mut BTreeMap<u32, u64>) -> u64 {
    let n = l.node();
    let v = if let Some(v) = memo.get(&n.raw()) {
        *v
    } else {
        let v = match ir.node_kind(n) {
            NodeKind::Const0 => 0,
            NodeKind::And => {
                let [a, b] = ir.fanins(n);
                bv(ir, a, memo) & bv(ir, b, memo)
            }
            NodeKind::Xor => {
                let [a, b] = ir.fanins(n);
                bv(ir, a, memo) ^ bv(ir, b, memo)
            }
            _ => leaf(n),
        };
        memo.insert(n.raw(), v);
        v
    };
    if l.is_compl() { !v } else { v }
}

/// The value of a library function over the pin values `get`.
fn eval_fn(f: &Function, get: &dyn Fn(FnVar) -> Option<u64>) -> Option<u64> {
    match f {
        Function::TruthTable { vars, bits } => {
            let vals: Option<Vec<u64>> = vars.iter().map(|v| get(*v)).collect();
            let vals = vals?;
            let mut out = 0;
            for row in 0..(1_u32 << vals.len()) {
                if bits >> row & 1 == 1 {
                    let mut t = !0_u64;
                    for (i, v) in vals.iter().enumerate() {
                        t &= if row >> i & 1 == 1 { *v } else { !*v };
                    }
                    out |= t;
                }
            }
            Some(out)
        }
        Function::Aig(a) => {
            let mut node: Vec<u64> = vec![0];
            for v in &a.vars {
                node.push(get(*v)?);
            }
            let lit = |node: &[u64], l: u32| {
                let v = node[(l >> 1) as usize];
                if l & 1 == 1 { !v } else { v }
            };
            for [x, y] in &a.ands {
                let v = lit(&node, *x) & lit(&node, *y);
                node.push(v);
            }
            Some(lit(&node, a.output))
        }
    }
}

struct PinRow {
    name: String,
    bit: Option<i32>,
    net: Option<NetId>,
}

struct View<'a> {
    d: &'a Design,
    libs: &'a LibSet,
    pins: BTreeMap<u32, Vec<PinRow>>,
}

impl<'a> View<'a> {
    fn new(d: &'a Design, libs: &'a LibSet) -> View<'a> {
        let mut pins: BTreeMap<u32, Vec<PinRow>> = BTreeMap::new();
        for p in 0..d.pins.inst.len() {
            if !*d.pins.alive.get(p) {
                continue;
            }
            pins.entry(d.pins.inst.get(p).raw())
                .or_default()
                .push(PinRow {
                    name: d.name(*d.pins.port.get(p)).to_owned(),
                    bit: d.pins.bit_of(sc_core::id::PinId::new(p)),
                    net: *d.pins.net.get(p),
                });
        }
        View { d, libs, pins }
    }

    fn module(&self, name: &str) -> Res<ModuleId> {
        (0..self.d.modules.len())
            .filter(|&i| *self.d.modules.alive.get(i))
            .find(|&i| self.d.name(*self.d.modules.name.get(i)) == name)
            .map(ModuleId::new)
            .ok_or_else(|| format!("the design has no module {name}"))
    }

    fn net_text(&self, n: NetId) -> String {
        let name = self.d.name(*self.d.nets.name.get(n.raw()));
        match self.d.nets.bit_of(n) {
            Some(b) => format!("{name}[{b}]"),
            None => name.to_owned(),
        }
    }

    /// The net on a pin of an instance, by pin name (and bit for a module pin).
    fn pin_net(&self, inst: InstId, name: &str, bit: Option<i32>) -> Res<NetId> {
        self.pins
            .get(&inst.raw())
            .into_iter()
            .flatten()
            .find(|p| p.name == name && p.bit == bit)
            .and_then(|p| p.net)
            .ok_or_else(|| {
                format!(
                    "instance {} has no connected pin {name}",
                    self.d.name(*self.d.insts.name.get(inst.raw()))
                )
            })
    }
}

/// A port of a module: name, bit, direction and net.
struct PortRow {
    name: String,
    bit: Option<i32>,
    dir: PortDir,
    net: Option<NetId>,
}

fn ports_of(v: &View, m: ModuleId) -> Vec<PortRow> {
    let d = v.d;
    (0..d.ports.len())
        .filter(|&i| *d.ports.alive.get(i) && *d.ports.module.get(i) == m)
        .map(|i| {
            let id = sc_core::id::PortId::new(i);
            PortRow {
                name: d.name(*d.ports.name.get(i)).to_owned(),
                bit: d.ports.bit_of(id),
                dir: *d.ports.dir.get(i),
                net: d.ports.net_of(id),
            }
        })
        .collect()
}

/// The bit of a Bit IR port bit as the design names it: scalar when the port is one bit 0.
fn design_bit(ir: &BitIr, m: BModuleId, name: &str, bit: u32) -> Option<i32> {
    let same: Vec<_> = ir
        .ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|i| ir.str(i.name) == name)
        .map(|i| (i.bit, i.vector))
        .collect();
    if same.len() == 1 && bit == 0 && !same[0].1 {
        None
    } else {
        i32::try_from(bit).ok()
    }
}

fn port_text(name: &str, bit: Option<i32>) -> String {
    bit.map_or(name.to_owned(), |b| format!("{name}[{b}]"))
}

/// Checks every module of `ir` against the design `d`. `ir` is the Bit IR the netlist was made
/// from (after the sequential mapping) and `seq` the bindings of its elements.
///
/// # Errors
/// A text that names the module and the first difference.
pub fn check(ir: &BitIr, seq: &SeqMap, libs: &LibSet, d: &Design) -> Res<()> {
    let v = View::new(d, libs);
    for m in ir.modules() {
        check_module(ir, m, seq, &v).map_err(|e| format!("module {}: {e}", ir.module_name(m)))?;
    }
    Ok(())
}

/// The instance of an element: its `_reg` name, with `_` added after `_reg` (before trailing
/// selectors) where a port, net or RTL instance of the module took that name.
fn reg_instance(
    insts: &BTreeMap<String, InstId>,
    reserved: &BTreeSet<String>,
    element: &str,
) -> String {
    let mut name = reg_name(element);
    while (!insts.contains_key(&name) || reserved.contains(&name))
        && name.len() < 200
        && insts.keys().any(|k| {
            !reserved.contains(k) && sc_core::reg_name::element(k).as_deref() == Some(element)
        })
    {
        name = sc_core::reg_name::clash(&name);
    }
    name
}

fn check_module(ir: &BitIr, m: BModuleId, seq: &SeqMap, v: &View) -> Res<()> {
    let d = v.d;
    let libs = v.libs;
    let dm = v.module(ir.module_name(m))?;
    let ports = ports_of(v, dm);
    let port_net = |name: &str, bit: u32| -> Res<NetId> {
        let want = design_bit(ir, m, name, bit);
        ports
            .iter()
            .find(|p| p.name == name && p.bit == want)
            .and_then(|p| p.net)
            .ok_or_else(|| format!("port {} is not connected", port_text(name, want)))
    };
    let insts: BTreeMap<String, InstId> = (0..d.insts.name.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == dm)
        .map(|i| (d.name(*d.insts.name.get(i)).to_owned(), InstId::new(i)))
        .collect();

    // One name scope: no net, port or instance shares a name with an instance.
    for i in 0..d.nets.len() {
        if *d.nets.alive.get(i) && *d.nets.parent.get(i) == dm {
            let net = d.name(*d.nets.name.get(i));
            if insts.contains_key(net) {
                return Err(format!("net and instance share the name {net}"));
            }
        }
    }
    for p in &ports {
        if insts.contains_key(&p.name) {
            return Err(format!("port and instance share the name {}", p.name));
        }
    }

    // One driver for every net.
    let mut drivers: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for p in &ports {
        if let (PortDir::Input | PortDir::Inout, Some(n)) = (p.dir, p.net) {
            drivers
                .entry(n.raw())
                .or_default()
                .push(format!("input port {}", port_text(&p.name, p.bit)));
        }
    }
    for (name, &inst) in &insts {
        let rows = v.pins.get(&inst.raw()).into_iter().flatten();
        for row in rows {
            let Some(net) = row.net else { continue };
            let is_out = match *d.insts.master.get(inst.raw()) {
                MasterRef::LibCell(c) => libs
                    .master(c)
                    .pins
                    .iter()
                    .find(|p| p.name == row.name)
                    .is_some_and(|p| p.direction == PinDirection::Output),
                MasterRef::Module(cm) => ports_of(v, cm)
                    .iter()
                    .any(|p| p.name == row.name && p.bit == row.bit && p.dir == PortDir::Output),
            };
            if is_out {
                drivers
                    .entry(net.raw())
                    .or_default()
                    .push(format!("pin {} of {name}", row.name));
            }
        }
    }
    for (net, who) in &drivers {
        if who.len() > 1 {
            return Err(format!(
                "net {} has {} drivers: {}",
                v.net_text(NetId::new(*net)),
                who.len(),
                who.join(", ")
            ));
        }
    }

    // The cut points take the patterns of their nodes.
    let mut vals: BTreeMap<u32, u64> = BTreeMap::new();
    for i in 0..d.nets.len() {
        if *d.nets.alive.get(i)
            && *d.nets.parent.get(i) == dm
            && let Some(c) = d.nets.constant_of(NetId::new(i))
        {
            vals.insert(i, if c { !0 } else { 0 });
        }
    }
    let reserved: BTreeSet<String> = ir
        .cells_of(m)
        .into_iter()
        .filter(|&c| ir.cell_kind(c) == sc_bit::CellKind::Fixed)
        .map(|c| ir.str(ir.cell_name(c)).to_owned())
        .chain(
            ir.insts_of(m)
                .into_iter()
                .map(|i| ir.str(ir.inst_name(i)).to_owned()),
        )
        .collect();
    let mut leaf_names: BTreeSet<String> = BTreeSet::new();
    let set = |vals: &mut BTreeMap<u32, u64>, net: NetId, n: NodeId| -> Res<()> {
        if let Some(old) = vals.insert(net.raw(), leaf(n))
            && old != leaf(n)
        {
            return Err(format!("net {} carries two sources", v.net_text(net)));
        }
        Ok(())
    };
    for n in ir.nodes_of(m) {
        match ir.node_kind(n) {
            NodeKind::Input => {
                let info = ir.port_info(BPortId::new(ir.fanins(n)[0].raw()));
                let net = port_net(ir.str(info.name), info.bit)?;
                set(&mut vals, net, n)?;
            }
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                let s = ir.seq_of(n).ok_or("a sequential node has no element")?;
                let name = reg_instance(&insts, &reserved, ir.str(ir.seq_name(s)));
                let b = seq.binding(s).ok_or(format!("{name} has no binding"))?;
                let inst = *insts.get(&name).ok_or(format!("no instance {name}"))?;
                let pin = &libs.master(b.cell).pins[usize::from(b.q)].name;
                set(&mut vals, v.pin_net(inst, pin, None)?, n)?;
                leaf_names.insert(name);
            }
            NodeKind::CellOut => {
                let [cell, k] = ir.fanins(n).map(Lit::raw);
                let cell = CellId::new(cell);
                let name = ir.str(ir.cell_name(cell)).to_owned();
                let inst = *insts.get(&name).ok_or(format!("no instance {name}"))?;
                let pin_idx = ir.cell_master_pins(cell).1[k as usize];
                let pin = &libs.master(ir.cell_libcell(cell)).pins[usize::from(pin_idx)].name;
                set(&mut vals, v.pin_net(inst, pin, None)?, n)?;
                leaf_names.insert(name);
            }
            NodeKind::InstOut => {
                let [i, k] = ir.fanins(n).map(Lit::raw);
                let inst = sc_bit::BInstId::new(i);
                let name = ir.str(ir.inst_name(inst)).to_owned();
                let id = *insts.get(&name).ok_or(format!("no instance {name}"))?;
                let callee = ir.inst_callee(inst);
                let info = ir
                    .ports_of(callee)
                    .into_iter()
                    .map(|p| ir.port_info(p))
                    .filter(|i| i.dir == BitPortDir::Out)
                    .nth(k as usize)
                    .ok_or("an instance output has no port")?;
                let pname = ir.str(info.name);
                let bit = design_bit(ir, callee, pname, info.bit);
                set(&mut vals, v.pin_net(id, pname, bit)?, n)?;
                leaf_names.insert(name);
            }
            _ => {}
        }
    }
    for c in ir.cells_of(m) {
        leaf_names.insert(ir.str(ir.cell_name(c)).to_owned());
    }
    for i in ir.insts_of(m) {
        leaf_names.insert(ir.str(ir.inst_name(i)).to_owned());
    }

    // The gates, from the Liberty functions.
    let mut gates: Vec<(String, InstId)> = Vec::new();
    for (name, &inst) in &insts {
        if !leaf_names.contains(name)
            && matches!(*d.insts.master.get(inst.raw()), MasterRef::LibCell(_))
        {
            gates.push((name.clone(), inst));
        }
    }
    let mut done: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut progress = false;
        for (name, inst) in &gates {
            if done.contains(name) {
                continue;
            }
            let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
                continue;
            };
            let master = libs.master(c);
            let get = |var: FnVar| -> Option<u64> {
                let FnVar::Pin(p) = var else { return None };
                let net = v
                    .pin_net(*inst, &master.pins[usize::from(p)].name, None)
                    .ok()?;
                vals.get(&net.raw()).copied()
            };
            let mut outs = Vec::new();
            let mut ready = true;
            for pin in master
                .pins
                .iter()
                .filter(|p| p.direction == PinDirection::Output)
            {
                let Some(f) = &pin.function else { continue };
                match eval_fn(f, &get) {
                    Some(x) => outs.push((pin.name.clone(), x)),
                    None => ready = false,
                }
            }
            if ready {
                for (pin, x) in outs {
                    if let Ok(net) = v.pin_net(*inst, &pin, None) {
                        vals.insert(net.raw(), x);
                    }
                }
                done.insert(name.clone());
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    if let Some((name, _)) = gates.iter().find(|(n, _)| !done.contains(n)) {
        return Err(format!(
            "gate {name} has an input that nothing drives, or sits on a loop"
        ));
    }

    let mut memo = BTreeMap::new();
    let net_val = |net: NetId| -> Res<u64> {
        vals.get(&net.raw())
            .copied()
            .ok_or_else(|| format!("net {} has no value", v.net_text(net)))
    };
    let pin_val = |inst: InstId, pin: &str, bit: Option<i32>| -> Res<u64> {
        net_val(v.pin_net(inst, pin, bit)?)
    };
    let same = |what: String, got: u64, want: u64| -> Res<()> {
        if got == want {
            Ok(())
        } else {
            Err(format!(
                "{what} differs from the Bit IR on patterns {:#x}",
                got ^ want
            ))
        }
    };

    // Output ports.
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir == BitPortDir::Out {
            let name = ir.str(info.name);
            let got = net_val(port_net(name, info.bit)?)?;
            let want = bv(ir, Lit::from_raw(info.driver), &mut memo);
            same(format!("output port {name}[{}]", info.bit), got, want)?;
        }
    }
    // Flops, latches and clock gates: the pins are the bound literals.
    for n in ir.nodes_of(m) {
        let Some(s) = ir.seq_of(n) else { continue };
        let name = reg_instance(&insts, &reserved, ir.str(ir.seq_name(s)));
        let b = seq.binding(s).ok_or(format!("{name} has no binding"))?;
        let inst = insts[&name];
        for pb in &b.pins {
            let pin = &libs.master(b.cell).pins[usize::from(pb.pin)].name;
            let want = bv(ir, pb.lit, &mut memo);
            same(
                format!("pin {pin} of {name}"),
                pin_val(inst, pin, None)?,
                want,
            )?;
        }
    }
    // Fixed cells.
    for c in ir.cells_of(m) {
        let name = ir.str(ir.cell_name(c)).to_owned();
        let inst = insts[&name];
        let master = libs.master(ir.cell_libcell(c));
        for (pin, lit) in ir.cell_master_pins(c).0.iter().zip(ir.cell_inputs(c)) {
            let pname = &master.pins[usize::from(*pin)].name;
            let want = bv(ir, lit, &mut memo);
            same(
                format!("pin {pname} of {name}"),
                pin_val(inst, pname, None)?,
                want,
            )?;
        }
    }
    // Instances of modules.
    for i in ir.insts_of(m) {
        let name = ir.str(ir.inst_name(i)).to_owned();
        let inst = insts[&name];
        let callee = ir.inst_callee(i);
        let ins = ir
            .ports_of(callee)
            .into_iter()
            .map(|p| ir.port_info(p))
            .filter(|i| i.dir == BitPortDir::In);
        for (info, lit) in ins.zip(ir.inst_inputs(i)) {
            let pname = ir.str(info.name);
            let bit = design_bit(ir, callee, pname, info.bit);
            let want = bv(ir, lit, &mut memo);
            same(
                format!("pin {} of {name}", port_text(pname, bit)),
                pin_val(inst, pname, bit)?,
                want,
            )?;
        }
    }
    // Tri-state ports: the cell drives the data while it is enabled.
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir != BitPortDir::TriOut {
            continue;
        }
        let t = sc_bit::TriId::new(info.driver);
        let name = ir.str(info.name);
        let text = port_text(name, design_bit(ir, m, name, info.bit));
        let inst = *insts
            .get(&format!("{text}_tri"))
            .ok_or(format!("no tri-state cell for {text}"))?;
        let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
            return Err("a tri-state cell is a module".into());
        };
        let master = libs.master(c);
        let out = master
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Output && p.three_state.is_some())
            .ok_or("the tri-state cell has no three-state output")?;
        let get = |var: FnVar| -> Option<u64> {
            let FnVar::Pin(p) = var else { return None };
            vals.get(
                &v.pin_net(inst, &master.pins[usize::from(p)].name, None)
                    .ok()?
                    .raw(),
            )
            .copied()
        };
        let z = eval_fn(
            out.three_state.as_ref().unwrap_or(&Function::TruthTable {
                vars: vec![],
                bits: 0,
            }),
            &get,
        )
        .ok_or("the three-state condition is undefined")?;
        let en = bv(ir, ir.tri_en(t), &mut memo);
        same(format!("three-state condition of {text}"), z, !en)?;
        let got = net_val(port_net(name, info.bit)?)?;
        let want = bv(ir, ir.tri_data(t), &mut memo);
        same(
            format!("tri-state port {text} while enabled"),
            got & en,
            want & en,
        )?;
    }
    Ok(())
}

/// The pins that share a net, as sets of `module/instance.pin`, over the whole design. A net
/// that is tied to a constant is one set for each module and value.
#[must_use]
pub fn pin_sets(d: &Design) -> BTreeSet<BTreeSet<String>> {
    let mut by_net: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for p in 0..d.pins.inst.len() {
        if !*d.pins.alive.get(p) {
            continue;
        }
        let Some(net) = *d.pins.net.get(p) else {
            continue;
        };
        let inst = *d.pins.inst.get(p);
        let module = *d.insts.parent.get(inst.raw());
        let mname = d.name(*d.modules.name.get(module.raw()));
        let class = match d.nets.constant_of(net) {
            Some(c) => format!("{mname}:const{}", u8::from(c)),
            None => format!("{mname}:net{}", net.raw()),
        };
        let pin = d.name(*d.pins.port.get(p));
        let bit = d
            .pins
            .bit_of(sc_core::id::PinId::new(p))
            .map_or(String::new(), |b| format!("[{b}]"));
        by_net.entry(class).or_default().insert(format!(
            "{mname}/{}.{pin}{bit}",
            d.name(*d.insts.name.get(inst.raw()))
        ));
    }
    by_net.into_values().collect()
}
