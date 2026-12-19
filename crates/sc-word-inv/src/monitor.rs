//! Monitors: Word IR modules that state the properties and the assumptions of a design, with
//! state of their own, and the binding of their inputs.
//!
//! A monitor is a module of a Word IR text (written by hand or by the frontend from a small
//! `SystemVerilog` file). Its registers are clocked by the clock of the design (an input port with
//! the name of the clock port of the design; it is not bound) and are reset, if at all, by the
//! reset of the design, which a bound input carries (`in:<reset port>`); a register without
//! reset starts at a free value, as every register of the design does. A register of a monitor
//! is part of the checked state: a latch of the AIG, and a field of the Lean state.
//!
//! Every other input port of a monitor is bound by its name. The name is one of
//!
//! - `reg:<path>`: a register of the flattened design, by the instance names from the top
//!   (joined by `.`), a `.` and the name of the register as in the Word IR text, including its
//!   declared range (`reg:fifo_i.valid_q[2:0]`, `reg:count_q[3:0]` at the top);
//! - `reg:<path>#<row>`: a row of a `memory` op;
//! - `in:<port>`: an input port of the top module, its value in the current step;
//! - `out:<port>`: an output port of the top module, its value in the current step;
//! - `mon:<monitor>.<register>`: a register of another monitor (or the same) by the name of its
//!   top module and the name of the register in that module, as in the Word IR text (the
//!   registers of the top module of a monitor only);
//!
//! each optionally followed by `@<hi>:<lo>` or `@<bit>`, the bits of the register, row or port
//! (bit 0 the least significant); without it, all bits. A `\` before a character is dropped (the
//! frontend writes a port declared as an escaped identifier that way). The width of the monitor
//! port must be the number of bits selected. A monitor reads the pre-state (the current value of
//! the registers) of the step, never the next one.
//!
//! An output of a monitor whose name starts with `assume_` is an assumption, any other output
//! is a property. Both must be all ones.
//!
//! The monitors are composed in Word IR text: one module `sc_monitors` that instantiates each
//! monitor (a register that another monitor reads gets an extra output port on its module, in
//! the text only), takes the bound values of the design as input ports, and has one output for
//! each output of a monitor. The AIG and the Lean export of the composition are the ones of any
//! Word IR module.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_equiv_word::read_text;
use sc_word::WordIr;
use sc_word_lean::{Layout, layout};

use crate::codes::{WIV0006, WIV0007, WIV0009, WIV0010, WIV0011};

/// The prefix of the name of an output that is an assumption.
pub const ASSUME_PREFIX: &str = "assume_";

/// The module that composes the monitors.
pub const COMP_TOP: &str = "sc_monitors";

/// The input port of the composition that is the clock.
pub const COMP_CLOCK: &str = "clk";

/// A monitor: the Word IR text that holds its module, and the module.
#[derive(Clone, Debug)]
pub struct Monitor {
    /// The Word IR text (it needs none of the design; it may hold more modules, which it
    /// instantiates).
    pub text: String,
    /// The name of the file, for messages.
    pub file: String,
    /// The top module of the monitor.
    pub top: String,
}

/// Where the bits of a binding come from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// A register of the design, the index in [`Layout::regs`].
    Reg(usize),
    /// An input port of the top, the index in [`Layout::inputs`].
    Input(usize),
    /// An output port of the top, the index in [`Layout::outputs`].
    Output(usize),
}

/// One input port of the composition and the bits of the design it reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bind {
    /// A binding text that names it (the first monitor port that reads these bits).
    pub text: String,
    /// The field of `Inputs` of the composition.
    pub field: String,
    /// What it reads.
    pub source: Source,
    /// The first bit read, counted in the entry of [`Layout::regs`] (the row of a memory, not
    /// the whole memory), the register or the port.
    pub lo: u32,
    /// The number of bits.
    pub width: u32,
}

/// An output of the composition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutPort {
    /// The field of `Outputs` of the composition.
    pub field: String,
    /// The width in bits.
    pub width: u32,
    /// The monitor and its port, for messages.
    pub label: String,
}

/// The composition of the monitors, resolved against the design.
#[derive(Clone, Debug)]
pub struct MonitorInfo {
    /// The Word IR of the composition and the monitors.
    pub ir: WordIr,
    /// The Word IR text of the composition and the monitors.
    pub text: String,
    /// The Lean names of the composition.
    pub layout: Layout,
    /// The input ports of the composition (all but the clock), in order.
    pub binds: Vec<Bind>,
    /// The assumption outputs.
    pub assumes: Vec<OutPort>,
    /// The property outputs.
    pub props: Vec<OutPort>,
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

/// The name without the escapes of an escaped identifier: the frontend writes the port
/// `\reg:a.b[1:0] ` as `reg:a\.b\[1:0\]`, a `\` before a character stands for it.
fn unescape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// What a binding text selects, before the widths are checked.
enum Wire {
    /// Bits of the design: index in the binds of the composition.
    Design(usize),
    /// A register of monitor `monitor` (index in the list), by the index in its layout.
    Mon { monitor: usize, reg: usize },
}

/// A parsed monitor of the list.
struct Parsed {
    top: String,
    text: String,
    layout: Layout,
}

fn bad(port: &str, why: &str) -> Diagnostic {
    Diagnostic::new(
        WIV0006,
        format!("the monitor input `{port}` cannot be bound: {why}"),
    )
}

/// The register `path` of the top module of a monitor.
fn mon_reg(lay: &Layout, path: &str) -> Result<usize, String> {
    let found: Vec<usize> = lay
        .regs
        .iter()
        .enumerate()
        .filter(|(_, r)| r.instance.is_empty() && r.name == path)
        .map(|(k, _)| k)
        .collect();
    match found.as_slice() {
        [k] if !lay.regs[*k].memory => Ok(*k),
        [k] if lay.regs[*k].memory => Err(format!("`{path}` is a memory")),
        [] => Err(format!("no register `{path}` in the top module")),
        _ => Err(format!("{} registers are named `{path}`", found.len())),
    }
}

/// The `Source` of a design binding with the number of bits of its register, row or port.
fn design_source(
    port: &str,
    kind: &str,
    rest: &str,
    design: &Layout,
    by_key: &BTreeMap<String, Vec<usize>>,
) -> Result<(Source, u32), Diagnostic> {
    if kind == "reg" {
        let (path, row) = match rest.rsplit_once('#') {
            Some((p, r)) => (
                p,
                Some(
                    r.parse::<u32>()
                        .map_err(|_| bad(port, &format!("`{r}` is not a row number")))?,
                ),
            ),
            None => (rest, None),
        };
        let Some(cands) = by_key.get(path) else {
            return Err(bad(port, &format!("no register has the path `{path}`")));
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
        return match pick.as_slice() {
            [r] => Ok((Source::Reg(*r), design.regs[*r].width)),
            [] if row.is_none() => Err(bad(
                port,
                &format!("`{path}` is a memory: name a row with `#<row>`"),
            )),
            [] => Err(bad(
                port,
                &format!("no register or row has the path `{rest}`"),
            )),
            _ => Err(bad(
                port,
                &format!("{} registers have the path `{path}`", pick.len()),
            )),
        };
    }
    let list = if kind == "in" {
        &design.inputs
    } else {
        &design.outputs
    };
    let Some(at) = list.iter().position(|p| p.port == rest) else {
        return Err(bad(
            port,
            &format!(
                "the top module has no {} port `{rest}`",
                if kind == "in" { "input" } else { "output" }
            ),
        ));
    };
    let s = if kind == "in" {
        Source::Input(at)
    } else {
        Source::Output(at)
    };
    Ok((s, list[at].width))
}

/// Resolves the binding text of the input `port` of a monitor, of `width` bits.
fn bind_one(
    port: &str,
    width: u32,
    design: &Layout,
    by_key: &BTreeMap<String, Vec<usize>>,
    mons: &[Parsed],
    binds: &mut Vec<(Source, u32, u32, String)>,
) -> Result<Wire, Diagnostic> {
    let plain = unescape(port);
    let Some((kind, rest)) = ["reg", "in", "out", "mon"]
        .iter()
        .find_map(|k| plain.strip_prefix(k)?.strip_prefix(':').map(|r| (*k, r)))
    else {
        return Err(bad(
            port,
            "its name is not `reg:<path>`, `in:<port>`, `out:<port>` or `mon:<monitor>.<register>`",
        ));
    };
    let (rest, range) = split_range(rest).map_err(|why| bad(port, &why))?;
    let (wire_or_source, total) = if kind == "mon" {
        let Some((t, rest)) = mons.iter().enumerate().find_map(|(t, m)| {
            rest.strip_prefix(m.top.as_str())?
                .strip_prefix('.')
                .map(|r| (t, r))
        }) else {
            return Err(bad(port, "no monitor has the name before the `.`"));
        };
        let reg = mon_reg(&mons[t].layout, rest).map_err(|why| bad(port, &why))?;
        (Err((t, reg)), mons[t].layout.regs[reg].width)
    } else {
        let (s, w) = design_source(port, kind, rest, design, by_key)?;
        (Ok(s), w)
    };
    let (lo, n) = range.unwrap_or((0, total));
    if kind == "mon" && (lo, n) != (0, total) {
        return Err(bad(
            port,
            "a `mon:` binding names the whole register, without a bit range",
        ));
    }
    if lo + n > total {
        return Err(bad(
            port,
            &format!(
                "the bits {lo}..{} are past the {total} bits of `{rest}`",
                lo + n
            ),
        ));
    }
    if n != width {
        return Err(Diagnostic::new(
            WIV0007,
            format!("the monitor input `{port}` has {width} bits, its binding {n}"),
        ));
    }
    Ok(match wire_or_source {
        Ok(source) => {
            let at = binds
                .iter()
                .position(|b| b.0 == source && b.1 == lo && b.2 == n)
                .unwrap_or_else(|| {
                    binds.push((source, lo, n, port.to_owned()));
                    binds.len() - 1
                });
            Wire::Design(at)
        }
        Err((monitor, reg)) => Wire::Mon { monitor, reg },
    })
}

/// `s` as the text of a string of the Word IR text format.
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The text of the module `top` with one more `output` for each register `(name, port)`.
fn add_outputs(text: &str, top: &str, adds: &[(String, String)]) -> Result<String, String> {
    let head = format!("module \"{}\"", quote(top));
    let mut out = Vec::new();
    let mut inside = false;
    let mut found: BTreeMap<usize, String> = BTreeMap::new();
    for line in text.lines() {
        let t = line.trim_start();
        if !inside && line.starts_with(&head) {
            inside = true;
        } else if inside && line.trim_end() == "}" {
            for (k, (_, port)) in adds.iter().enumerate() {
                let Some(id) = found.get(&k) else {
                    return Err(format!("the register of `{port}` is not in the text"));
                };
                out.push(format!("  output \"{}\" {id}", quote(port)));
            }
            inside = false;
        } else if inside && t.starts_with('%') {
            for (k, (name, _)) in adds.iter().enumerate() {
                let pat = format!(" = reg \"{}\"", quote(name));
                if let Some(at) = t.find(&pat) {
                    found.entry(k).or_insert_with(|| t[..at].to_owned());
                }
            }
        }
        out.push(line.to_owned());
    }
    Ok(out.join("\n") + "\n")
}

fn ident(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn unique(names: &mut Vec<String>, base: &str) -> String {
    let mut n = base.to_owned();
    let mut k = 1;
    while names.contains(&n) {
        n = format!("{base}_{k}");
        k += 1;
    }
    names.push(n.clone());
    n
}

/// Composes `mons` and resolves their bindings against the layout of the design.
///
/// `clock` is the name of the clock port of the design and of the monitors.
///
/// # Errors
///
/// The errors of the reader and the layout (`WLN`), `WIV0006` and `WIV0007` for each input that
/// is not bound, `WIV0009` for a monitor without output or no property at all, `WIV0010` for a
/// module name of both the monitors and the design, `WIV0011` for a text that cannot be
/// composed.
#[allow(
    clippy::too_many_lines,
    reason = "one pass: read, bind, expose, compose, read again"
)]
pub fn resolve(
    mons: &[Monitor],
    design: &Layout,
    clock: &str,
) -> Result<MonitorInfo, Vec<Diagnostic>> {
    let mut parsed = Vec::new();
    for m in mons {
        let (ir, _) = read_text(&m.text, &m.file)?;
        let layout = layout(&ir, &m.top)?;
        parsed.push(Parsed {
            top: m.top.clone(),
            text: m.text.clone(),
            layout,
        });
    }
    let mut errs = Vec::new();
    let mut by_key: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (k, leaf) in design.regs.iter().enumerate() {
        by_key.entry(reg_key(leaf)).or_default().push(k);
    }
    // The wire of each input port of each monitor, and the registers that others read.
    let mut binds: Vec<(Source, u32, u32, String)> = Vec::new();
    let mut wires: Vec<Vec<Option<Wire>>> = Vec::new();
    let mut exposed: Vec<Vec<usize>> = vec![Vec::new(); parsed.len()];
    for p in &parsed {
        let mut w = Vec::new();
        for port in &p.layout.inputs {
            if port.port == clock {
                w.push(None);
                continue;
            }
            match bind_one(&port.port, port.width, design, &by_key, &parsed, &mut binds) {
                Ok(x) => {
                    if let Wire::Mon { monitor, reg } = &x
                        && !exposed[*monitor].contains(reg)
                    {
                        exposed[*monitor].push(*reg);
                    }
                    w.push(Some(x));
                }
                Err(d) => {
                    errs.push(d);
                    w.push(None);
                }
            }
        }
        wires.push(w);
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    // The extra output ports, in the text of the monitors that others read.
    let mut texts = Vec::new();
    let mut lays = Vec::new();
    for (t, p) in parsed.iter().enumerate() {
        if exposed[t].is_empty() {
            texts.push(p.text.clone());
            lays.push(p.layout.clone());
            continue;
        }
        let adds: Vec<(String, String)> = exposed[t]
            .iter()
            .map(|r| (p.layout.regs[*r].name.clone(), format!("sc_r{r}")))
            .collect();
        let text = add_outputs(&p.text, &p.top, &adds).map_err(|e| {
            vec![Diagnostic::new(
                WIV0011,
                format!("monitor `{}`: {e}", p.top),
            )]
        })?;
        let (ir, _) = read_text(&text, &mons[t].file)?;
        lays.push(layout(&ir, &p.top)?);
        texts.push(text);
    }
    // The composition.
    let mut t = String::new();
    let header = mons
        .first()
        .and_then(|m| m.text.lines().next())
        .unwrap_or("sc.word 1");
    let _ = writeln!(t, "{header}");
    for x in &texts {
        for line in x.lines().filter(|l| !l.starts_with("sc.word")) {
            t.push_str(line);
            t.push('\n');
        }
    }
    let _ = writeln!(t, "module \"{COMP_TOP}\" {{");
    let _ = writeln!(t, "  %0 = input \"{COMP_CLOCK}\" : i1");
    let mut in_fields = Vec::new();
    for (k, b) in binds.iter().enumerate() {
        let name = unique(&mut in_fields, &format!("b{k}"));
        let _ = writeln!(t, "  %{} = input \"{name}\" : i{}", 1 + k, b.2);
    }
    // Result values of the instances.
    let mut first_res = Vec::new();
    let mut next = 1 + binds.len();
    for l in &lays {
        first_res.push(next);
        next += l.outputs.len();
    }
    for (k, p) in parsed.iter().enumerate() {
        if lays[k].outputs.is_empty() {
            errs.push(Diagnostic::new(
                WIV0009,
                format!("the monitor `{}` has no output", p.top),
            ));
            continue;
        }
        let mut args = Vec::new();
        for w in &wires[k] {
            args.push(match w {
                None => "%0".to_owned(),
                Some(Wire::Design(b)) => format!("%{}", 1 + b),
                Some(Wire::Mon { monitor, reg }) => {
                    let name = format!("sc_r{reg}");
                    let at = lays[*monitor]
                        .outputs
                        .iter()
                        .position(|o| o.port == name)
                        .unwrap_or(0);
                    format!("%{}", first_res[*monitor] + at)
                }
            });
        }
        let res: Vec<String> = (0..lays[k].outputs.len())
            .map(|o| format!("%{}", first_res[k] + o))
            .collect();
        let tys: Vec<String> = lays[k]
            .outputs
            .iter()
            .map(|o| format!("i{}", o.width))
            .collect();
        let _ = writeln!(
            t,
            "  {} = inst \"{}\" \"u_{}\" ({}) : {}",
            res.join(", "),
            quote(&p.top),
            quote(&ident(&p.top)),
            args.join(", "),
            tys.join(", ")
        );
    }
    // Outputs: those of the monitors that the user wrote (not the exposed registers).
    let mut out_names = Vec::new();
    let mut kinds: BTreeMap<String, (bool, String)> = BTreeMap::new();
    for (k, p) in parsed.iter().enumerate() {
        for (o, port) in lays[k].outputs.iter().enumerate() {
            if port.port.starts_with("sc_r")
                && exposed[k].iter().any(|r| format!("sc_r{r}") == port.port)
            {
                continue;
            }
            let assume = port.port.starts_with(ASSUME_PREFIX);
            let base = if assume {
                format!(
                    "{ASSUME_PREFIX}{}_{}",
                    ident(&p.top),
                    ident(&port.port[ASSUME_PREFIX.len()..])
                )
            } else {
                format!("{}_{}", ident(&p.top), ident(&port.port))
            };
            let name = unique(&mut out_names, &base);
            let _ = writeln!(t, "  output \"{name}\" %{}", first_res[k] + o);
            kinds.insert(name, (assume, format!("{}.{}", p.top, port.port)));
        }
    }
    let _ = writeln!(t, "}}");
    if !errs.is_empty() {
        return Err(errs);
    }
    let (ir, _) = read_text(&t, "sc_monitors.sw").map_err(|d| {
        d.into_iter()
            .map(|d| {
                Diagnostic::new(
                    WIV0011,
                    format!(
                        "the composition does not read: {}: {}",
                        d.code().as_str(),
                        d.message
                    ),
                )
            })
            .collect::<Vec<_>>()
    })?;
    let lay = layout(&ir, COMP_TOP)?;
    for n in &lay.namespaces {
        if design.namespaces.contains(n) {
            errs.push(Diagnostic::new(
                WIV0010,
                format!("the monitor module `{n}` is also a module of the design"),
            ));
        }
    }
    let mut assumes = Vec::new();
    let mut props = Vec::new();
    for o in &lay.outputs {
        if let Some((assume, label)) = kinds.get(&o.port) {
            let x = OutPort {
                field: o.field.clone(),
                width: o.width,
                label: label.clone(),
            };
            if *assume {
                assumes.push(x);
            } else {
                props.push(x);
            }
        }
    }
    if props.is_empty() {
        errs.push(Diagnostic::new(
            WIV0009,
            "the monitors have no output that is a property".to_owned(),
        ));
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    let binds = binds
        .into_iter()
        .zip(&lay.inputs[1..])
        .map(|((source, lo, width, text), f)| Bind {
            text,
            field: f.field.clone(),
            source,
            lo,
            width,
        })
        .collect();
    Ok(MonitorInfo {
        ir,
        text: t,
        layout: lay,
        binds,
        assumes,
        props,
    })
}
