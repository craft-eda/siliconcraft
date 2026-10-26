//! Modules, continuous assignments and instances to Word modules.
//!
//! [`lower_modules`] makes one Word module per module of the exchange, in exchange order, which
//! has the callees first. A module is lowered in two passes over its units (see `driver`):
//! the input ports become `input` ops, each continuous assignment and each instance is
//! lowered in exchange order, the output ports become `output` ops that read their
//! variables, and the drivers resolve the reads. An instance of a module that the RTL
//! does not define becomes a call of a library module, named after the cell of the loaded
//! library set.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_db::library::{PinDirection, PinUse};
use sc_db::libset::LibSet;
use sc_word::{OpSpec, SrcSpan, ValueId, WModuleId, WordIr};

use super::driver::{Drivers, OutConn};
use super::expr::expr;
use super::lvalue::{Target, targets};
use super::name::{Layouts, Leaf, module_names};
use super::{Cx, LowerOptions, file_path, location};
use crate::codes::{
    INDEX_FORWARD, RTL0216, RTL0223, RTL0226, RTL0227, RTL0228, RTL0229, WIDTH_RULE,
};
use crate::exchange::model::{Exchange, Inst, Module, PortDir, Span};
use crate::fold::Fold;

/// One port of a callee, as an instance sees it.
#[derive(Clone, Debug)]
struct CPort {
    /// The name of the port in the exchange or in the library.
    name: String,
    input: bool,
    /// The width of each Word port that the port makes, in order.
    widths: Vec<u32>,
}

/// A module that an instance can call.
#[derive(Clone, Debug)]
struct Callee {
    word: WModuleId,
    name: String,
    ports: Vec<CPort>,
}

type Errors = Vec<Diagnostic>;

fn one(d: Diagnostic) -> Errors {
    vec![d]
}

/// An op of the module of `cx` that carries `span`; returns its first value.
fn add(cx: &mut Cx<'_>, spec: OpSpec<'_>, span: &Span) -> Result<ValueId, Diagnostic> {
    let sp = SrcSpan {
        file: file_path(cx.ex, span),
        start: span.start,
        end: span.end,
    };
    let op = cx.ir.add_op(cx.m, spec, None, Some(sp))?;
    Ok(ValueId::new(cx.ir.op_results(op).start))
}

/// Lowers every module of the exchange.
///
/// # Errors
/// The diagnostics of the first module that fails, after those of the modules before it.
pub(crate) fn lower_modules(
    ex: &Exchange,
    opts: &LowerOptions,
    libs: Option<&LibSet>,
    fold: &mut Fold,
    diags: &mut Vec<Diagnostic>,
) -> Result<(WordIr, Vec<WModuleId>), Errors> {
    let names = module_names(ex);
    let layouts = Layouts::new(ex);
    let mut ir = WordIr::new();
    let mut callees: Vec<Callee> = Vec::with_capacity(ex.modules.len());
    let mut cells: BTreeMap<String, Callee> = BTreeMap::new();
    for (mi, md) in ex.modules.iter().enumerate() {
        let name = names.get(mi).map_or("", String::as_str);
        let mut run = Run {
            ex,
            opts,
            libs,
            layouts: &layouts,
            callees: &callees,
            ir: &mut ir,
            cells: &mut cells,
            fold: &mut *fold,
            diags: &mut *diags,
        };
        match run.module(md, name) {
            Ok(c) => callees.push(c),
            Err(mut e) => {
                let mut all = std::mem::take(diags);
                all.append(&mut e);
                return Err(all);
            }
        }
    }
    let tops = ex
        .top
        .iter()
        .filter_map(|t| callees.get(*t as usize).map(|c| c.word))
        .collect();
    Ok((ir, tops))
}

/// What the lowering of one module uses from the run.
struct Run<'r> {
    ex: &'r Exchange,
    opts: &'r LowerOptions,
    libs: Option<&'r LibSet>,
    layouts: &'r Layouts,
    callees: &'r [Callee],
    ir: &'r mut WordIr,
    cells: &'r mut BTreeMap<String, Callee>,
    fold: &'r mut Fold,
    diags: &'r mut Vec<Diagnostic>,
}

/// An instance with its callee and its connections, one per port of the callee.
struct Call {
    callee: Callee,
    conns: Vec<Option<u32>>,
}

impl Run<'_> {
    fn module(&mut self, md: &Module, name: &str) -> Result<Callee, Errors> {
        let ex = self.ex;
        if let Some(p) = md.procs.first() {
            return Err(one(Diagnostic::error(
                RTL0228,
                format!(
                    "module `{}` has {} procedures and procedures are not lowered",
                    md.def,
                    md.procs.len()
                ),
            )
            .at(location(ex, &p.span))));
        }
        // The ports of this module, as its instances see them.
        let mut callee_ports = Vec::with_capacity(md.ports.len());
        let mut leaves = Vec::with_capacity(md.ports.len());
        for p in &md.ports {
            let Some(v) = md.vars.get(p.var as usize) else {
                continue;
            };
            let l = self
                .layouts
                .leaves(ex, v.ty, &p.name, &v.span)
                .map_err(one)?;
            callee_ports.push(CPort {
                name: p.name.clone(),
                input: p.dir == PortDir::In,
                widths: l.iter().map(|x| x.width).collect(),
            });
            leaves.push(l);
        }
        let calls = md
            .insts
            .iter()
            .map(|i| self.call(i))
            .collect::<Result<Vec<_>, _>>()
            .map_err(one)?;
        // The Word module follows the library modules that its instances call, so that the
        // modules of the IR are callee first.
        let m = self.ir.add_module(name).map_err(one)?;
        let mut outs = Vec::new();
        for (inst, call) in md.insts.iter().zip(&calls) {
            for (port, conn) in call.callee.ports.iter().zip(&call.conns) {
                if let (false, Some(lhs)) = (port.input, conn) {
                    outs.push(OutConn {
                        lhs: *lhs,
                        span: inst.span,
                        inst: inst.name.clone(),
                    });
                }
            }
        }
        let mut cx = Cx {
            ex,
            md,
            ir: &mut *self.ir,
            m,
            fold: &mut *self.fold,
            diags: &mut *self.diags,
            opts: self.opts,
        };
        let mut drivers = Drivers::plan(&mut cx, self.layouts, &outs)?;

        input_ports(&mut cx, &mut drivers, &leaves)?;
        // Continuous assignments.
        for a in &md.assigns {
            let v = expr(&mut cx, &mut drivers, a.rhs).map_err(one)?;
            let target = targets(&mut cx, &mut drivers, a.lhs).map_err(one)?;
            drive_parts(&mut cx, &mut drivers, &target, v, &a.span, "the assignment")
                .map_err(one)?;
        }
        // Instances.
        for (inst, call) in md.insts.iter().zip(&calls) {
            instance(&mut cx, &mut drivers, inst, call).map_err(one)?;
        }
        output_ports(&mut cx, &mut drivers, &leaves)?;
        drivers.resolve(&mut cx)?;
        Ok(Callee {
            word: m,
            name: name.to_owned(),
            ports: callee_ports,
        })
    }

    /// The callee of an instance and its connections, one per port of the callee.
    fn call(&mut self, inst: &Inst) -> Result<Call, Diagnostic> {
        if let Some(c) = inst.module {
            let callee = self
                .callees
                .get(c as usize)
                .ok_or_else(|| {
                    Diagnostic::error(
                        INDEX_FORWARD,
                        format!("module {c} is not lowered before its instance"),
                    )
                    .at(location(self.ex, &inst.span))
                })?
                .clone();
            return Ok(Call {
                callee,
                conns: inst.conns.clone(),
            });
        }
        let cell = inst.library_cell.as_deref().unwrap_or("");
        let callee = self.library_module(cell, &inst.span)?;
        let mut conns: Vec<Option<u32>> = vec![None; callee.ports.len()];
        let mut seen: Vec<bool> = vec![false; callee.ports.len()];
        for (name, conn) in inst.conn_names.iter().zip(&inst.conns) {
            let Some(k) = callee.ports.iter().position(|p| p.name == *name) else {
                return Err(self.not_a_port(cell, name, inst));
            };
            if std::mem::replace(&mut seen[k], true) {
                return Err(Diagnostic::error(
                    RTL0227,
                    format!(
                        "instance `{}` of library cell `{cell}` connects port `{name}` twice",
                        inst.name
                    ),
                )
                .at(location(self.ex, &inst.span)));
            }
            conns[k] = *conn;
        }
        Ok(Call { callee, conns })
    }

    /// The error for a connection of a name that is not a port of the Word module of a cell.
    fn not_a_port(&self, cell: &str, name: &str, inst: &Inst) -> Diagnostic {
        let why = self
            .libs
            .and_then(|l| l.cell(cell).map(|id| l.master(id)))
            .and_then(|m| m.pins.iter().find(|p| p.name == name))
            .map_or(
                "the cell has no pin of this name",
                |_| "the pin is not a signal input or output (power, ground, analog, bidirectional or internal)",
            );
        Diagnostic::error(
            RTL0227,
            format!(
                "instance `{}` of library cell `{cell}` connects `{name}`, which is not a port: {why}",
                inst.name
            ),
        )
        .at(location(self.ex, &inst.span))
    }

    /// The library module of a cell of the library set; made when it is first used.
    fn library_module(&mut self, cell: &str, span: &Span) -> Result<Callee, Diagnostic> {
        if let Some(c) = self.cells.get(cell) {
            return Ok(c.clone());
        }
        let at = location(self.ex, span);
        let Some(libs) = self.libs else {
            return Err(Diagnostic::error(
                RTL0226,
                format!(
                    "module `{cell}` is instantiated and not defined, and no library set is loaded to take it from"
                ),
            )
            .at(at));
        };
        let Some(id) = libs.cell(cell) else {
            return Err(Diagnostic::error(
                RTL0226,
                format!(
                    "module `{cell}` is instantiated and not defined, and it is not a cell of the loaded library set"
                ),
            )
            .at(at));
        };
        let word = self.ir.add_library_module(cell)?;
        let mut ports = Vec::new();
        for pin in &libs.master(id).pins {
            let signal = matches!(pin.use_, PinUse::Signal | PinUse::Clock);
            match pin.direction {
                PinDirection::Input if signal => {
                    self.ir.add_op(
                        word,
                        OpSpec::Input {
                            name: &pin.name,
                            width: 1,
                        },
                        None,
                        None,
                    )?;
                }
                PinDirection::Output if signal => {
                    self.ir.add_op(
                        word,
                        OpSpec::LibraryOutput {
                            name: &pin.name,
                            width: 1,
                            deps: &[],
                        },
                        None,
                        None,
                    )?;
                }
                _ => continue,
            }
            ports.push(CPort {
                name: pin.name.clone(),
                input: pin.direction == PinDirection::Input,
                widths: vec![1],
            });
        }
        let callee = Callee {
            word,
            name: cell.to_owned(),
            ports,
        };
        self.cells.insert(cell.to_owned(), callee.clone());
        Ok(callee)
    }
}

/// The `input` ops of the input ports, one per leaf, and the drivers of their variables.
fn input_ports(
    cx: &mut Cx<'_>,
    drivers: &mut Drivers<'_>,
    leaves: &[Vec<Leaf>],
) -> Result<(), Errors> {
    let md = cx.md;
    for (p, l) in md.ports.iter().zip(leaves) {
        if p.dir != PortDir::In {
            continue;
        }
        let var = &md.vars[p.var as usize];
        let mut lo = 0;
        for leaf in l {
            let n = format!("{}{}", p.name, leaf.suffix);
            let v = add(
                cx,
                OpSpec::Input {
                    name: &n,
                    width: leaf.width,
                },
                &var.span,
            )
            .map_err(one)?;
            drivers
                .drive(cx, p.var, lo, leaf.width, v, &var.span)
                .map_err(one)?;
            lo += leaf.width;
        }
    }
    Ok(())
}

/// The `output` ops of the output ports: each reads its variable, so the drivers resolve it.
fn output_ports(
    cx: &mut Cx<'_>,
    drivers: &mut Drivers<'_>,
    leaves: &[Vec<Leaf>],
) -> Result<(), Errors> {
    let md = cx.md;
    for (p, l) in md.ports.iter().zip(leaves) {
        if p.dir != PortDir::Out {
            continue;
        }
        let var = &md.vars[p.var as usize];
        let mut lo = 0;
        for leaf in l {
            let v = drivers
                .placeholder(cx, p.var, lo, leaf.width, &var.span)
                .map_err(one)?;
            let n = format!("{}{}", p.name, leaf.suffix);
            add(cx, OpSpec::Output { name: &n, value: v }, &var.span).map_err(one)?;
            lo += leaf.width;
        }
    }
    Ok(())
}

/// Splits `value` among `parts` of a left side, most significant first, and drives them.
fn drive_parts(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    parts: &[(Target, u32)],
    value: ValueId,
    span: &Span,
    what: &str,
) -> Result<(), Diagnostic> {
    let total: u32 = parts.iter().map(|p| p.1).sum();
    let have = cx.ir.value_width(value);
    if have != total {
        return Err(Diagnostic::error(
            WIDTH_RULE,
            format!("{what} gives {have} bits to a target of {total} bits"),
        )
        .at(location(cx.ex, span)));
    }
    let mut pos = total;
    for (t, w) in parts {
        pos -= w;
        let part = if pos == 0 && *w == total {
            value
        } else {
            add(
                cx,
                OpSpec::Slice {
                    a: value,
                    low: pos,
                    width: *w,
                },
                span,
            )?
        };
        match t {
            Target::Fixed { var, lo, width } => d.drive(cx, *var, *lo, *width, part, span)?,
            Target::Dynamic { var, .. } => {
                return Err(Diagnostic::error(
                    RTL0229,
                    format!(
                        "{what} writes `{}` at a computed index; the index of a continuous target must be constant",
                        cx.md.vars[*var as usize].name
                    ),
                )
                .at(location(cx.ex, span)));
            }
        }
    }
    Ok(())
}

/// Lowers one instance: its arguments, the `inst` op and the drivers of its outputs.
fn instance(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    inst: &Inst,
    call: &Call,
) -> Result<(), Diagnostic> {
    let span = &inst.span;
    let mut args: Vec<ValueId> = Vec::new();
    for (port, conn) in call.callee.ports.iter().zip(&call.conns) {
        if !port.input {
            continue;
        }
        match conn {
            Some(e) if port.widths.len() == 1 => {
                let v = expr(cx, d, *e)?;
                let have = cx.ir.value_width(v);
                if have != port.widths[0] {
                    return Err(Diagnostic::error(
                        WIDTH_RULE,
                        format!(
                            "port `{}` of instance `{}` has {} bits and its connection has {have}",
                            port.name, inst.name, port.widths[0]
                        ),
                    )
                    .at(location(cx.ex, span)));
                }
                args.push(v);
            }
            Some(_) => return Err(split_port(cx, inst, port)),
            None => {
                cx.diags.push(
                    Diagnostic::warning(
                        RTL0216,
                        format!(
                            "input port `{}` of instance `{}` of `{}` is not connected; it is a don't-care",
                            port.name, inst.name, call.callee.name
                        ),
                    )
                    .at(location(cx.ex, span))
                    .with_payload(serde_json::json!({
                        "instance": inst.name,
                        "port": port.name,
                    })),
                );
                for w in &port.widths {
                    args.push(add(cx, OpSpec::DontCare { width: *w }, span)?);
                }
            }
        }
    }
    let op = cx.ir.add_op(
        cx.m,
        OpSpec::Inst {
            callee: call.callee.word,
            name: &inst.name,
            args: &args,
        },
        None,
        Some(SrcSpan {
            file: file_path(cx.ex, span),
            start: span.start,
            end: span.end,
        }),
    )?;
    let mut results = cx.ir.op_results(op);
    for (port, conn) in call.callee.ports.iter().zip(&call.conns) {
        if port.input {
            continue;
        }
        let Some(first) = results.next() else {
            break;
        };
        // The results of the other leaves of the port.
        for _ in 1..port.widths.len() {
            results.next();
        }
        let Some(lhs) = conn else {
            continue;
        };
        if port.widths.len() != 1 {
            return Err(split_port(cx, inst, port));
        }
        let parts = targets(cx, d, *lhs)?;
        let what = format!(
            "the connection of port `{}` of instance `{}`",
            port.name, inst.name
        );
        drive_parts(cx, d, &parts, ValueId::new(first), span, &what)?;
    }
    Ok(())
}

/// The error for a connection to a port that the Word IR splits into several ports.
fn split_port(cx: &Cx<'_>, inst: &Inst, port: &CPort) -> Diagnostic {
    Diagnostic::error(
        RTL0223,
        format!(
            "port `{}` of instance `{}` is an unpacked array or struct, which is not a packed value here",
            port.name, inst.name
        ),
    )
    .at(location(cx.ex, &inst.span))
}

#[cfg(test)]
mod tests;
