//! Writes a design as structural Verilog.
//!
//! The text is made for [`crate::verilog::load()`] to read back into an equal design:
//!
//! - Modules the top reaches come first, children before parents, the children of a module in
//!   the order of their first instance. The modules left over follow in ID order, each after
//!   its own children.
//! - Per module: a non-ANSI port list, one direction declaration per port name (a vector once,
//!   with its bus range), one `wire` per other net in net ID order (a vector once, at its first
//!   bit), the constant nets as `assign`, the ports whose net has another name as `assign`,
//!   then the instances in ID order with named connections. Unconnected pins are left out.
//! - A net with bits and no bus row is declared over the bits present. The first bit in net ID
//!   order is the msb and the second bit gives the direction, so the range can be `[1:3]`.
//! - The constant nets `<const0>` and `<const1>` are never named: a connection to one is the
//!   literal `1'b0` or `1'b1`. An unconnected bit inside a connection of a vector pin is `1'bz`.
//! - The pins of one vector port may come in any order: the writer orders them by bit number, as
//!   the range of the port of the master counts (a module master by its bus row, a library cell
//!   down).
//! - A run of pin bits that is a slice of one bus in the order of its range is a bit select, a
//!   part select or the bare name; any other connection is a concatenation.
//! - The pins of a bus port of a library cell (`din0[0]` to `din0[31]`) are one connection of
//!   the bus name, `.din0({..})`, most significant bit first in the order of `Master::buses`
//!   (a LEF-only cell without a declared bus: the numbers from the highest down); an open bit is
//!   a declared wire `sc_open_<k>` that nothing else uses.
//!   `OpenSTA` matches a bus of the Liberty file only in this form.
//! - A name that is no simple identifier, or is a keyword of the construct table, is an
//!   escaped identifier: a backslash, the text and a space.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId, PortId};
use craft_core::names::NameLookup;
use craft_db::{BusKind, Design, MasterRef, PortDir};

use super::constructs::CONSTRUCTS;
use super::scan::ends_escaped;
use crate::codes::{
    VLG0201, VLG0202, VLG0203, VLG0204, VLG0205, VLG0206, VLG0207, VLG0208, VLG0227,
};
use crate::coverage::lookup;

/// The Supported rows of [`craft_verilog::CONSTRUCTS`] that the writer emits.
pub const WRITTEN: &[(&str, &str)] = &[
    ("keyword", "module"),
    ("keyword", "endmodule"),
    ("keyword", "input"),
    ("keyword", "output"),
    ("keyword", "inout"),
    ("keyword", "wire"),
    ("keyword", "assign"),
    ("syntax", "non_ansi_port_list"),
    ("syntax", "escaped_identifier"),
    ("syntax", "sized_literal"),
    ("syntax", "bit_select"),
    ("syntax", "part_select"),
    ("syntax", "concatenation"),
    ("syntax", "named_connection"),
];

type Res<T> = Result<T, Diagnostic>;

/// The bit `k` of a range, counted from the msb.
fn bit_at((msb, lsb): (i32, i32), k: u32) -> i32 {
    let v = if msb >= lsb {
        i64::from(msb) - i64::from(k)
    } else {
        i64::from(msb) + i64::from(k)
    };
    i32::try_from(v).unwrap_or(msb)
}

fn range_width((a, b): (i32, i32)) -> u32 {
    u32::try_from((i64::from(a) - i64::from(b)).unsigned_abs() + 1).unwrap_or(u32::MAX)
}

fn is_simple(name: &str) -> bool {
    let mut c = name.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_' || x == '$')
}

/// The name as a Verilog identifier: plain, or escaped with a trailing space. The whole flat
/// name of an instance is one escaped identifier (`\r/b `): the separator of the flat form is
/// defined by `craft_core::hier_name` and is not written or split here (design page "Names and
/// buses", `design/platform/names-and-buses.mdx`).
pub(super) fn ident(name: &str) -> Res<String> {
    if name.is_empty() || name.bytes().any(ends_escaped) {
        return Err(Diagnostic::new(
            VLG0202,
            format!("the name {name:?} is empty or has ASCII white space and cannot be written"),
        ));
    }
    if is_simple(name) && lookup(CONSTRUCTS, "keyword", name).is_none() {
        Ok(name.to_owned())
    } else {
        Ok(format!("\\{name} "))
    }
}

/// The name the written netlist gives to `name`: the text of the identifier `ident` writes,
/// without the escape (`\r/b ` is the name `r/b`). Other formats that must name the same
/// objects as the netlist (the SDF writer) take the name from here, so they refuse the names the
/// netlist writer refuses.
///
/// # Errors
/// `VLG0202` for a name that is empty or has ASCII white space.
pub fn written_name(name: &str) -> Res<String> {
    let id = ident(name)?;
    Ok(match id.strip_prefix('\\') {
        Some(escaped) => escaped.strip_suffix(' ').unwrap_or(escaped).to_owned(),
        None => id,
    })
}

fn is_const_name(name: &str) -> bool {
    name == "<const0>" || name == "<const1>"
}

/// The rows of one module, by table index, in ID order.
#[derive(Default)]
struct Rows {
    nets: Vec<u32>,
    ports: Vec<u32>,
    buses: Vec<u32>,
    insts: Vec<u32>,
}

fn bucket(d: &Design) -> Vec<Rows> {
    let mut rows: Vec<Rows> = (0..d.modules.len()).map(|_| Rows::default()).collect();
    let mut add = |m: ModuleId, f: &dyn Fn(&mut Rows)| {
        if let Some(r) = rows.get_mut(m.index()) {
            f(r);
        }
    };
    for i in (0..d.nets.len()).filter(|&i| *d.nets.alive.get(i)) {
        add(*d.nets.parent.get(i), &|r| r.nets.push(i));
    }
    for i in (0..d.ports.len()).filter(|&i| *d.ports.alive.get(i)) {
        add(*d.ports.module.get(i), &|r| r.ports.push(i));
    }
    for i in (0..d.buses.len()).filter(|&i| *d.buses.alive.get(i)) {
        add(*d.buses.module.get(i), &|r| r.buses.push(i));
    }
    for i in (0..d.insts.len()).filter(|&i| *d.insts.alive.get(i)) {
        add(*d.insts.parent.get(i), &|r| r.insts.push(i));
    }
    rows
}

/// The live modules in writing order.
fn module_order(d: &Design, top: ModuleId, rows: &[Rows]) -> Vec<ModuleId> {
    let children = |m: ModuleId| -> Vec<ModuleId> {
        rows[m.index()]
            .insts
            .iter()
            .filter_map(|&i| match d.insts.master.get(i) {
                MasterRef::Module(c) if d.modules.is_alive(*c) => Some(*c),
                _ => None,
            })
            .collect()
    };
    let roots = std::iter::once(top).chain((0..d.modules.len()).map(ModuleId::new));
    craft_db::occurrence::callee_first(roots.filter(|&m| d.modules.is_alive(m)).collect(), children)
}

/// A port name with its rows: a scalar or one vector.
struct PortGroup<'a> {
    name: &'a str,
    dir: PortDir,
    range: Option<(i32, i32)>,
    rows: Vec<PortId>,
}

/// One bit of a connection.
#[derive(Clone)]
enum Elem<'a> {
    Open,
    Const(bool),
    Net {
        name: std::borrow::Cow<'a, str>,
        bit: Option<i32>,
        /// The declared range, when the net has a bit.
        range: Option<(i32, i32)>,
    },
}

/// What the writer knows about one module.
struct ModView<'a> {
    d: &'a Design,
    module: ModuleId,
    name: &'a str,
    ports: Vec<PortGroup<'a>>,
    port_keys: HashSet<(&'a str, Option<i32>)>,
    port_ix: HashMap<&'a str, usize>,
    bus_rows: HashMap<&'a str, (i32, i32)>,
    /// `(max, min)` of the bits present of a name that has no bus row.
    inferred: HashMap<std::borrow::Cow<'a, str>, (i32, i32)>,
}

fn port_err(code: craft_api::diag::Code, m: &str, name: &str, why: &str) -> Diagnostic {
    Diagnostic::new(code, format!("port `{name}` of module `{m}`: {why}"))
}

impl<'a> ModView<'a> {
    fn new(d: &'a Design, m: ModuleId, rows: &Rows) -> Res<Self> {
        let mname = d.name(*d.modules.name.get(m.raw()));
        let mut ports: Vec<PortGroup<'a>> = Vec::new();
        let mut port_ix: HashMap<&str, usize> = HashMap::new();
        for &i in &rows.ports {
            let id = PortId::new(i);
            let name = d.name(*d.ports.name.get(i));
            let dir = *d.ports.dir.get(i);
            match port_ix.get(name) {
                Some(&g) if g + 1 == ports.len() => {
                    if ports[g].dir != dir {
                        return Err(port_err(VLG0205, mname, name, "the directions differ"));
                    }
                    ports[g].rows.push(id);
                }
                Some(_) => {
                    return Err(port_err(
                        VLG0203,
                        mname,
                        name,
                        "the name repeats after another port",
                    ));
                }
                None => {
                    port_ix.insert(name, ports.len());
                    ports.push(PortGroup {
                        name,
                        dir,
                        range: None,
                        rows: vec![id],
                    });
                }
            }
        }
        let mut bus_rows: HashMap<&str, (i32, i32)> = HashMap::new();
        let mut port_buses: HashMap<&str, (i32, i32)> = HashMap::new();
        for &i in &rows.buses {
            let name = d.name(*d.buses.name.get(i));
            let r = (*d.buses.msb.get(i), *d.buses.lsb.get(i));
            match d.buses.kind.get(i) {
                BusKind::Port => port_buses.insert(name, r),
                BusKind::Net => bus_rows.insert(name, r),
            };
        }
        for g in &mut ports {
            g.range = port_range(d, mname, g, port_buses.get(g.name).copied())?;
        }
        let mut port_keys = HashSet::new();
        for g in &ports {
            for &p in &g.rows {
                port_keys.insert((g.name, d.ports.bit_of(p)));
            }
        }
        // The first bit in net ID order is the msb side; the second bit tells the direction.
        let mut seen: HashMap<std::borrow::Cow<'_, str>, Vec<i32>> = HashMap::new();
        for &i in &rows.nets {
            if let Some(b) = d.nets.bit_of(NetId::new(i)) {
                seen.entry(d.net_name(i)).or_default().push(b);
            }
        }
        let inferred = seen
            .into_iter()
            .map(|(name, bits)| {
                let first = bits[0];
                let ascending = bits
                    .iter()
                    .find(|&&b| b != first)
                    .is_some_and(|&b| b > first);
                let far = if ascending {
                    bits.iter().max()
                } else {
                    bits.iter().min()
                };
                (name, (first, far.copied().unwrap_or(first)))
            })
            .collect();
        Ok(Self {
            d,
            module: m,
            name: mname,
            ports,
            port_keys,
            port_ix,
            bus_rows,
            inferred,
        })
    }

    /// The declared range of a name that has bits.
    fn range_of(&self, name: &str) -> Option<(i32, i32)> {
        self.port_ix
            .get(name)
            .and_then(|&g| self.ports[g].range)
            .or_else(|| self.bus_rows.get(name).copied())
            .or_else(|| self.inferred.get(name).copied())
    }

    fn net_name(&self, n: NetId) -> std::borrow::Cow<'a, str> {
        self.d.net_name(n)
    }

    /// The net as an expression: a name, or a name and a bit.
    fn net_ref(&self, n: NetId) -> Res<String> {
        let mut s = ident(&self.net_name(n))?;
        if let Some(b) = self.d.nets.bit_of(n) {
            let _ = write!(s, "[{b}]");
        }
        Ok(s)
    }

    /// One bit of a connection. A net of another module, a dead net and a constant net with
    /// the wrong value are errors.
    fn elem(&self, net: Option<NetId>) -> Res<Elem<'a>> {
        let Some(n) = net else { return Ok(Elem::Open) };
        let d = self.d;
        let name = self.net_name(n);
        let bit = d.nets.bit_of(n);
        let range = bit.and_then(|_| self.range_of(&name));
        if !d.nets.is_alive(n)
            || *d.nets.parent.get(n.raw()) != self.module
            || (bit.is_some() && range.is_none())
        {
            return Err(Diagnostic::new(
                VLG0208,
                format!(
                    "a connection in module `{}` uses net `{name}`, which is not a live net of the module",
                    self.name
                ),
            ));
        }
        if is_const_name(&name) {
            let value = name == "<const1>";
            if d.nets.constant_of(n) != Some(value) {
                return Err(Diagnostic::new(
                    VLG0207,
                    format!(
                        "net `{name}` of module `{}` is not tied to the value its name says",
                        self.name
                    ),
                ));
            }
            return Ok(Elem::Const(value));
        }
        Ok(Elem::Net { name, bit, range })
    }

    /// The expression for bits, most significant first. Runs of one bus become selects.
    fn expr(elems: &[Elem<'_>]) -> Res<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut i = 0;
        while i < elems.len() {
            match &elems[i] {
                Elem::Open => parts.push("1'bz".to_owned()),
                Elem::Const(v) => parts.push(format!("1'b{}", u8::from(*v))),
                Elem::Net {
                    name, bit: None, ..
                } => parts.push(ident(name)?),
                Elem::Net {
                    name,
                    bit: Some(first),
                    range: Some((msb, lsb)),
                } => {
                    let (first, msb, lsb) = (*first, *msb, *lsb);
                    let step = if msb >= lsb { -1 } else { 1 };
                    let mut last = first;
                    while let Some(Elem::Net {
                        name: n2,
                        bit: Some(b2),
                        ..
                    }) = elems.get(i + 1)
                    {
                        if n2 != name || i64::from(*b2) != i64::from(last) + step {
                            break;
                        }
                        last = *b2;
                        i += 1;
                    }
                    let id = ident(name)?;
                    parts.push(if first == msb && last == lsb {
                        id
                    } else if first == last {
                        craft_core::names::bus_bit_name(&id, first)
                    } else {
                        format!("{id}[{first}:{last}]")
                    });
                }
                Elem::Net { name, .. } => {
                    unreachable!("`elem` rejects net `{name}`: it has a bit and no range")
                }
            }
            i += 1;
        }
        Ok(match parts.len() {
            1 => parts.remove(0),
            _ => format!("{{{}}}", parts.join(", ")),
        })
    }

    fn port_ref(&self, g: &PortGroup<'_>, p: PortId) -> Res<String> {
        let mut s = ident(g.name)?;
        if let Some(b) = self.d.ports.bit_of(p) {
            let _ = write!(s, "[{b}]");
        }
        Ok(s)
    }
}

/// The range of a port: its bus row or the range of its rows, checked against the rows.
#[allow(
    clippy::many_single_char_names,
    reason = "short names of a small helper"
)]
fn port_range(
    d: &Design,
    m: &str,
    g: &PortGroup<'_>,
    bus: Option<(i32, i32)>,
) -> Res<Option<(i32, i32)>> {
    let bits: Vec<Option<i32>> = g.rows.iter().map(|&p| d.ports.bit_of(p)).collect();
    if bits.iter().all(Option::is_none) {
        return if bits.len() == 1 {
            Ok(None)
        } else {
            Err(port_err(
                VLG0206,
                m,
                g.name,
                "a scalar port has more than one row",
            ))
        };
    }
    let Some(bits) = bits.into_iter().collect::<Option<Vec<i32>>>() else {
        return Err(port_err(
            VLG0206,
            m,
            g.name,
            "a scalar and a bit share the name",
        ));
    };
    let range = match bus {
        Some(r) => r,
        None => match bits[..] {
            [only] => (only, only),
            [a, b, ..] if i64::from(a) - i64::from(b) == 1 || i64::from(b) - i64::from(a) == 1 => {
                (a, bits[bits.len() - 1])
            }
            _ => return Err(port_err(VLG0203, m, g.name, "the bits do not step by one")),
        },
    };
    let ok = bits.len() as u64 == u64::from(range_width(range))
        && bits
            .iter()
            .enumerate()
            .all(|(k, &bit)| bit == bit_at(range, u32::try_from(k).unwrap_or(u32::MAX)));
    if ok {
        Ok(Some(range))
    } else {
        Err(port_err(
            VLG0203,
            m,
            g.name,
            "the bits are not consecutive in port order or differ from the bus row",
        ))
    }
}

fn master_name(d: &Design, m: MasterRef) -> Res<String> {
    match m {
        MasterRef::Module(c) => ident(d.name(*d.modules.name.get(c.raw()))),
        MasterRef::LibCell(c) => lib_cell_name(d, c),
    }
}

fn lib_cell_name(d: &Design, c: LibCellId) -> Res<String> {
    ident(&lib_master(d, c)?.name)
}

/// The master of a library cell of the design, or `VLG0204`.
fn lib_master(d: &Design, c: LibCellId) -> Res<&craft_db::library::Master> {
    match &d.libs {
        Some(l) if c.raw() < l.cell_count() => Ok(l.master(c)),
        Some(_) => Err(Diagnostic::new(
            VLG0204,
            format!(
                "library cell {} is not in the library set of the design",
                c.raw()
            ),
        )),
        None => Err(Diagnostic::new(
            VLG0204,
            "an instance names a library cell and the design has no library set",
        )),
    }
}

/// Writes `d` as structural Verilog.
///
/// The output is deterministic. Reading it with `load`, the library set of `d` and the same
/// `top` gives a design equal to `d` by [`Design::content_eq`], with two exceptions that reach a
/// fixed point after one round: nets with partial buses, and an unconnected bit of a library bus
/// pin, which is written as its own declared wire `sc_open_<k>` and reloads as that net.
///
/// # Errors
///
/// `VLG0201` when the design has no top module, `VLG0202` when a name is empty or has white
/// space, `VLG0203` when the rows of a port do not make one vector, `VLG0204` when an instance
/// names a library cell that is not in the library set (or the design has none), `VLG0205`
/// when the rows of one port name have more than one direction, `VLG0206` when a port name is
/// shared by a scalar row and another row, `VLG0207` when a constant net has the wrong value
/// for its name, and `VLG0208` when a pin or port is connected to a dead net or a net of
/// another module.
pub fn write(d: &Design) -> Result<String, Diagnostic> {
    write_counted(d).map(|(text, _)| text)
}

/// Writes `d` as [`write()`] does and also returns the number of modules written.
///
/// # Errors
///
/// The errors of [`write()`].
pub fn write_counted(d: &Design) -> Result<(String, u32), Diagnostic> {
    let top = d.top.ok_or_else(|| {
        Diagnostic::new(
            VLG0201,
            "the design has no top module, so there is nothing to write",
        )
    })?;
    let rows = bucket(d);
    let mut out = String::new();
    let mut count = 0u32;
    for (k, m) in module_order(d, top, &rows).into_iter().enumerate() {
        if k > 0 {
            out.push('\n');
        }
        write_module(d, &rows, m, &rows[m.index()], &mut out)?;
        count += 1;
    }
    Ok((out, count))
}

#[allow(
    clippy::many_single_char_names,
    reason = "short names of one long function"
)]
fn write_module(d: &Design, all: &[Rows], m: ModuleId, rows: &Rows, out: &mut String) -> Res<()> {
    let v = ModView::new(d, m, rows)?;
    let names: Res<Vec<String>> = v.ports.iter().map(|g| ident(g.name)).collect();
    let _ = writeln!(out, "module {} ({});", ident(v.name)?, names?.join(", "));
    for g in &v.ports {
        let dir = match g.dir {
            PortDir::Input => "input",
            PortDir::Output => "output",
            PortDir::Inout => "inout",
        };
        let _ = match g.range {
            Some((a, b)) => writeln!(out, "  {dir} [{a}:{b}] {};", ident(g.name)?),
            None => writeln!(out, "  {dir} {};", ident(g.name)?),
        };
    }
    let mut declared: HashSet<String> = HashSet::new();
    // The nets with the name of a port that is bound to another net.
    let mut off_port: Vec<NetId> = Vec::new();
    for &i in &rows.nets {
        let n = NetId::new(i);
        let name = v.net_name(n);
        let bit = d.nets.bit_of(n);
        if is_const_name(&name) {
            continue;
        }
        if v.port_keys.contains(&(&name, bit)) {
            let on_port = v.ports.iter().any(|g| {
                g.name == &*name
                    && g.rows
                        .iter()
                        .any(|&p| d.ports.bit_of(p) == bit && d.ports.net_of(p) == Some(n))
            });
            if !on_port {
                off_port.push(n);
            }
            continue;
        }
        let _ = match bit {
            None => writeln!(out, "  wire {};", ident(&name)?),
            Some(_) if declared.insert(name.to_string()) => {
                let Some((a, b)) = v.range_of(&name) else {
                    unreachable!("`ModView::new` gives every name with bits a range: `{name}`")
                };
                writeln!(out, "  wire [{a}:{b}] {};", ident(&name)?)
            }
            Some(_) => Ok(()),
        };
    }
    refuse_joined(&v, rows, &off_port)?;
    for &i in &rows.nets {
        let n = NetId::new(i);
        if is_const_name(&v.net_name(n)) {
            continue;
        }
        if let Some(c) = d.nets.constant_of(n) {
            let _ = writeln!(out, "  assign {} = 1'b{};", v.net_ref(n)?, u8::from(c));
        }
    }
    for g in &v.ports {
        for &p in &g.rows {
            let Some(n) = d.ports.net_of(p) else { continue };
            let key = (v.net_name(n), d.nets.bit_of(n));
            if (&*key.0, key.1) == (g.name, d.ports.bit_of(p)) {
                continue;
            }
            let (port, net) = (v.port_ref(g, p)?, ModView::expr(&[v.elem(Some(n))?])?);
            let _ = match (g.dir, is_const_name(&key.0)) {
                (PortDir::Input | PortDir::Inout, false) => {
                    writeln!(out, "  assign {net} = {port};")
                }
                _ => writeln!(out, "  assign {port} = {net};"),
            };
        }
    }
    let mut buses = LibBuses::new();
    let mut used: HashSet<String> = HashSet::new();
    used.extend(rows.nets.iter().map(|&i| d.net_name(i).into_owned()));
    used.extend(v.ports.iter().map(|g| g.name.to_owned()));
    used.extend(rows.insts.iter().map(|&i| d.inst_name(i).into_owned()));
    let mut opens = Opens::new(used);
    let mut insts = String::new();
    for &i in &rows.insts {
        write_inst(&v, all, InstId::new(i), &mut buses, &mut opens, &mut insts)?;
    }
    for name in &opens.made {
        let _ = writeln!(out, "  wire {name};");
    }
    out.push_str(&insts);
    out.push_str("endmodule\n");
    Ok(())
}

/// Refuses the first net of `off_port` (nets with the name of a port that is bound to another
/// net) that has a pin, a port or a constant: the text would join it with the port. A net with
/// none of them carries no signal and is left out of the text (the net of an output port that
/// took the net of a tie cell is one).
fn refuse_joined(v: &ModView<'_>, rows: &Rows, off_port: &[NetId]) -> Res<()> {
    if off_port.is_empty() {
        return Ok(());
    }
    let d = v.d;
    let mut used: HashSet<NetId> = HashSet::new();
    for &i in &rows.insts {
        used.extend(
            d.pins_of(InstId::new(i))
                .into_iter()
                .filter_map(|p| *d.pins.net.get(p.raw())),
        );
    }
    for g in &v.ports {
        used.extend(g.rows.iter().filter_map(|&p| d.ports.net_of(p)));
    }
    for &n in off_port {
        if used.contains(&n) || d.nets.constant_of(n).is_some() {
            let name = v.net_name(n);
            return Err(Diagnostic::new(
                VLG0227,
                format!(
                    "net `{name}` of module `{}` has the name of the port `{name}`, which is bound to another net",
                    v.name
                ),
            ));
        }
    }
    Ok(())
}

/// Whether the vector port `port` of `master` counts its bits up (`[0:7]`): by its bus row, else
/// by the order of its first two port rows. A library cell and a port without two bits count down.
fn ascending(d: &Design, rows: &[Rows], master: MasterRef, port: &str) -> bool {
    let MasterRef::Module(module) = master else {
        return false;
    };
    let Some(r) = rows.get(module.index()) else {
        return false;
    };
    if let Some(&i) = r
        .buses
        .iter()
        .find(|&&i| *d.buses.kind.get(i) == BusKind::Port && d.name(*d.buses.name.get(i)) == port)
    {
        return d.buses.msb.get(i) < d.buses.lsb.get(i);
    }
    let bits: Vec<i32> = r
        .ports
        .iter()
        .filter(|&&i| d.name(*d.ports.name.get(i)) == port)
        .filter_map(|&i| d.ports.bit_of(PortId::new(i)))
        .collect();
    matches!(bits[..], [first, second, ..] if first < second)
}

/// The bus ports of library cells: per cell, each bus name with its pins, most significant bit
/// first. A bus declared by the cell (Liberty `type` group) keeps that order. A cell without
/// Liberty (made from LEF alone) also has the pins `name[n]` that no declared bus holds as a
/// bus when the numbers are a whole range and the cell has no pin `name`, counted down like
/// the loader reads them. The pins `A[0]`, `A[1]` of a Liberty cell with no bus group stay bit
/// pins: the Liberty file names them, not a bus.
struct LibBuses(HashMap<LibCellId, Vec<(String, Vec<String>)>>);

impl LibBuses {
    fn new() -> Self {
        Self(HashMap::new())
    }

    fn of(&mut self, design: &Design, cell: LibCellId) -> Res<&[(String, Vec<String>)]> {
        let buses = match self.0.entry(cell) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(Self::build(lib_master(design, cell)?)),
        };
        Ok(buses.as_slice())
    }

    fn build(master: &craft_db::library::Master) -> Vec<(String, Vec<String>)> {
        let pin = |ix: usize| master.pins[ix].name.clone();
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        let mut held: HashSet<usize> = HashSet::new();
        for bus in &master.buses {
            let pins: Vec<usize> = bus.pins.iter().map(|&ix| usize::from(ix)).collect();
            held.extend(pins.iter().copied());
            out.push((bus.name.clone(), pins.into_iter().map(pin).collect()));
        }
        if master.has_liberty {
            return out;
        }
        let mut inferred: Vec<(&str, Vec<(u32, usize)>)> = Vec::new();
        for (i, p) in master.pins.iter().enumerate() {
            if held.contains(&i) {
                continue;
            }
            let Some((base, num)) = p
                .name
                .strip_suffix(']')
                .and_then(|rest| rest.rsplit_once('['))
                .and_then(|(stem, digits)| Some((stem, digits.parse::<u32>().ok()?)))
            else {
                continue;
            };
            match inferred.iter_mut().find(|(stem, _)| *stem == base) {
                Some((_, bits)) => bits.push((num, i)),
                None => inferred.push((base, vec![(num, i)])),
            }
        }
        for (base, mut bits) in inferred {
            bits.sort_unstable_by_key(|p| std::cmp::Reverse(p.0));
            let whole = bits.windows(2).all(|w| w[0].0 == w[1].0 + 1);
            let plain = master.pins.iter().any(|p| p.name == base);
            if whole && !plain && !out.iter().any(|(name, _)| name == base) {
                out.push((base.to_owned(), bits.iter().map(|p| pin(p.1)).collect()));
            }
        }
        out
    }
}

/// The wires that stand in for the open bits of bus pins of library cells in a module. `1'bz` is
/// no legal connection of an output pin (IEEE Std 1800-2023, 23.3.3: a net lvalue). Names are
/// `sc_open_<k>`, skipping every name the module already has, so they cannot collide.
struct Opens {
    used: HashSet<String>,
    next: u32,
    /// The wires made for the instances written so far, to declare before them.
    made: Vec<String>,
}

impl Opens {
    fn new(used: HashSet<String>) -> Self {
        Self {
            used,
            next: 0,
            made: Vec::new(),
        }
    }

    fn fresh(&mut self) -> String {
        loop {
            let name = format!("sc_open_{}", self.next);
            self.next += 1;
            if self.used.insert(name.clone()) {
                self.made.push(name.clone());
                return name;
            }
        }
    }
}

/// The pins of one port of an instance with their bits.
type Group<'g> = (&'g str, Vec<(Option<i32>, Elem<'g>)>);

/// Writes an instance. The bits of one vector port are ordered by bit number, most significant
/// first as the range of the port of the master counts, whatever the order of the pins.
fn write_inst(
    v: &ModView<'_>,
    rows: &[Rows],
    inst: InstId,
    lib_buses: &mut LibBuses,
    opens: &mut Opens,
    out: &mut String,
) -> Res<()> {
    let d = v.d;
    let mref = *d.insts.master.get(inst.raw());
    let master = master_name(d, mref)?;
    let name = ident(&d.inst_name(inst))?;
    let mut groups: Vec<Group<'_>> = Vec::new();
    for p in d.pins_of(inst) {
        let port = d.name(*d.pins.port.get(p.raw()));
        let bit = d.pins.bit_of(p);
        let elem = v.elem(*d.pins.net.get(p.raw()))?;
        match groups
            .iter_mut()
            .find(|(n, e)| *n == port && bit.is_some() && e[0].0.is_some())
        {
            Some((_, e)) => e.push((bit, elem)),
            None => groups.push((port, vec![(bit, elem)])),
        }
    }
    let mut conns = Vec::new();
    if let MasterRef::LibCell(c) = mref {
        // A bus port of a library cell is one connection, the way the Liberty file declares it.
        // An open bit is a wire of its own: `1'bz` is no connection of an output pin, and the
        // equivalence check refuses it on an input.
        for (bus, pins) in lib_buses.of(d, c)? {
            let mut taken: Vec<Elem<'_>> = Vec::with_capacity(pins.len());
            for pin in pins {
                let at = groups.iter().position(|(n, _)| *n == pin.as_str());
                taken.push(match at {
                    Some(at) => groups.remove(at).1[0].1.clone(),
                    None => Elem::Open,
                });
            }
            if taken.iter().all(|e| matches!(e, Elem::Open)) {
                continue;
            }
            let wires: Vec<Option<String>> = taken
                .iter()
                .map(|e| matches!(e, Elem::Open).then(|| opens.fresh()))
                .collect();
            let elems: Vec<Elem<'_>> = taken
                .iter()
                .zip(&wires)
                .map(|(e, w)| match w {
                    Some(name) => Elem::Net {
                        name: std::borrow::Cow::Borrowed(name.as_str()),
                        bit: None,
                        range: None,
                    },
                    None => e.clone(),
                })
                .collect();
            conns.push(format!("    .{}({})", ident(bus)?, ModView::expr(&elems)?));
        }
    }
    for (port, bits) in &mut groups {
        if bits.iter().all(|(_, e)| matches!(e, Elem::Open)) {
            continue;
        }
        let up = ascending(d, rows, mref, port);
        bits.sort_by_key(|(b, _)| b.map(|b| if up { i64::from(b) } else { -i64::from(b) }));
        let elems: Vec<Elem<'_>> = bits.iter().map(|(_, e)| e.clone()).collect();
        conns.push(format!("    .{}({})", ident(port)?, ModView::expr(&elems)?));
    }
    if conns.is_empty() {
        let _ = writeln!(out, "  {master} {name} ();");
    } else {
        let _ = writeln!(out, "  {master} {name} (\n{}\n  );", conns.join(",\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use craft_db::{Db, Design, PortDir};
    use proptest::prelude::*;

    use super::*;
    use crate::verilog::load::tests::{db_with_libs, netlists};
    use crate::verilog::scan::{Kind, scan};
    use crate::verilog::{
        Assign, Conns, Decl, Expr, Netlist, Sel, VLG0201, VLG0202, VLG0203, VLG0204, VLG0205,
        VLG0206, VLG0207, VLG0208, VLG0227, load, read,
    };

    /// Two modules with buses in both directions, a part-select, concatenations with a
    /// constant and an open bit, escaped and keyword names, a joined feedthrough, a bit that
    /// joins a port, a whole joined wire, a named constant net and a flattened library bus pin.
    const SRC: &str = "
module leaf (a, y, v);
  input [3:0] a;
  output y;
  output [0:1] v;
  wire t;
  NAND2 g0 (.A(a[0]), .B(a[1]), .Y(t));
  INV g1 (.A(t), .Y(y));
  assign v = 2'b01;
endmodule
module top (i, \\x[0] , o, f_in, f_out, io);
  input [3:0] i;
  input \\x[0] ;
  output [3:0] o;
  input f_in;
  output f_out;
  inout io;
  wire [0:3] w;
  wire \\wire ;
  wire \\9lives ;
  wire [1:0] p, q;
  wire zero;
  assign f_out = f_in;
  assign o[3] = i[3];
  assign p = q;
  assign zero = 1'b0;
  leaf \\u1/u2/x  (.a({i[3:2], w[2:3]}), .y(w[1]), .v({\\wire , w[3]}));
  leaf u2 (.a({1'b1, o[2:0]}), .y(\\9lives ), .v(p));
  leaf u3 (.a({i[1:0], 1'bz, q[0]}), .y(io));
  INV g (.A(zero), .Y(w[0]));
  INV h (.A(1'b1), .Y(o[0]));
  INV k (.A(\\x[0] ), .Y(q[1]));
  NAND2 n (.A(w[2]), .B(1'b0), .Y(o[1]));
  BUS2 b (.\\D[0] (w[0]), .\\D[1] (io), .Q(o[2]));
endmodule
";

    fn load_db(src: &str, top: Option<&str>) -> Db {
        let mut db = db_with_libs();
        let nl = netlists(&[src]);
        let mut t = db.begin();
        load(&nl, top, &mut t).unwrap_or_else(|e| panic!("{e:#?}"));
        let _ = t.commit("load");
        db
    }

    fn load_src(src: &str) -> Design {
        load_db(src, None).snapshot().design
    }

    #[test]
    fn write_counted_counts_the_modules_written() {
        let d = load_src(SRC);
        let (text, n) = write_counted(&d).unwrap();
        assert_eq!(text, write(&d).unwrap());
        assert_eq!(n as usize, text.matches("\nendmodule\n").count());
        assert!(n >= 2);
    }

    /// The bus pins of a library cell are written as one bus connection, in the order of the
    /// bus, whether the cell declares the bus (XBUS) or only has the pins `D[n]` (BUS2).
    #[test]
    fn library_bus_pins_are_written_as_a_bus() {
        let src = "module m (input [1:0] a, input c, output y, output z, output w);
  BUS2 u (.D(a), .Q(y));
  XBUS x (.D(a), .Q(z));
  BUS2 p (.\\D[1] (c), .Q(w));
endmodule";
        let d = load_src(src);
        let text = write(&d).unwrap();
        assert!(text.contains("BUS2 u (\n    .D(a),"), "{text}");
        assert!(text.contains("XBUS x (\n    .D(a),"), "{text}");
        assert!(text.contains("BUS2 p (\n    .D({c, sc_open_0}),"), "{text}");
        assert!(text.contains("  wire sc_open_0;\n"), "{text}");
        assert!(!text.contains("\\D["), "bit pins written:\n{text}");
        assert!(!text.contains("1'bz"), "{text}");
        let d2 = load_src(&text);
        assert_eq!(write(&d2).unwrap(), text, "not a fixed point");
    }

    /// An open bit of an output bus is a wire of its own (`1'bz` is no output connection); the
    /// bit pins of a cell whose numbers are not a whole range, or of a Liberty cell with no bus
    /// group, stay bit pins.
    #[test]
    fn open_output_bit_is_a_wire_and_non_buses_stay_bit_pins() {
        let src = "module m (input c, output y, output z);
  wire sc_open_0;
  OBUS o (.A(c), .\\Q[1] (y));
  SPARSE s (.\\D[0] (c), .\\D[2] (c), .Q(z));
  LIBBIT l (.\\A[0] (c), .\\A[1] (c), .Y(sc_open_0));
endmodule";
        let d = load_src(src);
        let text = write(&d).unwrap();
        // `sc_open_0` is taken by the module, so the made wire is the next one.
        assert!(text.contains("  wire sc_open_1;\n"), "{text}");
        assert!(
            text.contains("    .Q({y, sc_open_1}),\n    .A(c)"),
            "{text}"
        );
        assert!(!text.contains("1'bz"), "{text}");
        assert!(
            text.contains(".\\D[0] (c)") && text.contains(".\\D[2] (c)"),
            "{text}"
        );
        assert!(
            text.contains(".\\A[0] (c)") && text.contains(".\\A[1] (c)"),
            "{text}"
        );
        assert!(!text.contains(".D(") && !text.contains(".A({"), "{text}");
        let d2 = load_src(&text);
        assert_eq!(write(&d2).unwrap(), text, "not a fixed point");
    }

    #[test]
    fn write_is_stable() {
        let d = load_src(SRC);
        let first = write(&d).unwrap();
        let second = write(&load_src(&first)).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn round_trip_buses_and_escapes() {
        let d = load_src(SRC);
        let text = write(&d).unwrap();
        for want in [
            "input [3:0] i;",
            "output [0:1] v;",
            "wire [0:3] w;",
            "\\x[0] ",
            "\\u1/u2/x ",
            "\\9lives ",
            ".D({io, w[0]}),",
            "i[3:2]",
            "w[2:3]",
            "1'bz",
            "1'b1",
            "assign f_out = f_in;",
            "assign o[3] = i[3];",
            "assign zero = 1'b0;",
        ] {
            assert!(text.contains(want), "missing {want:?} in\n{text}");
        }
        let d2 = load_src(&text);
        assert!(d.content_eq(&d2), "round trip differs:\n{text}");
    }

    #[test]
    fn modules_come_children_first() {
        let text = write(&load_src(SRC)).unwrap();
        let leaf = text.find("module leaf").unwrap();
        let top = text.find("module top").unwrap();
        assert!(leaf < top);
    }

    #[test]
    fn written_name_is_the_name_the_netlist_declares() {
        for n in ["u1", "u1/u2/x", "wire", "9lives", "q[3]", "a.b$"] {
            assert_eq!(written_name(n).unwrap(), n);
        }
        for n in ["", "a b", "a\tb"] {
            assert_eq!(written_name(n).unwrap_err().code().as_str(), "VLG0202");
        }
    }

    #[test]
    fn keyword_names_escaped() {
        let d =
            load_src("module m (a); input a; wire \\wire ; INV g (.A(a), .Y(\\wire )); endmodule");
        let text = write(&d).unwrap();
        assert!(text.contains("wire \\wire ;"), "{text}");
        assert!(text.contains(".Y(\\wire )"), "{text}");
    }

    #[test]
    fn partial_bus_is_declared_over_the_bits_present() {
        let d = load_src(
            "module m (a, y); input a; output y; wire [3:0] w;
             INV g (.A(a), .Y(w[2])); INV h (.A(w[1]), .Y(y));
             assign w[3] = a; assign w[0] = a; endmodule",
        );
        let text = write(&d).unwrap();
        assert!(text.contains("wire [2:1] w;"), "{text}");
    }

    /// Loads the text written for `d`.
    fn reload(d: &Design) -> Design {
        load_src(&write(d).unwrap())
    }

    const PARTIAL_ASC: &str = "module m (a, y); input a; output y; wire [0:3] w;
         INV g (.A(a), .Y(w[1])); INV h (.A(w[2]), .Y(y)); INV k (.A(w[3]), .Y(w[1]));
         assign w[0] = a; endmodule";

    #[test]
    fn partial_ascending_bus_keeps_its_direction() {
        let text = write(&load_src(PARTIAL_ASC)).unwrap();
        assert!(text.contains("wire [1:3] w;"), "{text}");
    }

    #[test]
    fn partial_bus_reaches_a_fixed_point_after_one_round() {
        for src in [
            PARTIAL_ASC,
            "module m (a, y); input a; output y; wire [3:0] w;
             INV g (.A(a), .Y(w[2])); INV h (.A(w[1]), .Y(y));
             assign w[3] = a; assign w[0] = a; endmodule",
        ] {
            let first = reload(&load_src(src));
            let second = reload(&first);
            assert!(first.content_eq(&second), "{src}");
        }
    }

    #[test]
    fn unreached_module_round_trips() {
        let src = "module leaf (input a, output y); INV g (.A(a), .Y(y)); endmodule
            module top (input a, output y); leaf u (.a(a), .y(y)); endmodule
            module extra (input a, output y, output z);
              leaf e (.a(a), .y(y)); TIEH t (.Y(z)); endmodule";
        let d = load_db(src, Some("top")).snapshot().design;
        let text = write(&d).unwrap();
        let (leaf, top, extra) = (
            text.find("module leaf").unwrap(),
            text.find("module top").unwrap(),
            text.find("module extra").unwrap(),
        );
        assert!(leaf < top && top < extra, "{text}");
        let mut db = db_with_libs();
        let nl = netlists(&[&text]);
        let mut t = db.begin();
        load(&nl, Some("top"), &mut t).unwrap();
        let _ = t.commit("load");
        assert!(d.content_eq(&db.snapshot().design), "{text}");
    }

    #[test]
    fn name_with_non_ascii_space_is_written_and_read_back() {
        let name = "a\u{a0}b";
        let d = txn_design(|t| {
            let m = t.add_module("m");
            t.add_net(craft_db::ROOT_SCOPE, name, m).unwrap();
            t.set_top(Some(m)).unwrap();
        });
        let text = write(&d).unwrap();
        assert!(text.contains(&format!("wire \\{name} ;")), "{text}");
        let (nl, _) = read(text.as_bytes(), "o.v").unwrap();
        assert_eq!(nl.modules[0].text(nl.modules[0].decls[0].names[0]), name);
    }

    #[test]
    fn library_cell_out_of_range_rejected() {
        let mut db = db_with_libs();
        let cells = db.snapshot().design.libs.as_ref().unwrap().cell_count();
        let mut t = db.begin();
        let top = t.add_module("top");
        let inst = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "u",
                top,
                MasterRef::LibCell(LibCellId::new(0)),
            )
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("t");
        let mut d = db.snapshot().design;
        assert!(write(&d).is_ok());
        d.insts
            .master
            .set(inst.raw(), MasterRef::LibCell(LibCellId::new(cells)));
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0204.as_str());
    }

    /// A design with modules `top` and `other` and an instance of `other` in `top`. Its pin is
    /// connected to a net of `top` when `own`, otherwise to a net of `other`.
    fn pin_net_design(own: bool) -> (Design, craft_core::id::NetId) {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let other = t.add_module("other");
        let net = t
            .add_net(craft_db::ROOT_SCOPE, "n", if own { top } else { other })
            .unwrap();
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(other))
            .unwrap();
        let pin = t.add_pin(inst, "a").unwrap();
        t.connect(pin, Some(net)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("t");
        (db.snapshot().design, net)
    }

    #[test]
    fn net_of_another_module_rejected() {
        let (d, _) = pin_net_design(false);
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0208.as_str());
    }

    #[test]
    fn dead_net_rejected() {
        let (d, n) = pin_net_design(true);
        assert!(write(&d).is_ok());
        let mut d = d;
        d.nets.alive.set(n.raw(), false);
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0208.as_str());
    }

    #[test]
    fn library_cell_without_library_set_rejected() {
        let mut d = load_src(SRC);
        d.libs = None;
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0204.as_str());
    }

    #[test]
    fn port_rows_with_two_directions_rejected() {
        let d = txn_design(|t| {
            let m = t.add_module("m");
            t.add_port(m, "p", Some(1), PortDir::Input).unwrap();
            t.add_port(m, "p", Some(0), PortDir::Output).unwrap();
            t.set_top(Some(m)).unwrap();
        });
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0205.as_str());
    }

    #[test]
    fn scalar_port_sharing_its_name_rejected() {
        for bits in [[None, Some(0)], [None, None]] {
            let d = txn_design(|t| {
                let m = t.add_module("m");
                for b in bits {
                    t.add_port(m, "p", b, PortDir::Input).unwrap();
                }
                t.set_top(Some(m)).unwrap();
            });
            assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0206.as_str());
        }
    }

    #[test]
    fn constant_net_without_its_value_rejected() {
        let mut db = load_db(
            "module m (input a, output y); NAND2 g (.A(a), .B(1'b0), .Y(y)); endmodule",
            None,
        );
        let d = db.snapshot().design;
        let id = (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.net_name(n) == "<const0>")
            .unwrap();
        let mut t = db.begin();
        t.set_net_constant(id, None).unwrap();
        let _ = t.commit("clear");
        let err = write(&db.snapshot().design).unwrap_err();
        assert_eq!(err.code().as_str(), VLG0207.as_str());
    }

    #[test]
    fn a_net_with_the_name_of_a_port_it_is_not_on_is_rejected() {
        let mut db = load_db(
            "module m (input a, output y); NAND2 g (.A(a), .B(a), .Y(y)); endmodule",
            None,
        );
        let d = db.snapshot().design;
        let port = (0..d.ports.len())
            .map(craft_core::id::PortId::new)
            .find(|&p| d.name(*d.ports.name.get(p.raw())) == "y")
            .unwrap();
        let own = d.ports.net_of(port).unwrap();
        assert_eq!(d.net_name(own), "y");
        let module = *d.nets.parent.get(own.raw());
        // The port is bound to a net of another name; the net `y` stays with the driver.
        let mut t = db.begin();
        let n = t.add_net(craft_db::ROOT_SCOPE, "n", module).unwrap();
        t.connect_port(port, Some(n)).unwrap();
        let _ = t.commit("move the port");
        let err = write(&db.snapshot().design).unwrap_err();
        assert_eq!(err.code().as_str(), VLG0227.as_str(), "{}", err.message);
    }

    #[test]
    fn an_idle_net_with_the_name_of_a_port_it_is_not_on_is_left_out() {
        let mut db = load_db(
            "module m (input a, output y); wire n; NAND2 g (.A(a), .B(a), .Y(n)); endmodule",
            None,
        );
        let d = db.snapshot().design;
        let port = (0..d.ports.len())
            .map(craft_core::id::PortId::new)
            .find(|&p| d.name(*d.ports.name.get(p.raw())) == "y")
            .unwrap();
        let n = (0..d.nets.len())
            .map(NetId::new)
            .find(|&n| d.net_name(n) == "n")
            .unwrap();
        // The port goes to the net of the driver; nothing is left on the net `y`.
        let mut t = db.begin();
        t.connect_port(port, Some(n)).unwrap();
        let _ = t.commit("move the port");
        let text = write(&db.snapshot().design).unwrap();
        assert_eq!(text.matches("assign y = n;").count(), 1, "{text}");
        assert_eq!(text.matches(".Y(n)").count(), 1, "{text}");
    }

    /// `top` instantiates `leaf`, whose port `x` has the bits `0..4` with the range `(msb, lsb)`;
    /// the four pins of the instance are added in the order `order` (bit numbers) and each is on
    /// the net `a` of the same bit.
    fn pin_order_design(range: (i32, i32), order: [i32; 4]) -> Design {
        txn_design(|t| {
            let leaf = t.add_module("leaf");
            let rows: Vec<i32> = if range.0 > range.1 {
                (0..4).rev().collect()
            } else {
                (0..4).collect()
            };
            for b in rows {
                t.add_port(leaf, "x", Some(b), PortDir::Input).unwrap();
            }
            t.add_bus(leaf, "x", range.0, range.1, BusKind::Port)
                .unwrap();
            let top = t.add_module("top");
            let nets: Vec<_> = (0..4)
                .map(|b| {
                    t.add_net_bit(craft_db::ROOT_SCOPE, "a", Some(b), top)
                        .unwrap()
                })
                .collect();
            t.add_bus(top, "a", range.0, range.1, BusKind::Net).unwrap();
            let u = t
                .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(leaf))
                .unwrap();
            for b in order {
                let pin = t.add_pin_bit(u, "x", Some(b)).unwrap();
                t.connect(pin, Some(nets[usize::try_from(b).unwrap()]))
                    .unwrap();
            }
            t.set_top(Some(top)).unwrap();
        })
    }

    #[test]
    fn pins_of_a_vector_port_are_written_in_the_order_of_its_range() {
        let orders = [[3, 2, 1, 0], [0, 1, 2, 3], [1, 3, 0, 2], [2, 0, 3, 1]];
        for range in [(3, 0), (0, 3)] {
            let texts: Vec<String> = orders
                .iter()
                .map(|&o| write(&pin_order_design(range, o)).unwrap())
                .collect();
            for (o, t) in orders.iter().zip(&texts) {
                assert_eq!(
                    t, &texts[0],
                    "pins added in the order {o:?}, range {range:?}"
                );
            }
            assert!(texts[0].contains(".x(a)"), "{}", texts[0]);
            // The bits reach the right pins: a swapped bit cannot read back as the same design.
            let back = load_src(&texts[0]);
            assert!(back.content_eq(&load_src(&write(&back).unwrap())));
        }
    }

    #[test]
    fn a_part_of_a_bus_in_any_pin_order_is_a_part_select() {
        // Pins 3 to 1 of a descending port, added as 1, 3, 2: the part select `a[3:1]`.
        let d = txn_design(|t| {
            let leaf = t.add_module("leaf");
            for b in [3, 2, 1] {
                t.add_port(leaf, "x", Some(b), PortDir::Input).unwrap();
            }
            t.add_bus(leaf, "x", 3, 1, BusKind::Port).unwrap();
            let top = t.add_module("top");
            let n: Vec<_> = (0..4)
                .map(|b| {
                    t.add_net_bit(craft_db::ROOT_SCOPE, "a", Some(b), top)
                        .unwrap()
                })
                .collect();
            t.add_bus(top, "a", 3, 0, BusKind::Net).unwrap();
            let u = t
                .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(leaf))
                .unwrap();
            for b in [1i32, 3, 2] {
                let p = t.add_pin_bit(u, "x", Some(b)).unwrap();
                t.connect(p, Some(n[usize::try_from(b).unwrap()])).unwrap();
            }
            t.set_top(Some(top)).unwrap();
        });
        assert!(write(&d).unwrap().contains(".x(a[3:1])"));
    }

    fn txn_design(f: impl FnOnce(&mut craft_db::Txn)) -> Design {
        let mut db = Db::new();
        let mut t = db.begin();
        f(&mut t);
        let _ = t.commit("t");
        db.snapshot().design
    }

    #[test]
    fn whitespace_name_rejected() {
        let d = txn_design(|t| {
            let m = t.add_module("m");
            t.add_net(craft_db::ROOT_SCOPE, "a b", m).unwrap();
            t.set_top(Some(m)).unwrap();
        });
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0202.as_str());
    }

    #[test]
    fn no_top() {
        let d = txn_design(|t| {
            t.add_module("m");
        });
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0201.as_str());
    }

    #[test]
    fn port_bits_out_of_order_rejected() {
        let d = txn_design(|t| {
            let m = t.add_module("m");
            t.add_port(m, "p", Some(3), PortDir::Input).unwrap();
            t.add_port(m, "p", Some(1), PortDir::Input).unwrap();
            t.set_top(Some(m)).unwrap();
        });
        assert_eq!(write(&d).unwrap_err().code().as_str(), VLG0203.as_str());
    }

    /// The Supported rows a written netlist uses, read from the text and the model.
    fn met(text: &str, nl: &Netlist) -> BTreeSet<(&'static str, &'static str)> {
        fn expr(e: &Expr, out: &mut BTreeSet<(&'static str, &'static str)>) {
            match e {
                Expr::Ref { sel, .. } => match sel {
                    Some(Sel::Bit(_)) => {
                        out.insert(("syntax", "bit_select"));
                    }
                    Some(Sel::Part(..)) => {
                        out.insert(("syntax", "part_select"));
                    }
                    None => {}
                },
                Expr::Const(_) => {}
                Expr::Concat(v) => {
                    out.insert(("syntax", "concatenation"));
                    for x in v {
                        expr(x, out);
                    }
                }
                Expr::Repl(_, v) => {
                    out.insert(("syntax", "replication"));
                    for x in v {
                        expr(x, out);
                    }
                }
            }
        }
        let mut out = BTreeSet::new();
        for m in &nl.modules {
            out.insert(("keyword", "module"));
            out.insert(("keyword", "endmodule"));
            for Decl { kind, .. } in &m.decls {
                out.insert(match kind {
                    crate::verilog::DeclKind::Input => ("keyword", "input"),
                    crate::verilog::DeclKind::Output => ("keyword", "output"),
                    crate::verilog::DeclKind::Inout => ("keyword", "inout"),
                    crate::verilog::DeclKind::Wire => ("keyword", "wire"),
                    crate::verilog::DeclKind::Supply0 => ("keyword", "supply0"),
                    crate::verilog::DeclKind::Supply1 => ("keyword", "supply1"),
                });
            }
            for Assign { lhs, rhs } in &m.assigns {
                out.insert(("keyword", "assign"));
                expr(lhs, &mut out);
                expr(rhs, &mut out);
            }
            for i in &m.insts {
                match &i.conns {
                    Conns::Named(v) => {
                        for (_, e) in v {
                            out.insert(("syntax", "named_connection"));
                            match e {
                                Some(e) => expr(e, &mut out),
                                None => {
                                    out.insert(("syntax", "empty_named_connection"));
                                }
                            }
                        }
                    }
                    Conns::Ordered(_) => {
                        out.insert(("syntax", "ordered_connection"));
                    }
                }
            }
        }
        let toks = scan(text.as_bytes(), "out.v").unwrap().toks;
        if toks.iter().any(|t| t.kind == Kind::Escaped) {
            out.insert(("syntax", "escaped_identifier"));
        }
        out.extend(token_rows(text, &toks));
        out
    }

    /// The rows that only the token stream shows: a port list without directions, and literals
    /// that are all sized.
    fn token_rows(
        text: &str,
        toks: &[crate::verilog::scan::Tok],
    ) -> BTreeSet<(&'static str, &'static str)> {
        let word = |t: &crate::verilog::scan::Tok| &text[t.start()..t.end()];
        let dirs = ["input", "output", "inout"];
        let mut out = BTreeSet::new();
        let mut plain_headers = 0;
        let mut modules = 0;
        for (i, t) in toks.iter().enumerate() {
            if t.kind == Kind::Ident && word(t) == "module" {
                modules += 1;
                let close = toks[i..]
                    .iter()
                    .position(|x| x.kind == Kind::Punct(b')'))
                    .unwrap();
                let header = &toks[i..i + close];
                let has_dir = header
                    .iter()
                    .any(|x| x.kind == Kind::Ident && dirs.contains(&word(x)));
                plain_headers += usize::from(!has_dir);
            }
        }
        if modules > 0 && plain_headers == modules {
            out.insert(("syntax", "non_ansi_port_list"));
        }
        let mut sized = 0;
        let mut unsized_ = 0;
        for (i, t) in toks.iter().enumerate() {
            match t.kind {
                Kind::Based
                    if i > 0
                        && toks[i - 1].kind == Kind::Number
                        && toks[i - 1].end() == t.start() =>
                {
                    sized += 1;
                }
                Kind::Based | Kind::Unbased => unsized_ += 1,
                _ => {}
            }
        }
        if sized > 0 && unsized_ == 0 {
            out.insert(("syntax", "sized_literal"));
        }
        out
    }

    #[test]
    fn writer_emits_written_rows() {
        use crate::coverage::{Support, lookup};
        for (c, n) in WRITTEN {
            assert_eq!(
                lookup(crate::verilog::CONSTRUCTS, c, n).map(|r| r.support),
                Some(Support::Supported),
                "{c} {n}"
            );
        }
        let text = write(&load_src(SRC)).unwrap();
        let (nl, notes) = read(text.as_bytes(), "out.v").unwrap();
        assert!(
            notes
                .iter()
                .all(|d| d.severity() != craft_api::diag::Severity::Error),
            "{notes:?}"
        );
        let want: BTreeSet<_> = WRITTEN.iter().copied().collect();
        assert_eq!(met(&text, &nl), want, "{text}");
    }

    /// One random flat netlist as text: buses, joined scalars, constants, feedthroughs.
    fn netlist_text(insts: &[(u8, [Option<u8>; 3])], joins: &[(u8, u8)], outs: [u8; 3]) -> String {
        let scalars = 3usize;
        // The pool of nets an instance pin may use: a[0..3], b, w[0..2], s0..s2.
        let mut pool: Vec<String> = (0..4).map(|k| format!("a[{k}]")).collect();
        pool.push("b".to_owned());
        pool.extend((0..3).map(|k| format!("w[{k}]")));
        pool.extend((0..scalars).map(|k| format!("s{k}")));
        pool.push("1'b0".to_owned());
        pool.push("1'b1".to_owned());
        let pick = |k: u8| pool[usize::from(k) % pool.len()].clone();
        let mut s = String::from(
            "module top (a, b, y, z);\n input [3:0] a;\n input b;\n output [1:0] y;\n output z;\n \
             wire [2:0] w;\n wire s0, s1, s2;\n",
        );
        // Joins between any two nets, so buses lose bits.
        let nets = pool.len() - 2;
        for (l, r) in joins {
            let (l, r) = (&pool[usize::from(*l) % nets], &pool[usize::from(*r) % nets]);
            let _ = writeln!(s, " assign {l} = {r};");
        }
        // Output bits take ports, scalars or constants, never a wire bus bit.
        let outpool = ["a[0]", "a[3]", "b", "s0", "s1", "1'b0", "1'b1"];
        let targets = ["y[0]", "y[1]", "z"];
        for (t, o) in targets.iter().zip(&outs) {
            let _ = writeln!(
                s,
                " assign {t} = {};",
                outpool[usize::from(*o) % outpool.len()]
            );
        }
        for (n, (cell, pins)) in insts.iter().enumerate() {
            let (cell, names): (&str, &[&str]) = match cell % 3 {
                0 => ("INV", &["A", "Y"]),
                1 => ("NAND2", &["A", "B", "Y"]),
                _ => ("TIEH", &["Y"]),
            };
            let conns: Vec<String> = names
                .iter()
                .zip(pins)
                .filter_map(|(p, c)| c.map(|c| format!(".{p}({})", pick(c))))
                .collect();
            let name = if n % 3 == 0 {
                format!("\\u{n}/x ")
            } else {
                format!("u{n}")
            };
            let _ = writeln!(s, " {cell} {name} ({});", conns.join(", "));
        }
        s.push_str("endmodule\n");
        s
    }

    /// True when a net has a bit but no bus row of its module and name.
    fn has_partial_bus(d: &Design) -> bool {
        (0..d.nets.len())
            .filter(|&i| *d.nets.alive.get(i))
            .filter(|&i| d.nets.bit_of(craft_core::id::NetId::new(i)).is_some())
            .any(|i| {
                !(0..d.buses.len()).any(|b| {
                    *d.buses.alive.get(b)
                        && d.buses.module.get(b) == d.nets.parent.get(i)
                        && d.name(*d.buses.name.get(b)) == d.net_name(i)
                })
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        #[test]
        fn random_netlists_round_trip(
            insts in prop::collection::vec(
                (any::<u8>(), [prop::option::of(any::<u8>()), prop::option::of(any::<u8>()), prop::option::of(any::<u8>())]),
                0..8,
            ),
            joins in prop::collection::vec((any::<u8>(), any::<u8>()), 0..3),
            outs in [any::<u8>(), any::<u8>(), any::<u8>()],
        ) {
            let src = netlist_text(&insts, &joins, outs);
            let d = load_src(&src);
            let text = write(&d).unwrap();
            let d2 = load_src(&text);
            if !has_partial_bus(&d) {
                prop_assert!(d.content_eq(&d2), "source:\n{}\nwritten:\n{}", src, text);
            }
            let d3 = reload(&d2);
            prop_assert!(d2.content_eq(&d3), "source:\n{}\nwritten:\n{}", src, text);
            prop_assert_eq!(write(&d2).unwrap(), write(&d3).unwrap());
        }
    }
}
