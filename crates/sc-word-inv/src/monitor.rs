//! The monitor: a combinational Word IR module whose 1-bit-or-wider outputs are the properties
//! (and the assumptions) of a design, and the binding of its inputs to the state of the design.
//!
//! An input port of the monitor is bound by its name. The name is one of
//!
//! - `reg:<path>`: a register of the flattened design, by the instance names from the top
//!   (joined by `.`), a `.` and the name of the register as in the Word IR text, including its
//!   declared range (`reg:fifo_i.valid_q[2:0]`, `reg:count_q[3:0]` at the top);
//! - `reg:<path>#<row>`: a row of a `memory` op;
//! - `in:<port>`: an input port of the top module, its value in the current step;
//! - `out:<port>`: an output port of the top module, its value in the current step;
//!
//! each optionally followed by `@<hi>:<lo>` or `@<bit>`, the bits of the register, row or port
//! (bit 0 the least significant); without it, all bits. The width of the monitor port must be
//! the number of bits selected.
//!
//! An output of the monitor whose name starts with `assume_` is an assumption, any other output
//! is a property. Both must be all ones.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, WordIr};
use sc_word_lean::{Layout, PortField, layout};

use crate::codes::{WIV0006, WIV0007, WIV0008, WIV0009, WIV0010};

/// The prefix of the name of an output that is an assumption.
pub const ASSUME_PREFIX: &str = "assume_";

/// A monitor module and the Word IR that holds it.
#[derive(Clone, Debug)]
pub struct Monitor {
    /// The Word IR of the monitor (it needs none of the design).
    pub ir: WordIr,
    /// The top module of the monitor.
    pub top: String,
}

/// Where the bits of a binding come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A register of the design, the index in [`Layout::regs`].
    Reg(usize),
    /// An input port of the top, the index in [`Layout::inputs`].
    Input(usize),
    /// An output port of the top, the index in [`Layout::outputs`].
    Output(usize),
}

/// One input port of the monitor and what it reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bind {
    /// The name of the port of the monitor (the binding text).
    pub port: String,
    /// The field of `Inputs` of the monitor.
    pub field: String,
    /// What it reads.
    pub source: Source,
    /// The first bit read, counted in the entry of [`Layout::regs`] (the row of a memory, not
    /// the whole memory), the register or the port.
    pub lo: u32,
    /// The number of bits.
    pub width: u32,
}

/// The monitor, resolved against the design.
#[derive(Clone, Debug)]
pub struct MonitorInfo {
    /// The Lean names of the monitor.
    pub layout: Layout,
    /// The bindings, in the order of the input ports.
    pub binds: Vec<Bind>,
    /// The assumption outputs.
    pub assumes: Vec<PortField>,
    /// The property outputs.
    pub props: Vec<PortField>,
}

fn reg_key(leaf: &sc_word_lean::RegLeaf) -> String {
    leaf.instance
        .iter()
        .map(String::as_str)
        .chain([leaf.name.as_str()])
        .collect::<Vec<_>>()
        .join(".")
}

/// The bit range `@<hi>:<lo>` or `@<bit>` at the end of `text`: the rest, and (lo, count).
type Ranged<'a> = (&'a str, Option<(u32, u32)>);

fn split_range(text: &str) -> Result<Ranged<'_>, String> {
    let Some(at) = text.rfind('@') else {
        return Ok((text, None));
    };
    let (rest, r) = (&text[..at], &text[at + 1..]);
    let num = |s: &str| {
        s.parse::<u32>()
            .map_err(|_| format!("`{s}` is not a bit number"))
    };
    match r.split_once(':') {
        Some((hi, lo)) => {
            let (hi, lo) = (num(hi)?, num(lo)?);
            if hi < lo {
                return Err(format!("the range {hi}:{lo} has the high bit first"));
            }
            Ok((rest, Some((lo, hi - lo + 1))))
        }
        None => Ok((rest, Some((num(r)?, 1)))),
    }
}

fn bind_one(
    port: &str,
    field: &str,
    width: u32,
    design: &Layout,
    by_key: &BTreeMap<String, Vec<usize>>,
) -> Result<Bind, Diagnostic> {
    let bad = |why: String| {
        Diagnostic::new(
            WIV0006,
            format!("the monitor input `{port}` cannot be bound: {why}"),
        )
    };
    let Some((kind, rest)) = ["reg", "in", "out"]
        .iter()
        .find_map(|k| port.strip_prefix(k)?.strip_prefix(':').map(|r| (*k, r)))
    else {
        return Err(bad(
            "its name is not `reg:<path>`, `in:<port>` or `out:<port>`".to_owned(),
        ));
    };
    let (rest, range) = split_range(rest).map_err(bad)?;
    let (source, total) = match kind {
        "reg" => {
            let (path, row) = match rest.rsplit_once('#') {
                Some((p, r)) => (
                    p,
                    Some(
                        r.parse::<u32>()
                            .map_err(|_| bad(format!("`{r}` is not a row number")))?,
                    ),
                ),
                None => (rest, None),
            };
            let Some(cands) = by_key.get(path) else {
                return Err(bad(format!("no register has the path `{path}`")));
            };
            let pick: Vec<usize> = cands
                .iter()
                .copied()
                .filter(|r| match (design.regs[*r].memory, row) {
                    (true, Some(k)) => design.regs[*r].offset == k * design.regs[*r].width,
                    (false, None) => true,
                    _ => false,
                })
                .collect();
            match pick.as_slice() {
                [r] => (Source::Reg(*r), design.regs[*r].width),
                [] if row.is_none() && !cands.is_empty() => {
                    return Err(bad(format!(
                        "`{path}` is a memory: name a row with `#<row>`"
                    )));
                }
                [] => return Err(bad(format!("no register or row has the path `{rest}`"))),
                _ => {
                    return Err(bad(format!(
                        "{} registers have the path `{path}`",
                        pick.len()
                    )));
                }
            }
        }
        "in" | "out" => {
            let list = if kind == "in" {
                &design.inputs
            } else {
                &design.outputs
            };
            let Some(at) = list.iter().position(|p| p.port == rest) else {
                return Err(bad(format!(
                    "the top module has no {} port `{rest}`",
                    if kind == "in" { "input" } else { "output" }
                )));
            };
            let s = if kind == "in" {
                Source::Input(at)
            } else {
                Source::Output(at)
            };
            (s, list[at].width)
        }
        _ => unreachable!("the kind is one of the three"),
    };
    let (lo, n) = range.unwrap_or((0, total));
    if lo + n > total {
        return Err(bad(format!(
            "the bits {lo}..{} are past the {total} bits of `{rest}`",
            lo + n
        )));
    }
    if n != width {
        return Err(Diagnostic::new(
            WIV0007,
            format!("the monitor input `{port}` has {width} bits, its binding {n}"),
        ));
    }
    Ok(Bind {
        port: port.to_owned(),
        field: field.to_owned(),
        source,
        lo,
        width,
    })
}

/// Resolves `mon` against the layout of the design.
///
/// # Errors
///
/// `WIV0006` and `WIV0007` for each input that is not bound, `WIV0008` for state, `WIV0009` for
/// no property, `WIV0010` for a module name of both, and the errors of the layout of the
/// monitor (`WLN`).
pub fn resolve(mon: &Monitor, design: &Layout) -> Result<MonitorInfo, Vec<Diagnostic>> {
    let lay = layout(&mon.ir, &mon.top)?;
    let mut errs = Vec::new();
    let has_latch = mon.ir.modules().into_iter().any(|m| {
        mon.ir
            .ops_of(m)
            .iter()
            .any(|o| mon.ir.op_kind(*o) == OpKind::Latch)
    });
    if !lay.regs.is_empty() || has_latch {
        errs.push(Diagnostic::new(
            WIV0008,
            format!("the monitor `{}` has a register, latch or memory", mon.top),
        ));
    }
    for n in &lay.namespaces {
        if design.namespaces.contains(n) {
            errs.push(Diagnostic::new(
                WIV0010,
                format!("the monitor module `{n}` is also a module of the design"),
            ));
        }
    }
    let mut by_key: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (k, leaf) in design.regs.iter().enumerate() {
        by_key.entry(reg_key(leaf)).or_default().push(k);
    }
    let mut binds = Vec::new();
    for p in &lay.inputs {
        match bind_one(&p.port, &p.field, p.width, design, &by_key) {
            Ok(b) => binds.push(b),
            Err(d) => errs.push(d),
        }
    }
    let (assumes, props): (Vec<PortField>, Vec<PortField>) = lay
        .outputs
        .iter()
        .cloned()
        .partition(|p| p.port.starts_with(ASSUME_PREFIX));
    if props.is_empty() {
        errs.push(Diagnostic::new(
            WIV0009,
            format!("the monitor `{}` has no output that is a property", mon.top),
        ));
    }
    if errs.is_empty() {
        Ok(MonitorInfo {
            layout: lay,
            binds,
            assumes,
            props,
        })
    } else {
        Err(errs)
    }
}
