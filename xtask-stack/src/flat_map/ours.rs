//! Our side of `bench flat-map`: the classes of the map netlist per module, the weights of the
//! modules (how many times each is instantiated below the top) and the attribution of the
//! inverters by what they read.

use std::collections::{BTreeMap, HashMap};

use sc_db::library::{PinDirection, PinUse};
use sc_db::{Design, LibSet, MasterRef, PortDir};

use crate::cell_class::{Class, ClassMap, Classes, Kind, kind_of};

/// The inverters of a module by what they read (the key is the reading, the value the count).
pub(crate) type Attribution = BTreeMap<&'static str, u64>;

/// The counts of one module of our netlist.
#[derive(Debug)]
pub(crate) struct ModuleSide {
    pub name: String,
    pub classes: Classes,
    pub attr: Attribution,
}

/// What drives a net.
#[derive(Clone, Copy, PartialEq)]
enum Drv {
    None,
    Port,
    Seq,
    Gate(u32),
    Other,
}

/// True for the name of an instance the writer made for a gate of the cover: `g<k>`, with any
/// `_` after it (a name clash). Any other library cell is one that the RTL instantiates.
fn is_gate_name(name: &str) -> bool {
    let rest = name.strip_prefix('g').unwrap_or("");
    let digits = rest.trim_end_matches('_');
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The key of a module port: module, name and bit.
type PortKey = (u32, u32, i32);

/// The classes and the inverter attribution of every live module, in module order.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the instances, pins and ports of the netlist"
)]
pub(crate) fn ours(design: &Design, libs: &LibSet) -> Vec<ModuleSide> {
    let map = ClassMap::standard();
    let n = design.insts.len();
    let mut kinds: Vec<Option<Kind>> = vec![None; n as usize];
    let mut pins_of = vec![0u64; n as usize];
    for p in 0..design.pins.len() {
        if *design.pins.alive.get(p) {
            pins_of[design.pins.inst.get(p).raw() as usize] += 1;
        }
    }
    let nm = design.modules.len() as usize;
    let mut classes: Vec<Classes> = vec![Classes::default(); nm];
    let mut attr: Vec<Attribution> = vec![Attribution::new(); nm];
    let mut cache: HashMap<u32, Kind> = HashMap::new();
    for i in 0..n {
        if !*design.insts.alive.get(i) {
            continue;
        }
        let MasterRef::LibCell(id) = *design.insts.master.get(i) else {
            continue;
        };
        let m = libs.master(id);
        let module = design.insts.parent.get(i).raw() as usize;
        let name_text = design.inst_name(i);
        let name: &str = &name_text;
        let kind = *cache.entry(id.raw()).or_insert_with(|| kind_of(m, map));
        let area = m.area_um2.unwrap_or(0.0);
        if matches!(kind, Kind::Comb(_)) && !is_gate_name(name) {
            // A cell of the RTL, whatever its function: its own line, never a gate of the map.
            classes[module].add_fixed(area, pins_of[i as usize]);
            kinds[i as usize] = Some(Kind::Tie);
        } else {
            classes[module].add(kind, area, pins_of[i as usize]);
            kinds[i as usize] = Some(kind);
        }
    }
    // The direction of every port of a module, to read the pins of an instance of it.
    let mut port_dir: HashMap<PortKey, PortDir> = HashMap::new();
    for p in 0..design.ports.len() {
        if *design.ports.alive.get(p) {
            port_dir.insert(
                (
                    design.ports.module.get(p).raw(),
                    design.ports.name.get(p).raw(),
                    *design.ports.bit.get(p),
                ),
                *design.ports.dir.get(p),
            );
        }
    }
    // Drivers and readers of every net.
    let nn = design.nets.len() as usize;
    let mut driver = vec![Drv::None; nn];
    let mut readers_other = vec![0u32; nn];
    let mut readers_sink = vec![0u32; nn];
    let mut inv_in: BTreeMap<u32, (usize, Option<usize>)> = BTreeMap::new();
    for p in 0..design.pins.len() {
        if !*design.pins.alive.get(p) {
            continue;
        }
        let Some(net) = *design.pins.net.get(p) else {
            continue;
        };
        let net = net.raw() as usize;
        let inst32 = design.pins.inst.get(p).raw();
        let inst = inst32 as usize;
        let id = match *design.insts.master.get(inst32) {
            MasterRef::LibCell(id) => id,
            MasterRef::Module(callee) => {
                // An instance of a module: the port of the callee says whether the pin reads
                // or drives the net.
                let key = (
                    callee.raw(),
                    design.pins.port.get(p).raw(),
                    *design.pins.bit.get(p),
                );
                let dir = port_dir.get(&key).copied().unwrap_or(PortDir::Input);
                if matches!(dir, PortDir::Output | PortDir::Inout) {
                    driver[net] = Drv::Other;
                }
                if matches!(dir, PortDir::Input | PortDir::Inout) {
                    readers_other[net] += 1;
                    readers_sink[net] += 1;
                }
                continue;
            }
        };
        let master = libs.master(id);
        let name: &str = design.names.get(design.pins.port.get(p).raw());
        let Some(pin) = master.pins.iter().find(|q| q.name == name) else {
            continue;
        };
        if pin.use_ != PinUse::Signal {
            continue;
        }
        let kind = kinds[inst];
        match pin.direction {
            PinDirection::Output => {
                driver[net] = match kind {
                    Some(Kind::Seq) => Drv::Seq,
                    Some(Kind::Comb(_)) => Drv::Gate(inst32),
                    _ => Drv::Other,
                };
                if kind == Some(Kind::Comb(Class::Inverter)) {
                    inv_in.entry(inst32).or_insert((usize::MAX, None)).1 = Some(net);
                }
            }
            PinDirection::Input => {
                if kind == Some(Kind::Comb(Class::Inverter)) {
                    inv_in.entry(inst32).or_insert((usize::MAX, None)).0 = net;
                } else {
                    readers_other[net] += 1;
                    if !matches!(kind, Some(Kind::Comb(_))) {
                        readers_sink[net] += 1;
                    }
                }
            }
            PinDirection::Inout | PinDirection::Internal => {}
        }
    }
    for p in 0..design.ports.len() {
        if !*design.ports.alive.get(p) {
            continue;
        }
        let Some(net) = design.ports.net_of(sc_core::id::PortId::new(p)) else {
            continue;
        };
        let net = net.raw() as usize;
        match *design.ports.dir.get(p) {
            PortDir::Input => driver[net] = Drv::Port,
            PortDir::Output => {
                readers_other[net] += 1;
                readers_sink[net] += 1;
            }
            PortDir::Inout => {}
        }
    }
    for (inst, (input, output)) in inv_in {
        if input == usize::MAX {
            continue;
        }
        let key = match driver[input] {
            Drv::Seq => "flop output",
            Drv::Port => "module input port",
            Drv::Gate(g) if kinds[g as usize] == Some(Kind::Comb(Class::Inverter)) => {
                "another inverter"
            }
            Drv::Gate(_) if readers_other[input] > 0 => "gate also read by a non-inverter",
            Drv::Gate(_) => "gate read only through inverters",
            _ => "other source",
        };
        let module = design.insts.parent.get(inst).raw() as usize;
        *attr[module].entry(key).or_default() += 1;
        if output.is_some_and(|o| readers_sink[o] > 0) {
            *attr[module]
                .entry("(of these, drives a flop pin, port or module pin)")
                .or_default() += 1;
        }
    }
    (0..design.modules.len())
        .filter(|&m| *design.modules.alive.get(m))
        .map(|m| ModuleSide {
            name: design
                .names
                .get(design.modules.name.get(m).raw())
                .to_string(),
            classes: std::mem::take(&mut classes[m as usize]),
            attr: std::mem::take(&mut attr[m as usize]),
        })
        .collect()
}

/// How many times each module is instantiated below the top: the top (or every module that
/// nothing instantiates) once, any other module the sum over its instances of the count of the
/// module that holds the instance. A module nothing reaches from a root has no entry.
pub(crate) fn instance_counts(design: &Design) -> BTreeMap<String, u64> {
    let nm = design.modules.len() as usize;
    let mut parents: Vec<Vec<u32>> = vec![Vec::new(); nm];
    for i in 0..design.insts.len() {
        if !*design.insts.alive.get(i) {
            continue;
        }
        if let MasterRef::Module(callee) = *design.insts.master.get(i) {
            parents[callee.raw() as usize].push(design.insts.parent.get(i).raw());
        }
    }
    let mut memo: Vec<Option<u64>> = vec![None; nm];
    let mut out = BTreeMap::new();
    for m in 0..design.modules.len() {
        if *design.modules.alive.get(m) {
            let c = count(m as usize, &parents, &mut memo);
            out.insert(
                design
                    .names
                    .get(design.modules.name.get(m).raw())
                    .to_string(),
                c,
            );
        }
    }
    out
}

/// The count of module `m`: 1 for a module nothing instantiates, else the sum over its instances
/// of the count of the module that holds the instance. The hierarchy is acyclic (a loop would
/// not elaborate); a module met again while it is being counted counts 0 to stay finite.
fn count(m: usize, parents: &[Vec<u32>], memo: &mut Vec<Option<u64>>) -> u64 {
    if let Some(c) = memo[m] {
        return c;
    }
    let c = if parents[m].is_empty() {
        1
    } else {
        memo[m] = Some(0);
        parents[m]
            .iter()
            .map(|&p| count(p as usize, parents, memo))
            .sum()
    };
    memo[m] = Some(c);
    c
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    const NETLIST: &str = "module sub(a, y); input a; output y; assign y = a; endmodule
module top(a, b, o, p, q, r);
  input a, b; output o, p, q, r;
  wire n;
  sky130_fd_sc_hd__nand2_1 g0 (.A(a), .B(b), .Y(n));
  sky130_fd_sc_hd__inv_1 g1 (.A(n), .Y(o));
  sky130_fd_sc_hd__and2_1 x_and (.A(a), .B(b), .X(r));
  sub u1 (.a(n), .y(p));
  sub u2 (.a(n), .y(q));
endmodule
";

    fn load() -> (Vec<ModuleSide>, BTreeMap<String, u64>) {
        use crate::cell_class::testlib::sky130_libset;
        let libs = sky130_libset();
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        t.set_libs(libs.clone()).unwrap();
        let _ = t.commit("libs");
        let (netlist, _) = sc_verilog::read(NETLIST.as_bytes(), "t.v").unwrap();
        let mut t = db.begin();
        sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
        let _ = t.commit("read");
        let snap = db.snapshot();
        (ours(&snap.design, &libs), instance_counts(&snap.design))
    }

    /// The gate `g0` drives the inverter, the output of the cell `x_and` and the input of two
    /// instances of a module. A module pin that reads must not make the net "driven by a
    /// module": the inverter reads a gate that something else also reads.
    #[test]
    fn a_gate_that_feeds_a_submodule_input_is_still_a_gate_for_its_inverter() {
        let (sides, _) = load();
        let top = sides.iter().find(|s| s.name == "top").unwrap();
        assert_eq!(
            top.attr.get("gate also read by a non-inverter"),
            Some(&1),
            "{:?}",
            top.attr
        );
        assert_eq!(top.attr.get("other source"), None, "{:?}", top.attr);
    }

    /// A library cell that the RTL names is no gate of the map: its own line, outside the classes.
    #[test]
    fn an_rtl_cell_is_counted_apart_from_the_gates() {
        let (sides, weights) = load();
        let top = sides.iter().find(|s| s.name == "top").unwrap();
        assert_eq!(top.classes.fixed.count, 1);
        assert_eq!(top.classes.of(Class::AndOr).count, 0);
        assert_eq!(top.classes.of(Class::NandNor).count, 1);
        assert_eq!(top.classes.of(Class::Inverter).count, 1);
        // The weights: `top` once, `sub` twice.
        assert_eq!(weights["top"], 1);
        assert_eq!(weights["sub"], 2);
    }

    #[test]
    fn gate_names_are_g_digits_with_underscores() {
        assert!(is_gate_name("g0"));
        assert!(is_gate_name("g123_"));
        assert!(!is_gate_name("g"));
        assert!(!is_gate_name("u_icg"));
        assert!(!is_gate_name("g1x"));
        assert!(!is_gate_name("q_reg"));
    }
}
