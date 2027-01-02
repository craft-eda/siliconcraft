//! The self-check of a netlist pass: what every load reads must not change.
//!
//! A load is an instance pin that its master does not drive (a pin of a cell that is not an
//! output, a pin of a module instance that is not an output port), a bidirectional pin that
//! the pick of `craft_db::pick_driver` did not take as the driver, and an output port of a module. Loads pair by name: module, instance and pin (or port), and the bit. Each load reads
//! its net, and a net is read as
//!
//! - a constant, when the net is marked constant or its one driver is a tie cell output
//!   (`Master::tie_output`: a cell with no signal input whose output is constant);
//! - else a source: its one driver, an instance output pin or an input port, keyed by module,
//!   instance, pin and the name of its master (so a driver whose cell was swapped for another
//!   is another source). A net with no driver is a source keyed by its own name, and a net with
//!   several drivers a source keyed by all of them.
//!
//! The patterns give every source a word of its own (`synth.self_check_patterns` of them; the
//! first is all zeros and the second all ones, so a constant against a source is always
//! found) and a constant its value. A load of the input must be in the result and read the
//! same word. Loads that only the result has (the pins a pass adds) are not compared: each
//! one reads what a source or a constant gives, and no load of the input depends on it.
//!
//! The check is of the connectivity, not of cell function: a cell is a source that keeps its
//! name and master, and its logic is never evaluated. A pass that changes a function without
//! changing a master or a connection is outside what it can see. Two loads of one name on a
//! side cannot be paired and are `SYN1606`.
//!
//! Cost: the table of loads of each side is made in parallel by chunks of nets (cut by pins and
//! ports), sorted by key, and the sides are compared in parallel by chunks of the input
//! table, so the work is the pins and ports of the design and the order of the output does not
//! depend on the thread count. Memory: `size_of::<Load>()` bytes (at most 64, asserted below)
//! per load, per side. The drivers are listed beside the loads, one row for each driving pin or
//! port, and checked for equal keys too.

use craft_api::diag::Diagnostic;
use craft_core::id::{ModuleId, NetId, PinId, PortId};
use craft_core::names::NameLookup;
use craft_db::{Csr, Design, LibSet, MasterRef, PortDir};
use craft_kernel::{Env, try_map};
use craft_pass::{Check, Mismatch};

use super::NetlistSubject;
use super::roles::constant_output;
use crate::codes::SYN1606;
use craft_db::{PinRole, PortDirs, Terminal, has_driver, pick_driver, pin_role, port_dirs};

const _: () = assert!(std::mem::size_of::<Load>() <= 64);

/// The check of a netlist pass, see the module documentation.
#[derive(Debug, Default, Clone, Copy)]
pub struct NetlistRefinement;

/// What a load reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Val {
    Const(bool),
    Src(u128),
}

/// A load that differs: its key and, when it is still there, the first pattern and the two values.
type Found = (u128, Option<(u32, Val, Val)>);

#[derive(Clone, Copy, Debug)]
enum At {
    Pin(PinId),
    Port(PortId),
}

#[derive(Clone, Copy, Debug)]
struct Load {
    key: u128,
    at: At,
    net: NetId,
    val: Val,
}

fn hash(parts: &[&[u8]]) -> u128 {
    let mut h = blake3::Hasher::new();
    for p in parts {
        h.update(&u64::try_from(p.len()).unwrap_or(u64::MAX).to_le_bytes());
        h.update(p);
    }
    let out = h.finalize();
    let b = out.as_bytes();
    let mut x = [0u8; 16];
    x.copy_from_slice(&b[..16]);
    u128::from_le_bytes(x)
}

fn bit_bytes(bit: Option<i32>) -> [u8; 5] {
    let mut b = [0u8; 5];
    if let Some(v) = bit {
        b[0] = 1;
        b[1..].copy_from_slice(&v.to_le_bytes());
    }
    b
}

/// A row number as `u32` (the tables number their rows with `u32`).
fn row_id(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// The nets of the design cut into runs of about `TARGET` pins and ports.
fn chunks(pins: &Csr, ports: &Csr<PortId>) -> Vec<(u32, u32)> {
    const TARGET: usize = 4096;
    let n = pins.rows();
    let mut out = Vec::new();
    let (mut start, mut cost) = (0usize, 0usize);
    for i in 0..n {
        cost += 1 + pins.row(i).len() + ports.row(i).len();
        if cost >= TARGET {
            out.push((row_id(start), row_id(i + 1)));
            start = i + 1;
            cost = 0;
        }
    }
    if start < n {
        out.push((row_id(start), row_id(n)));
    }
    out
}

fn module_name(d: &Design, m: ModuleId) -> &str {
    d.name(*d.modules.name.get(m.raw()))
}

/// The top ports of each net.
fn net_ports(d: &Design) -> Csr<PortId> {
    Csr::from_pairs(d.nets.len() as usize, || {
        (0..d.ports.len()).filter_map(|i| {
            let id = PortId::new(i);
            if !*d.ports.alive.get(i) {
                return None;
            }
            d.ports
                .net_of(id)
                .filter(|n| d.nets.is_alive(*n))
                .map(|n| (n.index(), id))
        })
    })
}

/// The loads of `d`, sorted by key.
fn loads(d: &Design) -> Result<Vec<Load>, Diagnostic> {
    let libs = d.libs.as_deref();
    let dirs = port_dirs(d);
    let pins = d.net_pins();
    let ports = net_ports(d);
    let net_runs = chunks(&pins, &ports);
    let per_chunk = try_map(&net_runs, |_, &(lo, hi)| {
        let mut out = Vec::new();
        let mut drv = Vec::new();
        for n in lo..hi {
            let id = NetId::new(n);
            if d.nets.is_alive(id) {
                net_loads(
                    d,
                    libs,
                    &dirs,
                    id,
                    pins.row(n as usize),
                    ports.row(n as usize),
                    (&mut out, &mut drv),
                );
            }
        }
        Ok((out, drv))
    })?;
    let (mut all, mut drivers) = (Vec::new(), Vec::new());
    for (l, dv) in per_chunk {
        all.extend(l);
        drivers.extend(dv);
    }
    all.sort_unstable_by_key(|l| l.key);
    drivers.sort_unstable_by_key(|l| l.key);
    for (rows, kind) in [(&all, "loads"), (&drivers, "drivers")] {
        if let Some(i) = first_duplicate(rows) {
            let (module, what) = label(d, &rows[i]);
            return Err(Diagnostic::new(
                SYN1606,
                format!("module {module}: two {kind} are named alike: {what}"),
            ));
        }
    }
    Ok(all)
}

/// The name of the master of the instance `inst`.
fn master_name<'a>(
    d: &'a Design,
    libs: Option<&'a LibSet>,
    inst: craft_core::id::InstId,
) -> &'a str {
    match *d.insts.master.get(inst.raw()) {
        MasterRef::LibCell(c) => libs.map_or("", |l| l.master(c).name.as_str()),
        MasterRef::Module(m) => module_name(d, m),
    }
}

/// The key of a pin. A driver (`tag` `D`) also names its master, so a cell swapped for another
/// is another source; a load (`L`) is named by its place only.
fn pin_key(d: &Design, libs: Option<&LibSet>, tag: &[u8], pin: PinId) -> u128 {
    let t = &d.pins;
    let inst = *t.inst.get(pin.raw());
    let module = *d.insts.parent.get(inst.raw());
    let master = if tag == b"D" {
        master_name(d, libs, inst)
    } else {
        ""
    };
    hash(&[
        tag,
        module_name(d, module).as_bytes(),
        d.inst_name(inst).as_bytes(),
        d.name(*t.port.get(pin.raw())).as_bytes(),
        &bit_bytes(t.bit_of(pin)),
        master.as_bytes(),
    ])
}

fn port_key(d: &Design, tag: &[u8], port: PortId) -> u128 {
    let t = &d.ports;
    hash(&[
        tag,
        module_name(d, *t.module.get(port.raw())).as_bytes(),
        d.name(*t.name.get(port.raw())).as_bytes(),
        &bit_bytes(t.bit_of(port)),
    ])
}

/// A row of the driver table: the key is the only thing that is compared.
fn driver_row(key: u128, at: At, net: NetId) -> Load {
    Load {
        key,
        at,
        net,
        val: Val::Const(false),
    }
}

fn net_loads(
    d: &Design,
    libs: Option<&LibSet>,
    dirs: &PortDirs,
    net: NetId,
    pins: &[PinId],
    ports: &[PortId],
    (out, drivers_out): (&mut Vec<Load>, &mut Vec<Load>),
) {
    let mut drivers: Vec<u128> = Vec::new();
    let mut tie: Option<bool> = None;
    let mut readers: Vec<(u128, At)> = Vec::new();
    // The constant of the net is its driver: a bidirectional terminal alone on it is a reader.
    let strong = d.nets.constant_of(net).is_some() || has_driver(d, libs, dirs, pins, ports);
    // With no strong driver one bidirectional terminal drives: the pick of the database, by ID
    // like the timer's, so a pad created again with a new ID can move the pick. A port of an
    // inner module is not a pad (see `Model::drivers` of `sc-netlist-logic`).
    let roles: Vec<PinRole> = pins.iter().map(|&p| pin_role(d, libs, dirs, p)).collect();
    let top = d.top == Some(*d.nets.parent.get(net.raw()));
    let one = (!strong).then(|| {
        let pin = pins.iter().zip(&roles).map(|(&p, &role)| Terminal {
            id: (false, p.raw()),
            role,
            port: false,
        });
        let port = ports.iter().map(|&p| Terminal {
            id: (true, p.raw()),
            role: PinRole::of_top_port(*d.ports.dir.get(p.raw())),
            port: top,
        });
        pick_driver(false, port.chain(pin))
    });
    let is_driver = |role: PinRole, id: (bool, u32)| match one {
        Some(one) => one == Some(id),
        None => role.drives(true),
    };
    for (&p, &role) in pins.iter().zip(&roles) {
        if is_driver(role, (false, p.raw())) {
            let key = pin_key(d, libs, b"D", p);
            drivers.push(key);
            drivers_out.push(driver_row(key, At::Pin(p), net));
            let inst = *d.pins.inst.get(p.raw());
            if let (Some(l), MasterRef::LibCell(c)) = (libs, *d.insts.master.get(inst.raw())) {
                tie = constant_output(l.master(c), d.name(*d.pins.port.get(p.raw())));
            }
        } else {
            readers.push((pin_key(d, libs, b"L", p), At::Pin(p)));
        }
    }
    for &p in ports {
        if is_driver(
            PinRole::of_top_port(*d.ports.dir.get(p.raw())),
            (true, p.raw()),
        ) {
            let key = port_key(d, b"D", p);
            drivers.push(key);
            drivers_out.push(driver_row(key, At::Port(p), net));
        }
        // An output port reads the net, and so does an inout port: a pad is read too.
        if *d.ports.dir.get(p.raw()) != PortDir::Input {
            readers.push((port_key(d, b"L", p), At::Port(p)));
        }
    }
    drivers.sort_unstable();
    let val = if let Some(v) = d.nets.constant_of(net) {
        Val::Const(v)
    } else if let (1, Some(v)) = (drivers.len(), tie) {
        Val::Const(v)
    } else if drivers.is_empty() {
        let module = *d.nets.parent.get(net.raw());
        Val::Src(hash(&[
            b"N",
            module_name(d, module).as_bytes(),
            d.net_name(net).as_bytes(),
            &bit_bytes(d.nets.bit_of(net)),
        ]))
    } else {
        let bytes: Vec<[u8; 16]> = drivers.iter().map(|k| k.to_le_bytes()).collect();
        let refs: Vec<&[u8]> = bytes.iter().map(<[u8; 16]>::as_slice).collect();
        Val::Src(hash(&refs))
    };
    for (key, at) in readers {
        out.push(Load { key, at, net, val });
    }
}

/// The index of the first load whose key equals that of the one before it, in a sorted table.
fn first_duplicate(sorted: &[Load]) -> Option<usize> {
    sorted
        .windows(2)
        .position(|w| w[0].key == w[1].key)
        .map(|i| i + 1)
}

fn mix(mut x: u64) -> u64 {
    craft_core::rng::step(&mut x)
}

/// The word `w` of the patterns of a value.
fn word(v: Val, w: u32, seed: u64) -> u64 {
    match v {
        Val::Const(b) => {
            if b {
                !0
            } else {
                0
            }
        }
        Val::Src(k) => {
            let lo = u64::try_from(k & u128::from(u64::MAX)).unwrap_or(0);
            let hi = u64::try_from(k >> 64).unwrap_or(0);
            let x = mix(lo ^ mix(hi ^ seed) ^ mix(u64::from(w)));
            if w == 0 { (x & !1) | 2 } else { x }
        }
    }
}

fn describe(
    d: &Design,
    pins: &Csr,
    ports: &Csr<PortId>,
    dirs: &PortDirs,
    net: NetId,
    v: Val,
) -> String {
    match v {
        Val::Const(b) => format!("constant {}", u8::from(b)),
        Val::Src(_) => {
            let net_name = d.net_name(net);
            let libs = d.libs.as_deref();
            let on_net = pins.row(net.index());
            let strong = d.nets.constant_of(net).is_some()
                || has_driver(d, libs, dirs, on_net, ports.row(net.index()));
            let port = ports.row(net.index()).iter().map(|&p| Terminal {
                id: (true, p.raw()),
                role: PinRole::of_top_port(*d.ports.dir.get(p.raw())),
                port: d.top == Some(*d.nets.parent.get(net.raw())),
            });
            let pin = on_net.iter().map(|&p| Terminal {
                id: (false, p.raw()),
                role: pin_role(d, libs, dirs, p),
                port: false,
            });
            // With a strong driver the message names the first output pin (an input port may
            // be beside it); else the pick, which may be a port: then no pin is named.
            let named = if strong {
                pin.clone().find(|t| t.role.drives(true)).map(|t| t.id)
            } else {
                pick_driver(false, port.chain(pin))
            };
            let driver = match named {
                Some((false, raw)) => {
                    let p = PinId::new(raw);
                    Some(format!(
                        "{}.{}",
                        d.inst_name(d.pins.inst.get(p.raw()).raw()),
                        d.name(*d.pins.port.get(p.raw()))
                    ))
                }
                _ => None,
            };
            driver.map_or_else(
                || format!("net `{net_name}`"),
                |n| format!("the output {n} on net `{net_name}`"),
            )
        }
    }
}

/// The module and the text of a load.
fn label(d: &Design, l: &Load) -> (String, String) {
    let m = module_name(d, *d.nets.parent.get(l.net.raw())).to_owned();
    let what = match l.at {
        At::Pin(p) => format!(
            "pin {} of instance {}",
            d.name(*d.pins.port.get(p.raw())),
            d.inst_name(d.pins.inst.get(p.raw()).raw())
        ),
        At::Port(p) => format!("port {}", d.name(*d.ports.name.get(p.raw()))),
    };
    (m, what)
}

impl Check<NetlistSubject> for NetlistRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &NetlistSubject,
        after: &NetlistSubject,
        (): &(),
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let (old, new) = (before.design(), after.design());
        let (lb, la) = (loads(&old)?, loads(&new)?);
        let words = patterns.div_ceil(64);
        let seed = env.seed;
        let spans: Vec<(usize, usize)> = (0..lb.len())
            .step_by(8192)
            .map(|first| (first, (first + 8192).min(lb.len())))
            .collect();
        let found = try_map(&spans, |_, &(lo, hi)| {
            let mut out: Vec<Found> = Vec::new();
            for l in &lb[lo..hi] {
                let Ok(i) = la.binary_search_by_key(&l.key, |x| x.key) else {
                    out.push((l.key, None));
                    continue;
                };
                let m = la[i];
                if m.val == l.val {
                    continue;
                }
                let mut hit = None;
                for w in 0..words {
                    let mask = if (w + 1) * 64 <= patterns {
                        !0u64
                    } else {
                        (1u64 << (patterns - w * 64)) - 1
                    };
                    let diff = (word(l.val, w, seed) ^ word(m.val, w, seed)) & mask;
                    if diff != 0 {
                        hit = Some(w * 64 + diff.trailing_zeros());
                        break;
                    }
                }
                if let Some(p) = hit {
                    out.push((l.key, Some((p, l.val, m.val))));
                }
            }
            Ok(out)
        })?;
        let mut all: Vec<_> = found.into_iter().flatten().collect();
        if all.is_empty() {
            return Ok(Vec::new());
        }
        // The runner reports at most 16; describe no more than that.
        all.truncate(16);
        let (pins_old, pins_new) = (old.net_pins(), new.net_pins());
        let (ports_old, ports_new) = (net_ports(&old), net_ports(&new));
        let (dirs_old, dirs_new) = (port_dirs(&old), port_dirs(&new));
        let mut out = Vec::new();
        for (key, what) in all {
            let l = &lb[lb.binary_search_by_key(&key, |x| x.key).unwrap_or(0)];
            let (unit, name) = label(&old, l);
            out.push(match what {
                None => Mismatch {
                    unit,
                    what: name,
                    pattern: 0,
                    before: describe(&old, &pins_old, &ports_old, &dirs_old, l.net, l.val),
                    after: "no such load".to_owned(),
                },
                Some((p, bv, av)) => {
                    let m = &la[la.binary_search_by_key(&key, |x| x.key).unwrap_or(0)];
                    Mismatch {
                        unit,
                        what: name,
                        pattern: p,
                        before: describe(&old, &pins_old, &ports_old, &dirs_old, l.net, bv),
                        after: describe(&new, &pins_new, &ports_new, &dirs_new, m.net, av),
                    }
                }
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(key: u128) -> Load {
        Load {
            key,
            at: At::Port(PortId::new(0)),
            net: NetId::new(0),
            val: Val::Const(false),
        }
    }

    #[test]
    fn a_key_twice_in_a_sorted_table_is_found_at_its_second_place() {
        let t: Vec<Load> = [1, 2, 2, 3].into_iter().map(load).collect();
        assert_eq!(first_duplicate(&t), Some(2));
        let t: Vec<Load> = [1, 2, 3].into_iter().map(load).collect();
        assert_eq!(first_duplicate(&t), None);
        assert_eq!(first_duplicate(&[]), None);
    }
}
