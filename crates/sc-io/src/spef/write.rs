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
//! - A capacitor is `<n> <node> <value>` (ground capacitor), a resistor is
//!   `<n> <node> <node> <value>`; `*CAP` and `*RES` are left out for a net without any.
//!   No trailing space ends a resistor line.
//! - Units are fixed: time `PS`, capacitance `FF`, resistance `KOHM`. Time is not used by
//!   the parasitics.
//!
//! There is no SPEF reader because the standard is not held. The round-trip guarantee is
//! checked against `OpenSTA` (`cargo xtask bench spef-roundtrip`), not against a reader here.
//!
//! Names are escaped like `addEscChar`: every character that is not an ASCII letter, digit,
//! `_`, `\` or `/` gets a backslash before it, unless the previous character is a backslash.
//! `[` and `]` are escaped in instance and net names only; the bit of a bus bit net is
//! written as an unescaped `[bit]` after the escaped bus name, so a bit of a bus whose name has
//! brackets reads back as that bit (our rule, checked by the `OpenSTA` round trip). A name
//! that is empty, has a control
//! character or a character outside ASCII, or ends in a backslash cannot be written
//! (`SPF0001`). A value that is not finite is `SPF0002`. Nothing is written when either
//! occurs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write;

use sc_api::diag::Diagnostic;

use crate::codes::{IO0002, SPF0001, SPF0002, SPF0003, SPF0004, SPF0005, SPF0006};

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

/// The direction of a port or pin (`I`, `O`, `B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpefDir {
    /// `I`.
    Input,
    /// `O`.
    Output,
    /// `B`, input and output.
    Both,
}

impl SpefDir {
    fn letter(self) -> char {
        match self {
            Self::Input => 'I',
            Self::Output => 'O',
            Self::Both => 'B',
        }
    }
}

/// The header and the sections that precede the nets.
#[derive(Debug, Clone, PartialEq)]
pub struct SpefHeader {
    /// The design name, written in quotes.
    pub design: String,
    /// Write `*NAME_MAP` and refer to nets and instances by number.
    pub name_map: bool,
    /// The ports of the design, written in `*PORTS`. None gives no `*PORTS`.
    pub ports: Vec<(String, SpefDir)>,
}

/// A node of a net.
#[derive(Debug, Clone, PartialEq)]
pub enum SpefNode {
    /// A port of the design.
    Port(String),
    /// A pin of an instance.
    Pin {
        /// The instance name.
        inst: String,
        /// The pin name.
        pin: String,
    },
    /// An internal node of the net, `<net>:<n>`.
    Internal(u32),
}

/// One entry of `*CONN`.
#[derive(Debug, Clone, PartialEq)]
pub enum SpefConn {
    /// `*P <port> <dir> [*C x y]`.
    Port {
        /// The port name.
        name: String,
        /// The direction.
        dir: SpefDir,
        /// The coordinates in micrometres.
        xy: Option<(f64, f64)>,
    },
    /// `*I <inst>:<pin> <dir> [*C x y] *D <cell>`.
    Pin {
        /// The instance name.
        inst: String,
        /// The pin name.
        pin: String,
        /// The direction.
        dir: SpefDir,
        /// The coordinates in micrometres.
        xy: Option<(f64, f64)>,
        /// The name of the cell of the instance.
        cell: String,
    },
}

/// The parasitics of one net. The total capacitance in `*D_NET` is the sum of `caps`, in order.
#[derive(Debug, Clone, PartialEq)]
pub struct SpefNet {
    /// The net name; for a bus bit, the name of the bus.
    pub name: String,
    /// The bit of a bus bit, written as `[bit]` after the name. Brackets in `name` are
    /// escaped, so the bit of a bus whose name has brackets reads back as that bit.
    pub bit: Option<i32>,
    /// The connections.
    pub conns: Vec<SpefConn>,
    /// The ground capacitors in fF.
    pub caps: Vec<(SpefNode, f64)>,
    /// The resistors in kOhm.
    pub res: Vec<(SpefNode, SpefNode, f64)>,
}

fn bad_name(what: &str, name: &str, why: &str) -> Diagnostic {
    Diagnostic::new(
        SPF0001,
        format!("the {what} name {name:?} {why} and cannot be written"),
    )
}

/// The written text of the name of `net`: the escaped name, with its brackets escaped, and the
/// bit of a bus bit as an unescaped `[bit]`.
fn net_text(net: &SpefNet) -> Result<String, Diagnostic> {
    let base = escape("net", &net.name, true)?;
    Ok(match net.bit {
        Some(b) => format!("{base}[{b}]"),
        None => base,
    })
}

/// `addEscChar`: escapes `name`, with the brackets only when `esc_brackets`.
pub(super) fn escape(what: &str, name: &str, esc_brackets: bool) -> Result<String, Diagnostic> {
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
    if name.ends_with('\\') {
        return Err(bad_name(what, name, "ends in a backslash"));
    }
    let is_plain = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(c, '_' | '/')
            || (!esc_brackets && matches!(c, '[' | ']'))
    };
    let mut out = String::with_capacity(name.len() + 2);
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // A backslash the caller wrote must escape a character that needs it, so the
            // output decodes to the name: `a\b` and `ab` would otherwise be the same name.
            match chars.next() {
                Some(n) if n != '\\' && !is_plain(n) => {
                    out.push('\\');
                    out.push(n);
                }
                _ => {
                    return Err(bad_name(
                        what,
                        name,
                        "has a backslash that is not followed by a character that needs one",
                    ));
                }
            }
        } else {
            if !is_plain(c) {
                out.push('\\');
            }
            out.push(c);
        }
    }
    Ok(out)
}

pub(super) fn number(what: &str, v: f64, non_negative: bool) -> Result<String, Diagnostic> {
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

/// The smallest and largest magnitude of a nonzero value that is written. Our own range, proposed:
/// no held source gives one; `bench spef-roundtrip` shows `OpenSTA` reads 1e-9 fF and 1e6 kOhm back.
const MIN_VALUE: f64 = 1e-12;
const MAX_VALUE: f64 = 1e12;

/// The names and ids of one write.
struct Namer<'a> {
    map: bool,
    insts: BTreeMap<&'a str, usize>,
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
        names.extend(net.caps.iter().filter_map(|(n, _)| node_inst(n)));
        for (a, b, _) in &net.res {
            names.extend(node_inst(a));
            names.extend(node_inst(b));
        }
    }
    names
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
        let nodes = net
            .caps
            .iter()
            .map(|(n, _)| n)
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
                        "the pin {inst:?}/{pin:?} of the net {:?} has the text of an internal node of the net",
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
/// `SPF0001` for a name that cannot be written, `SPF0002` for a value that is not finite.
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
    let namer = Namer {
        map: h.name_map,
        insts,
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
        net.caps.iter().map(|(_, c)| c).sum(),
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
                let _ = writeln!(
                    s,
                    "*I {} {}{} *D {}",
                    namer.pin(inst, pin)?,
                    dir.letter(),
                    coords(*xy)?,
                    escape("cell", cell, false)?
                );
            }
        }
    }
    if !net.caps.is_empty() {
        s.push_str("*CAP\n");
        for (k, (node, c)) in net.caps.iter().enumerate() {
            let _ = writeln!(
                s,
                "{} {} {}",
                k + 1,
                namer.node(net, id, node)?,
                number("capacitance", *c, true)?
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
/// `SPF0001`, `SPF0002` (nothing is written), or `IO0002` when `out` fails.
pub fn write_spef(h: &SpefHeader, nets: &[SpefNet], out: &mut dyn Write) -> Result<(), Diagnostic> {
    let text = write_spef_string(h, nets)?;
    out.write_all(text.as_bytes())
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write the SPEF output: {e}")))
}
