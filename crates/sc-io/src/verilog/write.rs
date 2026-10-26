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
//! - A net with bits and no bus row is declared `[max:min]` over the bits present.
//! - The constant nets `<const0>` and `<const1>` are never named: a connection to one is the
//!   literal `1'b0` or `1'b1`. An unconnected bit inside a connection of a vector pin is `1'bz`.
//! - A run of pin bits that is a slice of one bus in the order of its range is a bit select, a
//!   part select or the bare name; any other connection is a concatenation.
//! - A name that is no simple identifier, or is a keyword of the construct table, is an
//!   escaped identifier: a backslash, the text and a space.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, LibCellId, ModuleId, NetId, PortId};
use sc_core::names::NameLookup;
use sc_db::{BusKind, Design, MasterRef, PortDir};

use super::constructs::CONSTRUCTS;
use crate::codes::{VLG0201, VLG0202, VLG0203};
use crate::coverage::lookup;

/// The Supported rows of [`crate::verilog::CONSTRUCTS`] that the writer emits.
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

/// A write into a `String` cannot fail.
fn put(out: &mut String, s: &str) {
    out.push_str(s);
}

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

/// The name as a Verilog identifier: plain, or escaped with a trailing space.
fn ident(name: &str) -> Res<String> {
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        return Err(Diagnostic::error(
            VLG0202,
            format!("the name {name:?} is empty or has white space and cannot be written"),
        ));
    }
    if is_simple(name) && lookup(CONSTRUCTS, "keyword", name).is_none() {
        Ok(name.to_owned())
    } else {
        Ok(format!("\\{name} "))
    }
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
    let mut seen = vec![false; d.modules.len() as usize];
    let mut order = Vec::new();
    let roots = std::iter::once(top).chain((0..d.modules.len()).map(ModuleId::new));
    for root in roots {
        if seen[root.index()] || !d.modules.is_alive(root) {
            continue;
        }
        seen[root.index()] = true;
        let mut stack = vec![(root, children(root), 0usize)];
        while let Some((module, kids, next)) = stack.last_mut() {
            if let Some(&child) = kids.get(*next) {
                *next += 1;
                if !seen[child.index()] {
                    seen[child.index()] = true;
                    stack.push((child, children(child), 0));
                }
            } else {
                order.push(*module);
                stack.pop();
            }
        }
    }
    order
}

/// A port name with its rows: a scalar or one vector.
struct PortGroup<'a> {
    name: &'a str,
    dir: PortDir,
    range: Option<(i32, i32)>,
    rows: Vec<PortId>,
}

/// One bit of a connection.
#[derive(Clone, Copy)]
enum Elem<'a> {
    Open,
    Const(bool),
    Net { name: &'a str, bit: Option<i32> },
}

/// What the writer knows about one module.
struct ModView<'a> {
    d: &'a Design,
    name: &'a str,
    ports: Vec<PortGroup<'a>>,
    port_keys: HashSet<(&'a str, Option<i32>)>,
    port_ix: HashMap<&'a str, usize>,
    bus_rows: HashMap<&'a str, (i32, i32)>,
    /// `(max, min)` of the bits present of a name that has no bus row.
    inferred: HashMap<&'a str, (i32, i32)>,
}

fn port_err(m: &str, name: &str, why: &str) -> Diagnostic {
    Diagnostic::error(VLG0203, format!("port `{name}` of module `{m}`: {why}"))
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
                        return Err(port_err(mname, name, "the directions differ"));
                    }
                    ports[g].rows.push(id);
                }
                Some(_) => {
                    return Err(port_err(mname, name, "the name repeats after another port"));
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
        let mut inferred: HashMap<&str, (i32, i32)> = HashMap::new();
        for &i in &rows.nets {
            if let Some(b) = d.nets.bit_of(NetId::new(i)) {
                let name = d.name(*d.nets.name.get(i));
                let e = inferred.entry(name).or_insert((b, b));
                e.0 = e.0.max(b);
                e.1 = e.1.min(b);
            }
        }
        Ok(Self {
            d,
            name: mname,
            ports,
            port_keys,
            port_ix,
            bus_rows,
            inferred,
        })
    }

    /// The declared range of a name that has bits.
    fn range_of(&self, name: &str) -> (i32, i32) {
        self.port_ix
            .get(name)
            .and_then(|&g| self.ports[g].range)
            .or_else(|| self.bus_rows.get(name).copied())
            .or_else(|| self.inferred.get(name).copied())
            .unwrap_or((0, 0))
    }

    fn net_name(&self, n: NetId) -> &'a str {
        self.d.name(*self.d.nets.name.get(n.raw()))
    }

    /// The net as an expression: a name, or a name and a bit.
    fn net_ref(&self, n: NetId) -> Res<String> {
        let mut s = ident(self.net_name(n))?;
        if let Some(b) = self.d.nets.bit_of(n) {
            let _ = write!(s, "[{b}]");
        }
        Ok(s)
    }

    fn elem(&self, net: Option<NetId>) -> Elem<'a> {
        let Some(n) = net else { return Elem::Open };
        let name = self.net_name(n);
        if is_const_name(name) {
            Elem::Const(name == "<const1>")
        } else {
            Elem::Net {
                name,
                bit: self.d.nets.bit_of(n),
            }
        }
    }

    /// The expression for bits, most significant first. Runs of one bus become selects.
    fn expr(&self, elems: &[Elem<'_>]) -> Res<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut i = 0;
        while i < elems.len() {
            match elems[i] {
                Elem::Open => parts.push("1'bz".to_owned()),
                Elem::Const(v) => parts.push(format!("1'b{}", u8::from(v))),
                Elem::Net { name, bit: None } => parts.push(ident(name)?),
                Elem::Net {
                    name,
                    bit: Some(first),
                } => {
                    let (msb, lsb) = self.range_of(name);
                    let step = if msb >= lsb { -1 } else { 1 };
                    let mut last = first;
                    while let Some(Elem::Net {
                        name: n2,
                        bit: Some(b2),
                    }) = elems.get(i + 1)
                    {
                        if *n2 != name || i64::from(*b2) != i64::from(last) + step {
                            break;
                        }
                        last = *b2;
                        i += 1;
                    }
                    let id = ident(name)?;
                    parts.push(if first == msb && last == lsb {
                        id
                    } else if first == last {
                        format!("{id}[{first}]")
                    } else {
                        format!("{id}[{first}:{last}]")
                    });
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
            Err(port_err(m, g.name, "a scalar port has more than one row"))
        };
    }
    let Some(bits) = bits.into_iter().collect::<Option<Vec<i32>>>() else {
        return Err(port_err(m, g.name, "a scalar and a bit share the name"));
    };
    let range = match bus {
        Some(r) => r,
        None => match bits[..] {
            [only] => (only, only),
            [a, b, ..] if i64::from(a) - i64::from(b) == 1 || i64::from(b) - i64::from(a) == 1 => {
                (a, bits[bits.len() - 1])
            }
            _ => return Err(port_err(m, g.name, "the bits do not step by one")),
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
    match &d.libs {
        Some(l) => ident(&l.master(c).name),
        None => Err(Diagnostic::error(
            VLG0201,
            "an instance of a library cell cannot be named: the design has no library set",
        )),
    }
}

/// Writes `d` as structural Verilog.
///
/// The output is deterministic. Loading it with `load` and the library set of `d` gives a
/// design equal to `d` by [`Design::content_eq`], when every net with bits has a bus row or
/// all the bits of its range, and every net has the name that the loader would give it.
///
/// # Errors
///
/// `VLG0201` when the design has no top module, `VLG0202` when a name is empty or has white
/// space, `VLG0203` when the rows of a port do not make one vector.
pub fn write(d: &Design) -> Result<String, Diagnostic> {
    let top = d.top.ok_or_else(|| {
        Diagnostic::error(
            VLG0201,
            "the design has no top module, so there is nothing to write",
        )
    })?;
    let rows = bucket(d);
    let mut out = String::new();
    for (k, m) in module_order(d, top, &rows).into_iter().enumerate() {
        if k > 0 {
            put(&mut out, "\n");
        }
        write_module(d, m, &rows[m.index()], &mut out)?;
    }
    Ok(out)
}

#[allow(
    clippy::many_single_char_names,
    reason = "short names of one long function"
)]
fn write_module(d: &Design, m: ModuleId, rows: &Rows, out: &mut String) -> Res<()> {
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
    let mut declared: HashSet<&str> = HashSet::new();
    for &i in &rows.nets {
        let n = NetId::new(i);
        let name = v.net_name(n);
        let bit = d.nets.bit_of(n);
        if is_const_name(name) || v.port_keys.contains(&(name, bit)) {
            continue;
        }
        let _ = match bit {
            None => writeln!(out, "  wire {};", ident(name)?),
            Some(_) if declared.insert(name) => {
                let (a, b) = v.range_of(name);
                writeln!(out, "  wire [{a}:{b}] {};", ident(name)?)
            }
            Some(_) => Ok(()),
        };
    }
    for &i in &rows.nets {
        let n = NetId::new(i);
        if is_const_name(v.net_name(n)) {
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
            if key == (g.name, d.ports.bit_of(p)) {
                continue;
            }
            let (port, net) = (v.port_ref(g, p)?, v.expr(&[v.elem(Some(n))])?);
            let _ = match (g.dir, is_const_name(key.0)) {
                (PortDir::Input | PortDir::Inout, false) => {
                    writeln!(out, "  assign {net} = {port};")
                }
                _ => writeln!(out, "  assign {port} = {net};"),
            };
        }
    }
    for &i in &rows.insts {
        write_inst(&v, InstId::new(i), out)?;
    }
    put(out, "endmodule\n");
    Ok(())
}

fn write_inst(v: &ModView<'_>, inst: InstId, out: &mut String) -> Res<()> {
    let d = v.d;
    let master = master_name(d, *d.insts.master.get(inst.raw()))?;
    let name = ident(d.name(*d.insts.name.get(inst.raw())))?;
    // Pins in ID order; the pins of one vector port are consecutive and carry bits.
    let mut groups: Vec<(&str, Vec<Elem<'_>>)> = Vec::new();
    let mut prev_bit = false;
    for p in d.pins_of(inst) {
        let port = d.name(*d.pins.port.get(p.raw()));
        let bit = d.pins.bit_of(p);
        let elem = v.elem(*d.pins.net.get(p.raw()));
        match groups.last_mut() {
            Some((n, e)) if *n == port && bit.is_some() && prev_bit => e.push(elem),
            _ => groups.push((port, vec![elem])),
        }
        prev_bit = bit.is_some();
    }
    let mut conns = Vec::new();
    for (port, elems) in &groups {
        if elems.iter().all(|e| matches!(e, Elem::Open)) {
            continue;
        }
        conns.push(format!("    .{}({})", ident(port)?, v.expr(elems)?));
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

    use proptest::prelude::*;
    use sc_db::{Db, Design, PortDir};

    use super::*;
    use crate::verilog::load::tests::{db_with_libs, netlists};
    use crate::verilog::{
        Assign, Conns, Decl, Expr, Netlist, Sel, VLG0201, VLG0202, VLG0203, load, read,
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

    fn load_src(src: &str) -> Design {
        let mut db = db_with_libs();
        let nl = netlists(&[src]);
        let mut t = db.begin();
        load(&nl, None, &mut t).unwrap_or_else(|e| panic!("{e:#?}"));
        let _ = t.commit("load");
        db.snapshot().design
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
            "\\D[0] (",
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

    fn txn_design(f: impl FnOnce(&mut sc_db::Txn)) -> Design {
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
            t.add_net("a b", m).unwrap();
            t.set_top(Some(m)).unwrap();
        });
        assert_eq!(write(&d).unwrap_err().code.as_str(), VLG0202.as_str());
    }

    #[test]
    fn no_top() {
        let d = txn_design(|t| {
            t.add_module("m");
        });
        assert_eq!(write(&d).unwrap_err().code.as_str(), VLG0201.as_str());
    }

    #[test]
    fn port_bits_out_of_order_rejected() {
        let d = txn_design(|t| {
            let m = t.add_module("m");
            t.add_port(m, "p", Some(3), PortDir::Input).unwrap();
            t.add_port(m, "p", Some(1), PortDir::Input).unwrap();
            t.set_top(Some(m)).unwrap();
        });
        assert_eq!(write(&d).unwrap_err().code.as_str(), VLG0203.as_str());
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
                Expr::Const(_) => {
                    out.insert(("syntax", "sized_literal"));
                }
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
            if !m.ports.is_empty() {
                out.insert(("syntax", "non_ansi_port_list"));
            }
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
        if text.contains('\\') {
            out.insert(("syntax", "escaped_identifier"));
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
                .all(|d| d.severity != sc_api::diag::Severity::Error),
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
        // Joins only between scalars, so no bus loses a bit.
        let scalar = |k: u8| match k % 4 {
            0 => "b".to_owned(),
            n => format!("s{}", n - 1),
        };
        for (l, r) in joins {
            let l = format!("s{}", l % 3);
            let _ = writeln!(s, " assign {l} = {};", scalar(*r));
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
            prop_assert!(d.content_eq(&d2), "source:\n{}\nwritten:\n{}", src, text);
            prop_assert_eq!(&text, &write(&d2).unwrap());
        }
    }
}
