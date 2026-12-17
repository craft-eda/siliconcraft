//! Writes net parasitics as SPEF.
//!
//! Provenance of the syntax: the IEEE Std 1481 text is not held, so the constructs follow
//! the SPEF writers of `OpenROAD` (BSD-3-Clause, commit in `nix/openroad-rev.nix`):
//!
//! - `src/rcx/src/extSpef.cpp` (`SpefHeader::string`, `extSpef::writeNetMap`, `writeInstMap`,
//!   `writeBlockPorts`, `writeDnet`, `writeITerm`, `writePort`, `writeCapITerm`,
//!   `writeCapPort`, `writeNodeCap`, `writeRes`, `writeNode`, `writeITermNode`, `addEscChar`)
//!   for the layout, the name map, the node names (`*<id>:<pin>`, `*<net id>:<n>`), the
//!   `*C x y` coordinates and the escaping of names;
//! - `src/dbSta/src/SpefWriter.cc` (`SpefWriter::writeHeader`, `getIoDirectionText`,
//!   `writeNet`) for the direction letters `I`, `O` and `B` and the upper-case unit words.
//!
//! Only constructs those writers emit are written. Differences from them:
//!
//! - Numbers are written as the shortest decimal text that reads back to the same `f64`
//!   (Rust `Display`), not C `%g` (six digits) or `%f`. `-0.0` is written as `0`.
//! - Nothing depends on the clock or the machine: `*DATE` is a fixed text of our own.
//! - A capacitor is `<n> <node> <value>` (ground capacitor) or `<n> <node> <node> <value>`
//!   (coupling capacitor), a resistor is `<n> <node> <node> <value>`; `*CAP` and `*RES` are
//!   left out for a net without any.
//!   No trailing space ends a resistor line.
//! - Units are fixed: time `PS`, capacitance `FF`, resistance `KOHM`. Time is not used by
//!   the parasitics.
//!
//! Names are escaped like `addEscChar`: every character that is not an ASCII letter, digit,
//! `_` or `/` gets a backslash before it, so a backslash of a name is written as two.
//! `[` and `]` are escaped in instance and net names only; the bit of a bus bit net is
//! written as an unescaped `[bit]` after the escaped bus name, so a bit of a bus whose name has
//! brackets reads back as that bit (our rule). A name that is empty, has a control character
//! or a character outside ASCII cannot be written (`SPF0001`). A value
//! that is not finite is `SPF0002`. The total of `*D_NET` is the sum of all capacitors, ground
//! and coupling. Nothing is written when any check fails.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write;

use sc_api::diag::Diagnostic;

use crate::codes::{SPF0001, SPF0002, SPF0003, SPF0004, SPF0005, SPF0006, SPF0007, SPF0008};
use crate::model::{SpefConn, SpefHeader, SpefNet, SpefNode, SpefPartner};

/// The constructs the writer emits, as (kind, keyword).
pub const WRITTEN: &[(&str, &str)] = &[
    ("header", "*SPEF"),
    ("header", "*DESIGN"),
    ("header", "*DATE"),
    ("header", "*VENDOR"),
    ("header", "*PROGRAM"),
    ("header", "*VERSION"),
    ("header", "*DESIGN_FLOW"),
    ("header", "*DIVIDER"),
    ("header", "*DELIMITER"),
    ("header", "*BUS_DELIMITER"),
    ("header", "*T_UNIT"),
    ("header", "*C_UNIT"),
    ("header", "*R_UNIT"),
    ("header", "*L_UNIT"),
    ("section", "*NAME_MAP"),
    ("section", "*PORTS"),
    ("section", "*D_NET"),
    ("section", "*CONN"),
    ("section", "*CAP"),
    ("section", "*RES"),
    ("section", "*END"),
    ("connection", "*P"),
    ("connection", "*I"),
    ("connection", "*C"),
    ("connection", "*D"),
];

fn bad_name(what: &str, name: &str, why: &str) -> Diagnostic {
    Diagnostic::new(
        SPF0001,
        format!("the {what} name {name:?} {why} and cannot be written"),
    )
}

/// The written text of the name of `net`: the escaped name, with its brackets escaped, and the
/// bit of a bus bit as an unescaped `[bit]`.
fn net_text(net: &SpefNet) -> Result<String, Diagnostic> {
    net_text_of(&net.name, net.bit)
}

/// [`net_text`] of a net given by its name and bit.
fn net_text_of(name: &str, bit: Option<i32>) -> Result<String, Diagnostic> {
    let base = escape("net", name, true)?;
    Ok(match bit {
        Some(b) => format!("{base}[{b}]"),
        None => base,
    })
}

/// `addEscChar`: escapes `name`, with the brackets only when `esc_brackets`.
pub(crate) fn escape(what: &str, name: &str, esc_brackets: bool) -> Result<String, Diagnostic> {
    if name.is_empty() {
        return Err(bad_name(what, name, "is empty"));
    }
    if name.chars().any(|c| !c.is_ascii() || c.is_ascii_control()) {
        return Err(bad_name(
            what,
            name,
            "has a control character or a character outside ASCII",
        ));
    }
    let is_plain = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(c, '_' | '/')
            || (!esc_brackets && matches!(c, '[' | ']'))
    };
    let mut out = String::with_capacity(name.len() + 2);
    for c in name.chars() {
        if !is_plain(c) {
            out.push('\\');
        }
        out.push(c);
    }
    // A token that starts with `//` or `/*` would read as a comment: escape its first `/`.
    if name.starts_with("//") || name.starts_with("/*") {
        out.insert(0, '\\');
    }
    Ok(out)
}

pub(crate) fn number(what: &str, v: f64, non_negative: bool) -> Result<String, Diagnostic> {
    if !v.is_finite() {
        return Err(Diagnostic::new(
            SPF0002,
            format!("the {what} {v} is not a finite number"),
        ));
    }
    if (non_negative && v < 0.0) || (v != 0.0 && !(MIN_VALUE..=MAX_VALUE).contains(&v.abs())) {
        let sign = if non_negative { "zero or in" } else { "in" };
        return Err(Diagnostic::new(
            SPF0006,
            format!(
                "the {what} {v} is outside the range the writer writes: {sign} \
                 {MIN_VALUE:e} to {MAX_VALUE:e}{}",
                if non_negative {
                    ""
                } else {
                    " in magnitude, or zero"
                }
            ),
        ));
    }
    // `-0.0 == 0.0`, so one zero is written.
    Ok(format!("{}", if v == 0.0 { 0.0 } else { v }))
}

/// The smallest and largest magnitude of a nonzero value that is written. Our own range: no
/// held source gives one.
const MIN_VALUE: f64 = 1e-12;
const MAX_VALUE: f64 = 1e12;

/// The names and ids of one write.
struct Namer<'a> {
    map: bool,
    insts: BTreeMap<&'a str, usize>,
    /// The written text of each net name, with the id of the net (counted from 1).
    nets: BTreeMap<String, usize>,
}

impl Namer<'_> {
    fn pin(&self, inst: &str, pin: &str) -> Result<String, Diagnostic> {
        let pin = escape("pin", pin, false)?;
        Ok(if self.map {
            format!("*{}:{pin}", self.insts[inst])
        } else {
            format!("{}:{pin}", escape("instance", inst, true)?)
        })
    }

    /// The text of a coupling partner. `validate` has checked that its net and instance exist.
    fn partner(&self, p: &SpefPartner) -> Result<String, Diagnostic> {
        match p {
            SpefPartner::Port(p) => escape("port", p, false),
            SpefPartner::Pin { inst, pin } => self.pin(inst, pin),
            SpefPartner::Node { net, bit, n } => {
                let text = net_text_of(net, *bit)?;
                Ok(if self.map {
                    format!("*{}:{n}", self.nets[&text])
                } else {
                    format!("{text}:{n}")
                })
            }
        }
    }

    fn node(&self, net: &SpefNet, net_id: usize, n: &SpefNode) -> Result<String, Diagnostic> {
        match n {
            SpefNode::Port(p) => escape("port", p, false),
            SpefNode::Pin { inst, pin } => self.pin(inst, pin),
            SpefNode::Internal(i) => Ok(if self.map {
                format!("*{net_id}:{i}")
            } else {
                format!("{}:{i}", net_text(net)?)
            }),
        }
    }
}

fn coords(xy: Option<(f64, f64)>) -> Result<String, Diagnostic> {
    xy.map_or(Ok(String::new()), |(x, y)| {
        Ok(format!(
            " *C {} {}",
            number("x coordinate", x, false)?,
            number("y coordinate", y, false)?
        ))
    })
}

fn node_inst(n: &SpefNode) -> Option<&str> {
    match n {
        SpefNode::Pin { inst, .. } => Some(inst),
        _ => None,
    }
}

/// The instance names of all nets, in name order.
fn instance_names(nets: &[SpefNet]) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    for net in nets {
        for c in &net.conns {
            if let SpefConn::Pin { inst, .. } = c {
                names.insert(inst.as_str());
            }
        }
        for c in &net.caps {
            names.extend(node_inst(&c.a));
            if let Some(SpefPartner::Pin { inst, .. }) = &c.b {
                names.insert(inst.as_str());
            }
        }
        for (a, b, _) in &net.res {
            names.extend(node_inst(a));
            names.extend(node_inst(b));
        }
    }
    names
}

fn as_pin(n: &SpefNode) -> Option<(&str, &str)> {
    match n {
        SpefNode::Pin { inst, pin } => Some((inst, pin)),
        _ => None,
    }
}

fn partner_pin(p: Option<&SpefPartner>) -> Option<(&str, &str)> {
    match p {
        Some(SpefPartner::Pin { inst, pin }) => Some((inst, pin)),
        _ => None,
    }
}

/// Checks the nets before anything is written.
fn validate(nets: &[SpefNet], name_map: bool) -> Result<(), Diagnostic> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for (i, net) in nets.iter().enumerate() {
        let esc = net_text(net)?;
        if let Some(first) = seen.insert(esc, i) {
            return Err(Diagnostic::new(
                SPF0003,
                format!(
                    "the net name {:?} is used by the nets {} and {} (counted from 1)",
                    net.name,
                    first + 1,
                    i + 1
                ),
            ));
        }
    }
    for net in nets {
        for c in &net.caps {
            if let Some(SpefPartner::Node {
                net: other, bit, ..
            }) = &c.b
                && !seen.contains_key(&net_text_of(other, *bit)?)
            {
                return Err(Diagnostic::new(
                    SPF0008,
                    format!(
                        "the coupling partner of a capacitor of the net {:?} is a node of the net \
                         {other:?}, which is not one of the nets written",
                        net.name
                    ),
                ));
            }
        }
        let listed = |n: &SpefNode| match n {
            SpefNode::Internal(_) => true,
            SpefNode::Port(p) => net
                .conns
                .iter()
                .any(|c| matches!(c, SpefConn::Port { name, .. } if name == p)),
            SpefNode::Pin { inst, pin } => net.conns.iter().any(
                |c| matches!(c, SpefConn::Pin { inst: i2, pin: p2, .. } if i2 == inst && p2 == pin),
            ),
        };
        // The partner of a coupling capacitor belongs to another net and is not checked.
        let nodes = net
            .caps
            .iter()
            .map(|c| &c.a)
            .chain(net.res.iter().flat_map(|(a, b, _)| [a, b]));
        for n in nodes {
            if !listed(n) {
                return Err(Diagnostic::new(
                    SPF0004,
                    format!(
                        "the node {n:?} of the net {:?} is neither a connection of the net nor an internal node",
                        net.name
                    ),
                ));
            }
        }
        // The same holds for a pin in a capacitor or resistor, which is read by its text and
        // not by its place in `*CONN`: its text must not be an internal node of any net.
        if !name_map {
            let pins = net
                .caps
                .iter()
                .flat_map(|c| [as_pin(&c.a), partner_pin(c.b.as_ref())])
                .chain(net.res.iter().flat_map(|(a, b, _)| [as_pin(a), as_pin(b)]))
                .flatten();
            for (inst, pin) in pins {
                if !pin.is_empty()
                    && pin.bytes().all(|b| b.is_ascii_digit())
                    && seen.contains_key(&escape("instance", inst, true)?)
                {
                    return Err(Diagnostic::new(
                        SPF0005,
                        format!(
                            "the pin {} in a capacitor or resistor of the net {:?} has the text of an internal node of a net",
                            sc_core::hier_name::object(&format!("{inst:?}"), &format!("{pin:?}")),
                            net.name
                        ),
                    ));
                }
            }
        }
        // Without the name map `<instance>:<pin>` and `<net>:<n>` must not be the same text.
        for c in &net.conns {
            if let SpefConn::Pin { inst, pin, .. } = c
                && !name_map
                && !pin.is_empty()
                && pin.bytes().all(|b| b.is_ascii_digit())
                && escape("instance", inst, true)? == net_text(net)?
            {
                return Err(Diagnostic::new(
                    SPF0005,
                    format!(
                        "the pin {} of the net {:?} has the text of an internal node of the net",
                        sc_core::hier_name::object(&format!("{inst:?}"), &format!("{pin:?}")),
                        net.name
                    ),
                ));
            }
        }
    }
    Ok(())
}

const HEADER: &str = "*SPEF \"ieee 1481-1999\"\n";
const HEADER_REST: &str = "*DATE \"1970-01-01 00:00:00\"\n\
     *VENDOR \"SiliconCraft\"\n\
     *PROGRAM \"SiliconCraft\"\n\
     *VERSION \"1.0\"\n\
     *DESIGN_FLOW \"NAME_SCOPE LOCAL\" \"PIN_CAP NONE\"\n\
     *DIVIDER /\n\
     *DELIMITER :\n\
     *BUS_DELIMITER []\n\
     *T_UNIT 1 PS\n\
     *C_UNIT 1 FF\n\
     *R_UNIT 1 KOHM\n\
     *L_UNIT 1 HENRY\n";

/// The SPEF text. Nothing is produced when a name or a value cannot be written.
///
/// # Errors
///
/// `SPF0001` to `SPF0006` or `SPF0008`: a name or a value that cannot be written, a duplicate
/// net name, a node outside the net, a coupling partner in an unknown net.
pub fn write_spef_string(h: &SpefHeader, nets: &[SpefNet]) -> Result<String, Diagnostic> {
    let design = h.design.as_str();
    if design.is_empty()
        || design
            .chars()
            .any(|c| !c.is_ascii() || c.is_ascii_control() || c == '"' || c == '\\')
    {
        return Err(bad_name(
            "design",
            design,
            "is empty or has a quote, a backslash, a control character or a character outside ASCII",
        ));
    }
    validate(nets, h.name_map)?;
    let mut s = String::from(HEADER);
    let _ = writeln!(s, "*DESIGN \"{design}\"");
    s.push_str(HEADER_REST);

    // Instance ids follow the net ids, in name order.
    let mut insts: BTreeMap<&str, usize> = BTreeMap::new();
    if h.name_map {
        for (k, name) in instance_names(nets).into_iter().enumerate() {
            insts.insert(name, nets.len() + 1 + k);
        }
        s.push_str("\n*NAME_MAP\n");
        for (i, net) in nets.iter().enumerate() {
            let _ = writeln!(s, "*{} {}", i + 1, net_text(net)?);
        }
        for (name, id) in &insts {
            let _ = writeln!(s, "*{id} {}", escape("instance", name, true)?);
        }
    }
    let mut net_ids = BTreeMap::new();
    for (i, net) in nets.iter().enumerate() {
        net_ids.insert(net_text(net)?, i + 1);
    }
    let namer = Namer {
        map: h.name_map,
        insts,
        nets: net_ids,
    };

    if !h.ports.is_empty() {
        s.push_str("\n*PORTS\n");
        for (name, dir) in &h.ports {
            let _ = writeln!(s, "{} {}", escape("port", name, false)?, dir.letter());
        }
    }

    for (i, net) in nets.iter().enumerate() {
        write_net(&mut s, &namer, i + 1, net)?;
    }
    Ok(s)
}

fn write_net(
    s: &mut String,
    namer: &Namer<'_>,
    id: usize,
    net: &SpefNet,
) -> Result<(), Diagnostic> {
    let total = number(
        "total capacitance",
        net.caps.iter().map(|c| c.ff).sum(),
        true,
    )?;
    if namer.map {
        let _ = write!(s, "\n*D_NET *{id} {total}\n");
    } else {
        let _ = write!(s, "\n*D_NET {} {total}\n", net_text(net)?);
    }
    s.push_str("*CONN\n");
    for c in &net.conns {
        match c {
            SpefConn::Port { name, dir, xy } => {
                let _ = writeln!(
                    s,
                    "*P {} {}{}",
                    escape("port", name, false)?,
                    dir.letter(),
                    coords(*xy)?
                );
            }
            SpefConn::Pin {
                inst,
                pin,
                dir,
                xy,
                cell,
            } => {
                let cell = match cell {
                    Some(c) => format!(" *D {}", escape("cell", c, false)?),
                    None => String::new(),
                };
                let _ = writeln!(
                    s,
                    "*I {} {}{}{cell}",
                    namer.pin(inst, pin)?,
                    dir.letter(),
                    coords(*xy)?,
                );
            }
        }
    }
    if !net.caps.is_empty() {
        s.push_str("*CAP\n");
        for (k, c) in net.caps.iter().enumerate() {
            let partner = match &c.b {
                Some(b) => format!(" {}", namer.partner(b)?),
                None => String::new(),
            };
            let _ = writeln!(
                s,
                "{} {}{partner} {}",
                k + 1,
                namer.node(net, id, &c.a)?,
                number("capacitance", c.ff, true)?
            );
        }
    }
    if !net.res.is_empty() {
        s.push_str("*RES\n");
        for (k, (a, b, r)) in net.res.iter().enumerate() {
            let _ = writeln!(
                s,
                "{} {} {} {}",
                k + 1,
                namer.node(net, id, a)?,
                namer.node(net, id, b)?,
                number("resistance", *r, true)?
            );
        }
    }
    s.push_str("*END\n");
    Ok(())
}

/// Writes the SPEF text of `nets` to `out`.
///
/// # Errors
///
/// `SPF0001` to `SPF0006`, `SPF0008` (nothing is written), or `SPF0007` when `out` fails.
pub fn write_spef(h: &SpefHeader, nets: &[SpefNet], out: &mut dyn Write) -> Result<(), Diagnostic> {
    let text = write_spef_string(h, nets)?;
    out.write_all(text.as_bytes())
        .map_err(|e| Diagnostic::new(SPF0007, format!("cannot write the SPEF output: {e}")))
}
