//! Modules, continuous assignments and instances to Word modules.
//!
//! [`lower_modules`] makes one Word module per module of the exchange, in exchange order, which
//! has the callees first. A module is lowered in two passes over its units (see `driver`):
//! the input ports become `input` ops, each continuous assignment and each instance is
//! lowered in exchange order, the output ports become `output` ops that read their
//! variables, and the drivers resolve the reads. An instance of a module that the RTL
//! does not define becomes a call of a library module, named after the cell of the loaded
//! library set.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use sc_api::diag::{Diagnostic, Severity};
use sc_db::library::{ArcKind, FnVar, Function, PinDirection, PinUse};
use sc_db::libset::LibSet;
use sc_word::{OpId, OpSpec, SrcSpan, ValueId, WModuleId, WordIr};

use super::driver::{Drivers, OutConn, declaration_assigns, eval_const_bits};
use super::lvalue::{Target, assigned_constant, targets};
use super::name::{Layouts, Leaf, name_modules};
use super::proc::{
    ProcUnit, bits_from, lower_proc, register_inits, remove_dead_ops, unit as proc_unit,
};
use super::split::split_cycles;
use super::stmt::{effects, value};
use super::{BlackBox, Cx, LowerOptions, file_path, location};
use super::{array, tristate};
use crate::codes::{
    INDEX_FORWARD, RTL0216, RTL0226, RTL0227, RTL0229, RTL0231, RTL0232, RTL0253, RTL0254, RTL0259,
    RTL0266, RTL0267, RTL0268, RTL0269, RTL0270, RTL0271, RTL0274, RTL0278, RTL0279, WIDTH_RULE,
};
use crate::exchange::model::{Exchange, Inst, Module, PortDir, Span};
use crate::fold::Fold;

/// The direction of a port of a black box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
    In,
    Out,
    InOut,
}

/// One port of a callee, as an instance sees it.
#[derive(Clone, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the direction, the tri-state facts and the z fact of one port"
)]
struct CPort {
    /// The name of the port in the exchange or in the library.
    name: String,
    input: bool,
    /// The declared direction (`"input"` or `"output"`) of an `inout` port that is a pad port
    /// by the rule of `RTL0279`.
    pad: Option<&'static str>,
    /// Whether the port is an `inout`: no op and no value, only the attach list uses it.
    inout: bool,
    /// The width of each Word port that the port makes, in order.
    widths: Vec<u32>,
    /// Whether an output of the module is driven by a tri-state driver, so that a net which
    /// instances of the module drive is a tri-state net.
    tri: bool,
    /// Whether the module exports the enable of that output as one more output port
    /// (`tristate::EN_SUFFIX`), so that instances can merge it with other drivers of a net.
    en: Option<u32>,
    /// Why an output that is tri-state has no exported enable.
    why: Option<String>,
    /// For an output: the input ports (positions in `Callee::ports`) that its data reads
    /// through continuous assignments of the module (`Drivers::data_inputs`).
    data: Vec<usize>,
    /// For an output: whether it can be z in the module (`Drivers::can_be_z`).
    z: bool,
}

/// A module that an instance can call.
#[derive(Clone, Debug)]
struct Callee {
    word: WModuleId,
    name: String,
    ports: Vec<CPort>,
    /// Per `output` op of the module, in order: whether a tri-state driver drives it.
    tri_out: Vec<bool>,
    /// Per `output` op of the module, in order: the position of the output that exports its
    /// enable (`tristate::EN_SUFFIX`), if it does.
    exports: Vec<Option<u32>>,
}

type Errors = Vec<Diagnostic>;

fn one(d: Diagnostic) -> Errors {
    vec![d]
}

/// An op of the module of `cx` that carries `span`; returns its first value.
fn add(cx: &mut Cx<'_>, spec: OpSpec<'_>, span: &Span) -> Result<ValueId, Diagnostic> {
    let op = add_op(cx, spec, span)?;
    Ok(ValueId::new(cx.ir.op_results(op).start))
}

fn add_op(cx: &mut Cx<'_>, spec: OpSpec<'_>, span: &Span) -> Result<OpId, Diagnostic> {
    let sp = SrcSpan {
        file: file_path(cx.ex, span),
        start: span.start,
        end: span.end,
    };
    cx.ir.add_op(cx.m, spec, None, Some(sp))
}

/// Marks the port `op` as declared with a range when its leaf is a packed one-bit type that
/// has one (`logic [0:0] q`): its bit keeps the name `q[0]` through the netlist.
fn mark_ranged(cx: &mut Cx<'_>, op: OpId, leaf: &Leaf) -> Result<(), Diagnostic> {
    if leaf.ranged && leaf.suffix.is_empty() && leaf.width == 1 {
        cx.ir.set_port_vector(op)?;
    }
    Ok(())
}

/// The pins that a logic function reads.
fn function_pins(f: &Function) -> Vec<usize> {
    let vars: &[FnVar] = match f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(aig) => &aig.vars,
    };
    vars.iter()
        .filter_map(|v| match v {
            FnVar::Pin(p) => Some(usize::from(*p)),
            FnVar::State(_) => None,
        })
        .collect()
}

/// The Word IR, the Word modules of the tops and the parameter-set links.
type Lowered3 = (WordIr, Vec<WModuleId>, Vec<(String, String)>);

/// Lowers every module of the exchange.
///
/// A module that fails gives its errors and the run goes on with the next one; a module that
/// instantiates a module that failed is skipped, with one note.
///
/// `check` runs before each module; when it fails, its diagnostic alone is the error.
///
/// # Errors
/// The errors of every module that fails and the notes and warnings of the run, sorted by place.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the modules, black boxes and lowered modules side by side"
)]
pub(crate) fn lower_modules(
    ex: &Exchange,
    opts: &LowerOptions,
    libs: Option<&LibSet>,
    black_boxes: &[BlackBox],
    fold: &mut Fold,
    diags: &mut Vec<Diagnostic>,
    check: &dyn Fn() -> Result<(), Diagnostic>,
) -> Result<Lowered3, Errors> {
    let module_names = name_modules(ex, &|n| libs.is_some_and(|l| l.cell(n).is_some()));
    let (names, sets) = (module_names.names, module_names.links);
    let layouts = Layouts::new(ex);
    let mut ir = WordIr::new();
    ir.set_probes(fold.probes());
    // `None` for a module that did not lower.
    let mut callees: Vec<Option<Callee>> = Vec::with_capacity(ex.modules.len());
    let mut cells: BTreeMap<String, Callee> = BTreeMap::new();
    let mut errors: Errors = Vec::new();
    // Per lowered module (by Word id): which outputs are tri-state, and the position of the
    // output that exports the enable of each.
    let mut tri_below: BTreeMap<u32, Vec<bool>> = BTreeMap::new();
    let mut exports_below: BTreeMap<u32, Vec<Option<u32>>> = BTreeMap::new();
    let used: BTreeSet<u32> = ex
        .modules
        .iter()
        .flat_map(|m| m.insts.iter().filter_map(|i| i.module))
        .collect();
    let mut instances = vec![0u32; ex.modules.len()];
    for c in ex
        .modules
        .iter()
        .flat_map(|m| m.insts.iter().filter_map(|i| i.module))
    {
        if let Some(n) = instances.get_mut(c as usize) {
            *n = n.saturating_add(1);
        }
    }
    let mut bb_used = vec![false; black_boxes.len()];
    // With black boxes, a module that no top reaches except through a black box is a behavioural
    // model behind it: it is not part of the design, so it is not lowered and gives no error.
    let (is_bb, live) = if black_boxes.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        super::reach(ex, black_boxes)
    };
    let const_inputs = uniform_const_inputs(ex, &is_bb, &live);
    for (mi, md) in ex.modules.iter().enumerate() {
        check().map_err(|d| vec![d])?;
        if !live.is_empty() && !live[mi] && !is_bb[mi] {
            callees.push(None);
            continue;
        }
        let is_top = ex.top.contains(&u32::try_from(mi).unwrap_or(u32::MAX));
        // A black box is not lowered: its instances call the library cell of its entry.
        match black_box_of(ex, md, black_boxes, &mut bb_used, is_top) {
            Ok(None) => {}
            Ok(Some(cell)) => {
                let mut run = Run {
                    ex,
                    opts,
                    libs,
                    layouts: &layouts,
                    callees: &callees,
                    tri_below: &tri_below,
                    exports_below: &exports_below,
                    const_inputs: &const_inputs[mi],
                    instantiated: true,
                    is_top: false,
                    ir: &mut ir,
                    cells: &mut cells,
                    fold: &mut *fold,
                    diags: &mut *diags,
                    check,
                };
                match run.black_box_module(md, cell) {
                    Ok(c) => callees.push(Some(c)),
                    Err(e) => {
                        errors.push(e);
                        callees.push(None);
                    }
                }
                continue;
            }
            Err(e) => {
                errors.push(e);
                callees.push(None);
                continue;
            }
        }
        let failed = md
            .insts
            .iter()
            .filter_map(|i| i.module)
            .find(|c| callees.get(*c as usize).is_some_and(Option::is_none));
        if let Some(c) = failed {
            let callee = ex.modules.get(c as usize).map_or("?", |m| m.def.as_str());
            errors.push(
                Diagnostic::new(
                    RTL0231,
                    format!(
                        "module `{}` is not lowered because module `{callee}`, which it instantiates, failed",
                        md.def
                    ),
                )
                .at(location(ex, &md.span)),
            );
            callees.push(None);
            continue;
        }
        if let Some(d) = bodyless(ex, md, instances[mi]) {
            errors.push(d);
        }
        let name = names.get(mi).map_or("", String::as_str);
        let mut run = Run {
            ex,
            opts,
            libs,
            layouts: &layouts,
            callees: &callees,
            tri_below: &tri_below,
            exports_below: &exports_below,
            const_inputs: &const_inputs[mi],
            instantiated: used.contains(&u32::try_from(mi).unwrap_or(u32::MAX)),
            is_top,
            ir: &mut ir,
            cells: &mut cells,
            fold: &mut *fold,
            diags: &mut *diags,
            check,
        };
        match run.module(md, name) {
            Ok(c) => {
                tri_below.insert(c.word.raw(), c.tri_out.clone());
                exports_below.insert(c.word.raw(), c.exports.clone());
                callees.push(Some(c));
            }
            Err(mut e) => {
                errors.append(&mut e);
                callees.push(None);
            }
        }
    }
    for (b, _) in black_boxes.iter().zip(&bb_used).filter(|(_, u)| !**u) {
        diags.push(Diagnostic::new(
            RTL0268,
            format!(
                "black-box entry `{}` ({}) for cell `{}` matches no module of the design",
                b.module,
                param_text(&b.parameters),
                b.cell
            ),
        ));
    }
    if errors.iter().any(|d| d.severity() == Severity::Error) {
        let mut all = std::mem::take(diags);
        all.append(&mut errors);
        return Err(all);
    }
    let tops = ex
        .top
        .iter()
        .filter_map(|t| {
            callees
                .get(*t as usize)
                .and_then(Option::as_ref)
                .map(|c| c.word)
        })
        .collect();
    Ok((ir, tops, sets))
}

/// The error `RTL0278` for an instantiated module that has ports and no body: no statement,
/// procedure, continuous assignment, instance or subroutine, and no output that starts from a
/// value. Such a module is a library cell or a black box that was not bound, and its outputs
/// would be undriven. `None` for every other module (also one with no output). The lowering
/// goes on, so the run reports the other errors too.
fn bodyless(ex: &Exchange, md: &Module, instances: u32) -> Option<Diagnostic> {
    let empty = md.stmts.is_empty()
        && md.assigns.is_empty()
        && md.procs.is_empty()
        && md.insts.is_empty()
        && md.subs.is_empty();
    let driven_output = md.ports.iter().any(|p| {
        p.dir != PortDir::In
            && md
                .vars
                .get(p.var as usize)
                .is_some_and(|v| v.init.is_some())
    });
    let has_output = md.ports.iter().any(|p| p.dir != PortDir::In);
    if instances == 0 || !empty || !has_output || driven_output {
        return None;
    }
    Some(
        Diagnostic::new(
            RTL0278,
            format!(
                "module `{}` has ports and no body, so none of its outputs is driven, and it is instantiated {instances} time(s); bind it to a library cell or declare it a macro (a `black_boxes` entry of `elaborate`)",
                md.def
            ),
        )
        .at(location(ex, &md.span))
        .with_payload(serde_json::json!({ "module": md.def, "instances": instances })),
    )
}

/// `NAME=VALUE` pairs joined by `, `, or `no parameters`.
fn param_text(params: &[(String, String)]) -> String {
    if params.is_empty() {
        return "no parameters".to_owned();
    }
    params
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether the black-box entry `b` matches module `md`: the same definition, and exact: every
/// parameter of the module that the entry does not leave out is listed with its value, and the
/// entry lists no parameter the module does not have. The one rule that decides what a black
/// box is, for the lowering and for the construct check.
pub(crate) fn entry_matches(md: &Module, b: &BlackBox) -> bool {
    if b.module != md.def {
        return false;
    }
    let kept = md
        .params
        .iter()
        .filter(|p| !b.ignore.contains(&p.name))
        .count();
    kept == b.parameters.len()
        && b.parameters.iter().all(|(n, v)| {
            !b.ignore.contains(n) && md.params.iter().any(|p| p.name == *n && p.value == *v)
        })
}

/// The cell of the black-box entry that matches module `md`: `None` when no entry names its
/// definition, an error when entries name it but none or several cells match, or when it is a
/// top. Marks the entries that match in `used`.
fn black_box_of<'b>(
    ex: &Exchange,
    md: &Module,
    black_boxes: &'b [BlackBox],
    used: &mut [bool],
    is_top: bool,
) -> Result<Option<&'b str>, Diagnostic> {
    if !black_boxes.iter().any(|b| b.module == md.def) {
        return Ok(None);
    }
    let at = location(ex, &md.span);
    let matches = |b: &BlackBox| entry_matches(md, b);
    let mut cells: Vec<&str> = Vec::new();
    for (k, b) in black_boxes.iter().enumerate() {
        if b.module == md.def && matches(b) {
            if let Some(u) = used.get_mut(k) {
                *u = true;
            }
            if !cells.contains(&b.cell.as_str()) {
                cells.push(&b.cell);
            }
        }
    }
    let params: Vec<(String, String)> = md
        .params
        .iter()
        .map(|p| (p.name.clone(), p.value.clone()))
        .collect();
    match cells.as_slice() {
        [] => Err(Diagnostic::new(
            RTL0266,
            format!(
                "module `{}` is a black box, but no black-box entry matches its parameters: {}",
                md.def,
                param_text(&params)
            ),
        )
        .at(at)),
        [_] if is_top => Err(Diagnostic::new(
            RTL0269,
            format!(
                "module `{}` is a black box and a top module, so no instance of it can be a cell",
                md.def
            ),
        )
        .at(at)),
        [cell] => Ok(Some(cell)),
        more => Err(Diagnostic::new(
            RTL0270,
            format!(
                "module `{}` ({}) matches black-box entries of the cells {}",
                md.def,
                param_text(&params),
                more.iter()
                    .map(|c| format!("`{c}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .at(at)),
    }
}

/// The context of the lowering of module `md` into the Word module `m`.
fn new_cx<'a>(
    ex: &'a Exchange,
    md: &'a Module,
    (ir, m): (&'a mut WordIr, WModuleId),
    fold: &'a mut Fold,
    diags: &'a mut Vec<Diagnostic>,
    (opts, layouts): (&'a LowerOptions, &'a Layouts),
) -> Cx<'a> {
    Cx {
        ex,
        md,
        ir,
        m,
        fold,
        diags,
        opts,
        layouts,
        known: BTreeMap::new(),
        known_expr: BTreeMap::new(),
        roots: BTreeMap::new(),
        kept: std::collections::BTreeSet::new(),
        x_reads: 0,
        array_casts: Vec::new(),
    }
}

/// What the lowering of one module uses from the run.
struct Run<'r> {
    ex: &'r Exchange,
    opts: &'r LowerOptions,
    libs: Option<&'r LibSet>,
    layouts: &'r Layouts,
    callees: &'r [Option<Callee>],
    /// The tri-state outputs and the exported enables of the modules lowered so far.
    tri_below: &'r BTreeMap<u32, Vec<bool>>,
    exports_below: &'r BTreeMap<u32, Vec<Option<u32>>>,
    /// Uniform constant bits of each input port variable of this module, from callers.
    const_inputs: &'r BTreeMap<u32, Vec<bool>>,
    /// Whether some module instantiates the module that is lowered, and whether it is a top.
    /// Only a module that is instantiated and no top exports the enables of its tri-state
    /// outputs.
    instantiated: bool,
    is_top: bool,
    ir: &'r mut WordIr,
    cells: &'r mut BTreeMap<String, Callee>,
    fold: &'r mut Fold,
    diags: &'r mut Vec<Diagnostic>,
    /// The cancellation check, run before each assignment, procedure and instance and before
    /// the drivers are resolved.
    check: &'r dyn Fn() -> Result<(), Diagnostic>,
}

/// An instance with its callee and its connections, one per port of the callee.
struct Call {
    callee: Callee,
    conns: Vec<Option<u32>>,
}

impl Run<'_> {
    /// Lowers a module. The units of both passes report their own errors and the others go on.
    #[allow(
        clippy::too_many_lines,
        reason = "one sequence of passes over a module"
    )]
    fn module(&mut self, md: &Module, name: &str) -> Result<Callee, Errors> {
        let ex = self.ex;
        // The size of every variable comes from its declared ranges before anything is built.
        let mut errs: Errors = array::check_sizes(
            ex,
            md,
            self.layouts,
            self.opts.array_warn_bits,
            &mut *self.diags,
        );
        if !errs.is_empty() {
            return Err(errs);
        }
        let mut calls = Vec::with_capacity(md.insts.len());
        for i in &md.insts {
            match self.call(i) {
                Ok(c) => calls.push(c),
                Err(e) => errs.push(e),
            }
        }
        // The leaves of the ports, from the declared types.
        let mut leaves = Vec::with_capacity(md.ports.len());
        for p in &md.ports {
            let v = &md.vars[p.var as usize];
            leaves.push(match self.layouts.leaves(ex, v.ty, &p.name, &v.span) {
                Ok(l) => l,
                Err(e) => {
                    errs.push(e);
                    Vec::new()
                }
            });
        }
        if !errs.is_empty() {
            return Err(errs);
        }
        // The Word module follows the library modules that its instances call, so that the
        // modules of the IR are callee first.
        let m = self.ir.add_module(name).map_err(one)?;
        let declared = md;
        // A port with a direction on an `inout` pin is a pad port: the module is lowered as if
        // the port were declared `inout` (`wires::pad_ports`), so its instances see an `inout`
        // pin and apply the rule to their own ports. The callees are lowered first.
        let pads = wires::pad_ports(
            &new_cx(
                ex,
                declared,
                (&mut *self.ir, m),
                &mut *self.fold,
                &mut *self.diags,
                (self.opts, self.layouts),
            ),
            &calls,
        );
        let patched;
        let mut md = declared;
        if !pads.is_empty() {
            let mut pm = declared.clone();
            for p in &mut pm.ports {
                if pads.contains_key(&p.var) {
                    p.dir = PortDir::InOut;
                    // The `init` of an input port is the value of an open port, no driver
                    // (IEEE 1800-2023 23.2.2.4): it has no meaning on a pad wire either.
                    if let Some(v) = pm.vars.get_mut(p.var as usize)
                        && pads.get(&p.var) == Some(&"input")
                    {
                        v.init = None;
                    }
                }
            }
            patched = pm;
            md = &patched;
        }
        for p in &md.ports {
            if let Some(dir) = pads.get(&p.var) {
                self.diags.push(
                    Diagnostic::new(
                        RTL0279,
                        format!(
                            "port `{}` of module `{}` is declared {dir} and is on a pad wire (an `inout` pin); it is lowered as an `inout` port",
                            p.name, md.def
                        ),
                    )
                    .at(location(ex, &md.vars[p.var as usize].span)),
                );
            }
        }
        // The ports of this module, as its instances see them.
        let mut callee_ports = Vec::with_capacity(md.ports.len());
        for (p, l) in md.ports.iter().zip(&leaves) {
            let v = &md.vars[p.var as usize];
            if p.dir == PortDir::InOut && l.len() != 1 {
                let declared_dir = pads
                    .get(&p.var)
                    .map_or(String::new(), |d| format!(" (declared {d}, on a pad wire)"));
                errs.push(
                    Diagnostic::new(
                        RTL0274,
                        format!(
                            "the inout port `{}`{declared_dir} has {} leaves; an inout port is one packed vector",
                            p.name,
                            l.len()
                        ),
                    )
                    .at(location(ex, &v.span)),
                );
            }
            callee_ports.push(CPort {
                name: p.name.clone(),
                input: p.dir == PortDir::In,
                inout: p.dir == PortDir::InOut,
                pad: pads.get(&p.var).copied(),
                widths: l.iter().map(|x| x.width).collect(),
                tri: false,
                en: None,
                why: None,
                data: Vec::new(),
                z: false,
            });
        }
        if !errs.is_empty() {
            return Err(errs);
        }
        for (p, l) in md.ports.iter().zip(&leaves) {
            if let (PortDir::InOut, [leaf]) = (p.dir, l.as_slice()) {
                let index = self.ir.add_inout(m, &p.name, leaf.width).map_err(one)?;
                // `inout logic [0:0] pad` keeps its range: its bit is `pad[0]` in the netlist.
                if leaf.ranged && leaf.suffix.is_empty() && leaf.width == 1 {
                    self.ir.set_inout_vector(m, index).map_err(one)?;
                }
            }
        }
        let mut outs = Vec::new();
        for (inst, call) in md.insts.iter().zip(&calls) {
            for (port, conn) in call.callee.ports.iter().zip(&call.conns) {
                if let (false, false, Some(lhs)) = (port.input, port.inout, conn) {
                    outs.push(OutConn {
                        tri: port.tri,
                        en: port.en,
                        data: port
                            .data
                            .iter()
                            .filter_map(|i| {
                                let name = &call.callee.ports.get(*i)?.name;
                                Some((name.clone(), (*call.conns.get(*i)?)?))
                            })
                            .collect(),
                        z: port.z,
                        why: port.why.clone(),
                        lhs: *lhs,
                        span: inst.span,
                        inst: inst.name.clone(),
                    });
                }
            }
        }
        let mut cx = new_cx(
            ex,
            md,
            (&mut *self.ir, m),
            &mut *self.fold,
            &mut *self.diags,
            (self.opts, self.layouts),
        );
        let (plan, wire_errs) = wires::scan(&cx, &calls, &leaves, &pads);
        if !wire_errs.is_empty() {
            return Err(wire_errs);
        }
        let folded_before = cx.fold.folded();
        let mut units: Vec<ProcUnit> = Vec::with_capacity(md.procs.len());
        for p in &md.procs {
            units.push(proc_unit(&mut cx, p));
        }
        super::temp::share(&mut cx, &md.procs, &mut units);
        super::proc::merge_sync_arrays(&cx, &md.procs, &mut units);
        // The instances of a module need what its outputs read, also when it is a top.
        let read = self.instantiated;
        let (mut drivers, mut errs) = Drivers::plan(&mut cx, self.layouts, &units, &outs, read);
        let z_fed = drivers.z_fed().clone();
        // What each output reads and whether it can be z, for the instances of the module;
        // only a module that some module instantiates needs it.
        let in_ports: BTreeMap<u32, usize> = md
            .ports
            .iter()
            .enumerate()
            .filter(|(_, p)| p.dir == PortDir::In)
            .map(|(i, p)| (p.var, i))
            .collect();
        if read {
            let outs: Vec<u32> = md
                .ports
                .iter()
                .filter(|p| p.dir == PortDir::Out)
                .map(|p| p.var)
                .collect();
            let mut data = drivers.data_inputs(&cx, &outs, &in_ports).into_iter();
            for (p, cp) in md.ports.iter().zip(&mut callee_ports) {
                if p.dir == PortDir::Out {
                    cp.data = data.next().unwrap_or_default();
                    cp.z = drivers.can_be_z(p.var);
                }
            }
        }
        input_ports(&mut cx, &mut drivers, &leaves, self.const_inputs, &mut errs);
        for (k, (var, init)) in declaration_assigns(md).into_iter().enumerate() {
            drivers.at_declaration(k);
            if let Err(e) = declaration(&mut cx, &mut drivers, self.layouts, var, init) {
                errs.push(e);
            }
        }
        for (k, a) in md.assigns.iter().enumerate() {
            (self.check)().map_err(|d| vec![d])?;
            drivers.at_assign(k);
            if let Err(e) = assign(&mut cx, &mut drivers, self.layouts, (a.lhs, a.rhs), &a.span) {
                errs.push(e);
            }
        }
        let mut regs = std::collections::BTreeSet::new();
        for (p, u) in md.procs.iter().zip(&units) {
            (self.check)().map_err(|d| vec![d])?;
            if let Err(e) = lower_proc(&mut cx, &mut drivers, self.layouts, p, u, &mut regs) {
                errs.push(e);
            }
        }
        register_inits(&mut cx, &regs);
        let mut out_k = 0;
        let mut inst_ops: Vec<Option<sc_word::OpId>> = Vec::with_capacity(calls.len());
        for (inst_index, (inst, call)) in md.insts.iter().zip(&calls).enumerate() {
            (self.check)().map_err(|d| vec![d])?;
            match instance(
                &mut cx,
                &mut drivers,
                self.layouts,
                (inst, call),
                (out_k, &|port| plan.is_load(inst_index, port)),
            ) {
                Ok(op) => inst_ops.push(Some(op)),
                Err(e) => {
                    errs.push(e);
                    inst_ops.push(None);
                }
            }
            // The connected outputs of an instance count whether or not it lowered.
            out_k += call
                .callee
                .ports
                .iter()
                .zip(&call.conns)
                .filter(|(p, c)| !p.input && !p.inout && c.is_some())
                .count();
        }
        output_ports(&mut cx, &mut drivers, &leaves, &mut errs);
        let merged = drivers.take_merged_ops();
        let const_merged = drivers.merged_constants();
        (self.check)().map_err(|d| vec![d])?;
        if errs.is_empty() {
            match drivers.resolve(&mut cx) {
                Err(mut e) => errs.append(&mut e),
                Ok(refolded) => {
                    // An op built as its value leaves the operand that decided it unread.
                    let folded = refolded || const_merged || cx.fold.folded() > folded_before;
                    let cancelled = super::array::cancel_casts(&mut cx)
                        .and_then(|c| split_cycles(&mut cx).map(|()| c));
                    if let Err(e) = &cancelled {
                        errs.push(e.clone());
                    } else if (folded
                        || cancelled.unwrap_or(false)
                        || !md.procs.is_empty()
                        || !md.subs.is_empty())
                        && let Err(e) = remove_dead_ops(&mut cx)
                    {
                        errs.push(e);
                    } else if let Err(e) = tristate::remove_merged(&mut cx, &merged) {
                        errs.push(e);
                    }
                }
            }
        }
        if !errs.is_empty() {
            return Err(errs);
        }
        wires::build(&mut cx, &inst_ops, &plan).map_err(one)?;
        super::proc::note_unheld_keeps(&mut cx);
        // An output port that a tri-state driver drives is a tri-state source of the instances.
        let outs_tri = tri_outputs(self.ir, m, self.tri_below);
        let tri: BTreeSet<String> = outs_tri
            .iter()
            .filter(|(_, t)| *t)
            .map(|(n, _)| n.clone())
            .collect();
        // Only a port of one leaf has a single enable, and not when its data can be z.
        let single: BTreeSet<String> = md
            .ports
            .iter()
            .zip(&leaves)
            .filter(|(p, l)| p.dir == PortDir::Out && l.len() == 1 && !z_fed.contains(&p.var))
            .map(|(p, l)| format!("{}{}", p.name, l[0].suffix))
            .collect();
        // A module that is instantiated exports the enable of each tri-state output that has
        // one, as one more output port after the declared ones.
        let (found, taken) = if self.instantiated && !self.is_top {
            let tri1: BTreeSet<String> = tri.intersection(&single).cloned().collect();
            export_enables(self.ir, m, &tri1, self.exports_below).map_err(one)?
        } else {
            (Vec::new(), BTreeSet::new())
        };
        let by_name: BTreeMap<&str, u32> = found.iter().map(|(n, j)| (n.as_str(), *j)).collect();
        for ((p, l), cp) in md.ports.iter().zip(&leaves).zip(&mut callee_ports) {
            cp.tri = p.dir == PortDir::Out
                && l.iter()
                    .any(|leaf| tri.contains(&format!("{}{}", p.name, leaf.suffix)));
            if !cp.tri {
                continue;
            }
            let name = l.first().map(|leaf| format!("{}{}", p.name, leaf.suffix));
            cp.en = match (&name, l.len()) {
                (Some(n), 1) => by_name.get(n.as_str()).copied(),
                _ => None,
            };
            if cp.en.is_none() {
                cp.why = Some(if self.is_top {
                    format!("module `{}` is also a top, so it exports no enable", md.def)
                } else if l.len() != 1 {
                    "the port has several leaves (an unpacked type), which have no single enable"
                        .to_owned()
                } else if z_fed.contains(&p.var) {
                    "the data of its tri-state driver reads a net that can be z".to_owned()
                } else if name.as_ref().is_some_and(|n| taken.contains(n)) {
                    format!(
                        "a port named `{}{}` already exists in its module",
                        name.as_deref().unwrap_or(""),
                        tristate::EN_SUFFIX
                    )
                } else {
                    "it is not driven by one tri-state driver or one instance output that has an enable"
                        .to_owned()
                });
            }
        }
        let enable_at = |name: &str| by_name.get(name).copied();
        let mut tri_out: Vec<bool> = outs_tri.iter().map(|(_, t)| *t).collect();
        let mut exports: Vec<Option<u32>> = outs_tri.iter().map(|(n, _)| enable_at(n)).collect();
        tri_out.resize(tri_out.len() + found.len(), false);
        exports.resize(tri_out.len(), None);
        Ok(Callee {
            word: m,
            name: name.to_owned(),
            ports: callee_ports,
            tri_out,
            exports,
        })
    }

    /// The callee of an instance and its connections, one per port of the callee.
    fn call(&mut self, inst: &Inst) -> Result<Call, Diagnostic> {
        if let Some(c) = inst.module {
            let callee = self
                .callees
                .get(c as usize)
                .and_then(Option::as_ref)
                .ok_or_else(|| {
                    Diagnostic::new(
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
                return Err(Diagnostic::new(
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

    /// The error for a connection of a name that is not a port of the Word module of a cell:
    /// a bus (`RTL0232`), or a pin that is not a signal port, or no pin (`RTL0227`).
    fn not_a_port(&self, cell: &str, name: &str, inst: &Inst) -> Diagnostic {
        let master = self.libs.and_then(|l| l.cell(cell).map(|id| l.master(id)));
        let prefix = format!("{name}[");
        let bit = master.and_then(|m| m.pins.iter().find(|p| p.name.starts_with(&prefix)));
        if let Some(bit) = bit {
            return Diagnostic::new(
                RTL0232,
                format!(
                    "instance `{}` of library cell `{cell}` connects `{name}`, which the cell has as the bus of `{}`; bus pins are not supported",
                    inst.name, bit.name
                ),
            )
            .at(location(self.ex, &inst.span));
        }
        let why = master.and_then(|m| m.pins.iter().find(|p| p.name == name)).map_or(
            "the cell has no pin of this name",
            |_| "the pin is not a signal input or output (power, ground, analog, bidirectional or internal)",
        );
        Diagnostic::new(
            RTL0227,
            format!(
                "instance `{}` of library cell `{cell}` connects `{name}`, which is not a port: {why}",
                inst.name
            ),
        )
        .at(location(self.ex, &inst.span))
    }

    /// The library module of a cell of the library set; made when it is first used.
    #[allow(
        clippy::too_many_lines,
        reason = "the pins, the arcs and the module of one cell"
    )]
    fn library_module(&mut self, cell: &str, span: &Span) -> Result<Callee, Diagnostic> {
        if let Some(c) = self.cells.get(cell) {
            return Ok(c.clone());
        }
        let at = location(self.ex, span);
        let Some(libs) = self.libs else {
            return Err(Diagnostic::new(
                RTL0226,
                format!(
                    "module `{cell}` is instantiated and not defined, and no library set is loaded to take it from"
                ),
            )
            .at(at));
        };
        let Some(id) = libs.cell(cell) else {
            return Err(Diagnostic::new(
                RTL0226,
                format!(
                    "module `{cell}` is instantiated and not defined, and it is not a cell of the loaded library set"
                ),
            )
            .at(at));
        };
        let word = self.ir.add_library_module(cell)?;
        let master = libs.master(id);
        let signal =
            |pin: &sc_db::library::MasterPin| matches!(pin.use_, PinUse::Signal | PinUse::Clock);
        // The inputs first, so that an output can name the inputs it depends on.
        let mut input_of_pin: BTreeMap<usize, ValueId> = BTreeMap::new();
        for (k, pin) in master.pins.iter().enumerate() {
            if pin.direction == PinDirection::Input && signal(pin) {
                let op = self.ir.add_op(
                    word,
                    OpSpec::Input {
                        name: &pin.name,
                        width: 1,
                    },
                    None,
                    None,
                )?;
                input_of_pin.insert(k, ValueId::new(self.ir.op_results(op).start));
            }
        }
        // An input reaches an output through a combinational arc of the cell. The data inputs
        // of the storage of a flop or a latch (the pins of `next_state`) reach the outputs
        // through the storage, which breaks the path; the other combinational arcs stay, such as
        // the clock to the output of a clock gate written with a latch.
        let storage: BTreeSet<usize> = master
            .seq
            .iter()
            .filter_map(|q| q.next_state.as_ref())
            .flat_map(function_pins)
            .collect();
        let mut ports = Vec::new();
        for (k, pin) in master.pins.iter().enumerate() {
            if !signal(pin) {
                continue;
            }
            match pin.direction {
                PinDirection::Input => {}
                PinDirection::Output => {
                    let mut deps: Vec<ValueId> = master
                        .arcs
                        .iter()
                        .filter(|a| {
                            a.kind == ArcKind::Combinational
                                && usize::from(a.to) == k
                                && !storage.contains(&usize::from(a.from))
                        })
                        .filter_map(|a| input_of_pin.get(&usize::from(a.from)).copied())
                        .collect();
                    deps.sort_unstable();
                    deps.dedup();
                    self.ir.add_op(
                        word,
                        OpSpec::LibraryOutput {
                            name: &pin.name,
                            width: 1,
                            deps: &deps,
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
                inout: false,
                pad: None,
                widths: vec![1],
                tri: false,
                en: None,
                why: None,
                data: Vec::new(),
                z: false,
            });
        }
        let callee = Callee {
            word,
            name: cell.to_owned(),
            ports,
            tri_out: Vec::new(),
            exports: Vec::new(),
        };
        self.cells.insert(cell.to_owned(), callee.clone());
        Ok(callee)
    }
}

impl Run<'_> {
    /// The library module of the black box `md`: a library module of `cell` with the ports of
    /// `md` in their order, each of the width of the port. A port `p` of one bit is the pin
    /// `p`, or `p[0]` when the cell has no pin `p`; a port of `w` bits is the pins `p[0]` to
    /// `p[w-1]`, bit `k` on `p[k]` (`sc_synth` reads the pins of a library port by the same
    /// rule). Two black boxes that name one cell share the module when their ports agree.
    #[allow(
        clippy::too_many_lines,
        reason = "the ports, their pins, the checks and the library module in one place"
    )]
    fn black_box_module(&mut self, md: &Module, cell: &str) -> Result<Callee, Diagnostic> {
        let at = location(self.ex, &md.span);
        let bad = |what: String| {
            Diagnostic::new(
                RTL0267,
                format!("black box `{}` as cell `{cell}`: {what}", md.def),
            )
            .at(at.clone())
        };
        // The ports with their width, from the declared type.
        let mut ports: Vec<(String, Dir, u32)> = Vec::with_capacity(md.ports.len());
        for p in &md.ports {
            let v = &md.vars[p.var as usize];
            let leaves = self.layouts.leaves(self.ex, v.ty, &p.name, &v.span)?;
            let input = match p.dir {
                PortDir::In => Dir::In,
                PortDir::Out => Dir::Out,
                PortDir::InOut => Dir::InOut,
            };
            // Bit k of the port binds to pin `p[k]`, which is the declared bit `k` only for a
            // packed vector whose every packed range runs down to 0 (`[n:0]`) and whose ranges
            // make up the width. An unpacked type, even of one leaf, has no packed bit order.
            let shape = |what: String| {
                Diagnostic::new(
                    RTL0271,
                    format!("black box `{}` as cell `{cell}`: {what}", md.def),
                )
                .at(at.clone())
            };
            match self.ex.types.get(v.ty as usize) {
                Some(crate::exchange::model::Type::Bits { packed, width, .. }) => {
                    let size: u64 = packed
                        .iter()
                        .map(|[l, r]| u64::from(l.abs_diff(*r)) + 1)
                        .product();
                    if !packed.is_empty()
                        && (packed.iter().any(|[l, r]| *r != 0 || l < r)
                            || u64::from(*width) % size != 0)
                    {
                        let text = packed.iter().fold(String::new(), |mut t, [l, r]| {
                            let _ = write!(t, "[{l}:{r}]");
                            t
                        });
                        return Err(shape(format!(
                            "port `{}` is declared {text}; the bits bind to the pins `{}[k]` only when every packed range runs down to 0 and the width is a whole number of the elements of the ranges",
                            p.name, p.name
                        )));
                    }
                }
                other => {
                    let kind = match other {
                        Some(crate::exchange::model::Type::Struct { .. }) => "an unpacked struct",
                        _ => "an unpacked array",
                    };
                    return Err(shape(format!(
                        "port `{}` is {kind}, which has no packed bit order to bind to the pins `{}[k]`",
                        p.name, p.name
                    )));
                }
            }
            let [leaf] = leaves.as_slice() else {
                return Err(shape(format!(
                    "port `{}` has several leaves, which have no packed bit order",
                    p.name
                )));
            };
            ports.push((p.name.clone(), input, leaf.width));
        }
        if let Some(c) = self.cells.get(cell) {
            let same = c.ports.len() == ports.len()
                && c.ports.iter().zip(&ports).all(|(a, (n, d, w))| {
                    a.name == *n
                        && a.input == (*d == Dir::In)
                        && a.inout == (*d == Dir::InOut)
                        && a.widths == [*w]
                });
            if !same {
                return Err(bad(
                    "another black box or an instance names this cell with other ports".to_owned(),
                ));
            }
            return Ok(c.clone());
        }
        let Some(libs) = self.libs else {
            return Err(bad("no library set is loaded".to_owned()));
        };
        let Some(id) = libs.cell(cell) else {
            return Err(bad("the loaded library set has no such cell".to_owned()));
        };
        let master = libs.master(id);
        let signal =
            |pin: &sc_db::library::MasterPin| matches!(pin.use_, PinUse::Signal | PinUse::Clock);
        let pin_of = |name: &str| master.pins.iter().position(|p| p.name == name);
        // The pins of each port, bit 0 first.
        let mut pins: Vec<Vec<usize>> = Vec::with_capacity(ports.len());
        for (name, dir, width) in &ports {
            let names: Vec<String> = if *width == 1 && pin_of(name).is_some() {
                vec![name.clone()]
            } else {
                (0..*width)
                    .map(|k| sc_core::names::bus_bit_name(name, k))
                    .collect()
            };
            let mut list = Vec::with_capacity(names.len());
            for n in &names {
                let Some(k) = pin_of(n) else {
                    return Err(bad(format!(
                        "port `{name}` needs the pin `{n}`, which the cell lacks"
                    )));
                };
                let pin = &master.pins[k];
                let (want, what, fits) = match dir {
                    Dir::In => (PinDirection::Input, "input", signal(pin)),
                    Dir::Out => (PinDirection::Output, "output", signal(pin)),
                    // A pad pin is a signal or an analog pin; the supply pins are no ports.
                    Dir::InOut => (
                        PinDirection::Inout,
                        "inout",
                        signal(pin) || pin.use_ == PinUse::Analog,
                    ),
                };
                if !fits || pin.direction != want {
                    return Err(bad(format!(
                        "the pin `{n}` of port `{name}` is not a signal {what} of the cell"
                    )));
                }
                list.push(k);
            }
            pins.push(list);
        }
        let reached: BTreeSet<usize> = pins.iter().flatten().copied().collect();
        if let Some((_, p)) =
            master.pins.iter().enumerate().find(|(k, p)| {
                signal(p) && p.direction == PinDirection::Input && !reached.contains(k)
            })
        {
            return Err(bad(format!(
                "the signal input pin `{}` of the cell is reached by no port",
                p.name
            )));
        }
        let word = self.ir.add_library_module(cell)?;
        let mut input_of_pin: BTreeMap<usize, ValueId> = BTreeMap::new();
        for ((name, dir, width), list) in ports.iter().zip(&pins) {
            if *dir != Dir::In {
                continue;
            }
            let op = self.ir.add_op(
                word,
                OpSpec::Input {
                    name,
                    width: *width,
                },
                None,
                None,
            )?;
            let v = ValueId::new(self.ir.op_results(op).start);
            for k in list {
                input_of_pin.insert(*k, v);
            }
        }
        // As for a library cell: an output depends on the inputs of its combinational arcs
        // that do not end in the storage.
        let storage: BTreeSet<usize> = master
            .seq
            .iter()
            .filter_map(|q| q.next_state.as_ref())
            .flat_map(function_pins)
            .collect();
        for ((name, dir, width), list) in ports.iter().zip(&pins) {
            if *dir == Dir::In {
                continue;
            }
            if *dir == Dir::InOut {
                self.ir.add_inout(word, name, *width)?;
                continue;
            }
            let mut deps: Vec<ValueId> = master
                .arcs
                .iter()
                .filter(|a| {
                    a.kind == ArcKind::Combinational
                        && list.contains(&usize::from(a.to))
                        && !storage.contains(&usize::from(a.from))
                })
                .filter_map(|a| input_of_pin.get(&usize::from(a.from)).copied())
                .collect();
            deps.sort_unstable();
            deps.dedup();
            self.ir.add_op(
                word,
                OpSpec::LibraryOutput {
                    name,
                    width: *width,
                    deps: &deps,
                },
                None,
                None,
            )?;
        }
        let callee = Callee {
            word,
            name: cell.to_owned(),
            ports: ports
                .into_iter()
                .map(|(name, dir, width)| CPort {
                    name,
                    input: dir == Dir::In,
                    inout: dir == Dir::InOut,
                    pad: None,
                    widths: vec![width],
                    tri: false,
                    en: None,
                    why: None,
                    data: Vec::new(),
                    z: false,
                })
                .collect(),
            tri_out: Vec::new(),
            exports: Vec::new(),
        };
        self.cells.insert(cell.to_owned(), callee.clone());
        Ok(callee)
    }
}

/// The `output` ops of module `m` in order, with their names and whether a tri-state driver
/// drives them: the value is a `tristate`, a `concat` with such a part, or a result of an
/// instance whose callee output is tri-state (`below`, by callee module and output position).
/// The walk uses an explicit stack.
fn tri_outputs(ir: &WordIr, m: WModuleId, below: &BTreeMap<u32, Vec<bool>>) -> Vec<(String, bool)> {
    use sc_word::OpKind;
    let is_tri = |root: ValueId| {
        let mut stack = vec![root];
        let mut seen = BTreeSet::new();
        while let Some(v) = stack.pop() {
            if !seen.insert(v) {
                continue;
            }
            let op = ir.value_op(v);
            match ir.op_kind(op) {
                OpKind::Tristate => return true,
                OpKind::Concat => stack.extend(ir.op_args(op)),
                OpKind::Inst => {
                    let k = (v.raw() - ir.op_results(op).start) as usize;
                    let callee = ir.op_attr(op)[0];
                    if below.get(&callee).and_then(|t| t.get(k)).copied() == Some(true) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    };
    ir.ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Output)
        .map(|o| {
            let tri = ir.op_args(o).first().is_some_and(|v| is_tri(*v));
            (
                ir.str(sc_word::StrId::new(ir.op_attr(o)[0])).to_owned(),
                tri,
            )
        })
        .collect()
}

/// The outputs that export an enable (name and output position) and the tri-state outputs that
/// were skipped because the name of the enable port is taken.
type Exported = (Vec<(String, u32)>, BTreeSet<String>);

/// Adds to module `m` an output `<name>#en` for each tri-state output `name` of `tri` whose
/// value has an enable (`tristate::enable_of`; `below` is the exports of the callees), after the
/// existing outputs. A name that a port of the module already has is skipped. Returns the name
/// and the output position of each new port, and the outputs that were skipped for the name.
fn export_enables(
    ir: &mut WordIr,
    m: WModuleId,
    tri: &BTreeSet<String>,
    below: &BTreeMap<u32, Vec<Option<u32>>>,
) -> Result<Exported, Diagnostic> {
    use sc_word::OpKind;
    let ports: Vec<_> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| matches!(ir.op_kind(*o), OpKind::Output | OpKind::Input))
        .collect();
    // WRD0105: port names are unique across inputs and outputs.
    let names: BTreeSet<String> = ports
        .iter()
        .map(|o| ir.str(sc_word::StrId::new(ir.op_attr(*o)[0])).to_owned())
        .collect();
    let mut at = u32::try_from(
        ports
            .iter()
            .filter(|o| ir.op_kind(**o) == OpKind::Output)
            .count(),
    )
    .unwrap_or(u32::MAX);
    let mut found: Vec<(String, ValueId)> = Vec::new();
    let mut taken = BTreeSet::new();
    for o in ports.iter().filter(|o| ir.op_kind(**o) == OpKind::Output) {
        let name = ir.str(sc_word::StrId::new(ir.op_attr(*o)[0])).to_owned();
        if !tri.contains(&name) {
            continue;
        }
        if names.contains(&format!("{name}{}", tristate::EN_SUFFIX)) {
            taken.insert(name);
            continue;
        }
        let en = ir
            .op_args(*o)
            .first()
            .and_then(|v| tristate::enable_of(ir, *v, below));
        if let Some(en) = en {
            found.push((name, en));
        }
    }
    let mut out = Vec::new();
    for (name, en) in found {
        let port = format!("{name}{}", tristate::EN_SUFFIX);
        ir.add_op(
            m,
            OpSpec::Output {
                name: &port,
                value: en,
            },
            None,
            None,
        )?;
        out.push((name, at));
        at += 1;
    }
    Ok((out, taken))
}

/// The callee module of an instance, when it is in range and lowered.
fn active_callee(inst: &Inst, n: usize, active: &impl Fn(usize) -> bool) -> Option<usize> {
    inst.module
        .and_then(|c| usize::try_from(c).ok())
        .filter(|&c| c < n && active(c))
}

/// The lowered modules in caller-before-callee order (Kahn's algorithm over the instances).
fn callers_first(ex: &Exchange, active: &impl Fn(usize) -> bool) -> Vec<usize> {
    let n = ex.modules.len();
    // A module that is not active has no arc in or out: a lone source, left out of the order.
    sc_core::topo::kahn(
        n,
        |u, visit| {
            if active(u) {
                for inst in &ex.modules[u].insts {
                    if let Some(c) = active_callee(inst, n, active) {
                        visit(c);
                    }
                }
            }
        },
        sc_core::topo::Ties::Last,
    )
    .into_iter()
    .filter(|&u| active(u))
    .collect()
}

/// The variables of `md` with exactly one whole-variable continuous assignment (or net
/// declaration assignment) and no other driver among the assignments, the input ports and
/// the output connections of instances, with the expression of that assignment. A
/// procedure that also wrote such a variable would be a multiple-driver error of its own.
fn single_assigns(ex: &Exchange, md: &Module) -> BTreeMap<u32, u32> {
    let mut single: BTreeMap<u32, Option<u32>> = BTreeMap::new();
    for p in &md.ports {
        if p.dir == PortDir::In {
            single.insert(p.var, None);
        }
    }
    for (var, init) in declaration_assigns(md) {
        single
            .entry(var)
            .and_modify(|e| *e = None)
            .or_insert(Some(init));
    }
    for a in &md.assigns {
        if let Some(crate::exchange::model::Expr::Ref { var, .. }) = md.exprs.get(a.lhs as usize) {
            single
                .entry(*var)
                .and_modify(|e| *e = None)
                .or_insert(Some(a.rhs));
        }
    }
    for inst in &md.insts {
        if let Some(ci) = inst.module.and_then(|c| usize::try_from(c).ok())
            && let Some(callee) = ex.modules.get(ci)
        {
            for (port, conn) in callee.ports.iter().zip(&inst.conns) {
                if port.dir != PortDir::In
                    && let Some(e) = conn
                    && let Some(crate::exchange::model::Expr::Ref { var, .. }) =
                        md.exprs.get(*e as usize)
                {
                    single.insert(*var, None);
                }
            }
        }
    }
    single
        .into_iter()
        .filter_map(|(v, rhs)| rhs.map(|r| (v, r)))
        .collect()
}

/// For each module of `ex`, the input port variables that receive the same defined constant
/// from every instance. Top modules and black boxes have no constant inputs. Modules are
/// visited callers first, so constants pass through any depth of hierarchy, through single
/// whole-variable continuous assignments and through constant selects.
fn uniform_const_inputs(
    ex: &Exchange,
    is_bb: &[bool],
    live: &[bool],
) -> Vec<BTreeMap<u32, Vec<bool>>> {
    let n = ex.modules.len();
    let active = |i: usize| live.is_empty() || (live[i] && !is_bb[i]);
    let order = callers_first(ex, &active);
    // `Some(bits)`: the same constant so far; `None`: varying, or an input of a top module.
    let mut state: Vec<BTreeMap<u32, Option<Vec<bool>>>> = vec![BTreeMap::new(); n];
    for &t in &ex.top {
        if let Some(ti) = usize::try_from(t).ok().filter(|&i| i < n) {
            for p in &ex.modules[ti].ports {
                if p.dir == PortDir::In {
                    state[ti].insert(p.var, None);
                }
            }
        }
    }
    for mi in order {
        let md = &ex.modules[mi];
        let known: BTreeMap<u32, Vec<bool>> = state[mi]
            .iter()
            .filter_map(|(&var, val)| val.as_ref().map(|b| (var, b.clone())))
            .collect();
        let assigns = single_assigns(ex, md);
        for inst in &md.insts {
            let Some(ci) = active_callee(inst, n, &active) else {
                continue;
            };
            let callee = &ex.modules[ci];
            for (port, conn) in callee.ports.iter().zip(&inst.conns) {
                if port.dir != PortDir::In {
                    continue;
                }
                let val = conn.and_then(|e| eval_const_bits(ex, md, e, &known, &assigns));
                match state[ci].get_mut(&port.var) {
                    None => {
                        state[ci].insert(port.var, val);
                    }
                    Some(slot) => {
                        if slot.is_some() && *slot != val {
                            *slot = None;
                        }
                    }
                }
            }
        }
    }
    state
        .into_iter()
        .map(|m| {
            m.into_iter()
                .filter_map(|(k, v)| v.map(|b| (k, b)))
                .collect()
        })
        .collect()
}

/// The `input` ops of the input ports, one per leaf, and the drivers of their variables.
fn input_ports(
    cx: &mut Cx<'_>,
    drivers: &mut Drivers<'_>,
    leaves: &[Vec<Leaf>],
    const_inputs: &BTreeMap<u32, Vec<bool>>,
    errs: &mut Errors,
) {
    let md = cx.md;
    for (p, l) in md.ports.iter().zip(leaves) {
        if p.dir != PortDir::In {
            continue;
        }
        let var = &md.vars[p.var as usize];
        let known = const_inputs.get(&p.var);
        let mut lo = 0;
        for leaf in l {
            let n = format!("{}{}", p.name, leaf.suffix);
            let spec = OpSpec::Input {
                name: &n,
                width: leaf.width,
            };
            let driven = add_op(cx, spec, &var.span)
                .and_then(|op| {
                    mark_ranged(cx, op, leaf)?;
                    Ok(ValueId::new(cx.ir.op_results(op).start))
                })
                .and_then(|v| {
                    if let Some(all) = known {
                        let end = (lo + leaf.width) as usize;
                        if end <= all.len()
                            && let Some(bits) = bits_from(&all[lo as usize..end])
                        {
                            drivers.set_const_input(v, bits);
                        }
                    }
                    drivers.drive(cx, p.var, lo, leaf.width, v, &var.span)
                });
            if let Err(e) = driven {
                errs.push(e);
            }
            lo += leaf.width;
        }
    }
}

/// The `output` ops of the output ports: each reads its variable, so the drivers resolve it.
fn output_ports(
    cx: &mut Cx<'_>,
    drivers: &mut Drivers<'_>,
    leaves: &[Vec<Leaf>],
    errs: &mut Errors,
) {
    let md = cx.md;
    for (p, l) in md.ports.iter().zip(leaves) {
        if p.dir != PortDir::Out {
            continue;
        }
        let var = &md.vars[p.var as usize];
        let mut lo = 0;
        for leaf in l {
            let n = format!("{}{}", p.name, leaf.suffix);
            let made = drivers
                .placeholder(cx, p.var, lo, leaf.width, &var.span)
                .and_then(|v| add_op(cx, OpSpec::Output { name: &n, value: v }, &var.span))
                .and_then(|op| mark_ranged(cx, op, leaf));
            if let Err(e) = made {
                errs.push(e);
            }
            lo += leaf.width;
        }
    }
}

/// The value of an expression of a continuous context. An expression with calls runs the
/// subroutines that it calls (see `stmt::value`); any other expression is lowered as it is.
fn lower_value(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    e: u32,
) -> Result<ValueId, Diagnostic> {
    if effects(cx, e)?.is_empty() {
        super::expr::expr(cx, d, e)
    } else {
        value(cx, d, layouts, e)
    }
}

/// The value that expression `e` drives: a tri-state driver is `word.tristate`, any other
/// expression is lowered as `lower_value` does.
fn lower_driver(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    e: u32,
) -> Result<ValueId, Diagnostic> {
    match tristate::pattern(cx, e)? {
        None => lower_value(cx, d, layouts, e),
        Some(t) => {
            let cond = lower_value(cx, d, layouts, t.cond)?;
            let data = match t.idle {
                Some(w) => super::expr::int_const(cx, w, 0, &t.span)?,
                None => lower_value(cx, d, layouts, t.data)?,
            };
            tristate::drive(cx, &t, cond, data)
        }
    }
}

/// A continuous assignment: the right side drives the targets of the left side.
fn assign(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    (lhs, rhs): (u32, u32),
    span: &Span,
) -> Result<(), Diagnostic> {
    let v = match assigned_constant(cx, (lhs, rhs), span)? {
        Some(v) => v,
        None => lower_driver(cx, d, layouts, rhs)?,
    };
    let target = targets(cx, d, lhs)?;
    drive_parts(cx, d, &target, v, span, "the assignment")
}

/// A net declaration assignment (IEEE 1800-2023 10.3.1): `init` drives the whole net.
fn declaration(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    var: u32,
    init: u32,
) -> Result<(), Diagnostic> {
    let span = cx.md.vars[var as usize].span;
    let v = lower_driver(cx, d, layouts, init)?;
    let total = d.width(cx, var)?;
    d.drive(cx, var, 0, total, v, &span)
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
        return Err(Diagnostic::new(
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
                OpSpec::Extract {
                    a: value,
                    low: pos,
                    width: *w,
                },
                span,
            )?
        };
        match t {
            Target::Fixed { var, lo, width } => d.drive(cx, *var, *lo, *width, part, span)?,
            Target::Outside { var } => {
                let name = &cx.md.vars[*var as usize].name;
                let note = Diagnostic::new(
                    RTL0253,
                    format!(
                        "{what} writes `{name}` wholly outside its bits, so it drives nothing (IEEE 1800-2023 7.4.5, 11.5.1)"
                    ),
                )
                .at(location(cx.ex, span))
                .with_payload(serde_json::json!({ "variable": name }));
                cx.diags.push(note);
            }
            Target::Clipped {
                var,
                lo,
                width,
                skip,
                indices: (left, right),
                unpacked,
            } => {
                let inside = add(
                    cx,
                    OpSpec::Extract {
                        a: part,
                        low: *skip,
                        width: *width,
                    },
                    span,
                )?;
                d.drive(cx, *var, *lo, *width, inside, span)?;
                let name = &cx.md.vars[*var as usize].name;
                let (code, rule) = if *unpacked {
                    (RTL0259, "7.4.5, and 11.5.1 by analogy")
                } else {
                    (RTL0254, "11.5.1")
                };
                let note = Diagnostic::new(
                    code,
                    format!(
                        "{what} writes `{name}` partly outside its bits; it drives [{left}:{right}] of the select only (IEEE 1800-2023 {rule})"
                    ),
                )
                .at(location(cx.ex, span))
                .with_payload(serde_json::json!({
                    "variable": name,
                    "left": left,
                    "right": right,
                }));
                cx.diags.push(note);
            }
            Target::Dynamic { var, .. } | Target::Elem { var, .. } => {
                return Err(Diagnostic::new(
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
#[allow(
    clippy::too_many_lines,
    reason = "the arguments, the op and the outputs of one instance"
)]
fn instance(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    (inst, call): (&Inst, &Call),
    (out_k, is_load): (usize, &dyn Fn(usize) -> bool),
) -> Result<sc_word::OpId, Diagnostic> {
    let mut done = 0;
    let span = &inst.span;
    let mut args: Vec<ValueId> = Vec::new();
    for (k, (port, conn)) in call.callee.ports.iter().zip(&call.conns).enumerate() {
        if !port.input {
            continue;
        }
        if is_load(k) {
            // A load takes its bits from the wire: its operand is a placeholder.
            for w in &port.widths {
                args.push(add(cx, OpSpec::Undef { width: *w }, span)?);
            }
            continue;
        }
        if let Some(e) = conn {
            // A port of an unpacked type is one Word port per leaf, the first leaf in the
            // lowest bits of the connection.
            let v = lower_value(cx, d, layouts, *e)?;
            let have = cx.ir.value_width(v);
            let total: u32 = port.widths.iter().sum();
            if have != total {
                return Err(Diagnostic::new(
                    WIDTH_RULE,
                    format!(
                        "port `{}` of instance `{}` has {total} bits and its connection has {have}",
                        port.name, inst.name
                    ),
                )
                .at(location(cx.ex, span)));
            }
            let mut low = 0;
            for w in &port.widths {
                args.push(if *w == total {
                    v
                } else {
                    add(
                        cx,
                        OpSpec::Extract {
                            a: v,
                            low,
                            width: *w,
                        },
                        span,
                    )?
                });
                low += w;
            }
        } else {
            cx.diags.push(
                    Diagnostic::new(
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
                args.push(add(cx, OpSpec::Undef { width: *w }, span)?);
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
        if port.input || port.inout {
            continue;
        }
        // The results of the leaves of the port, the first leaf in the lowest bits.
        let leaves: Vec<u32> = results.by_ref().take(port.widths.len()).collect();
        if leaves.len() != port.widths.len() {
            break;
        }
        let Some(lhs) = conn else {
            continue;
        };
        d.at_output(out_k + done);
        done += 1;
        let value = if let [one] = leaves.as_slice() {
            ValueId::new(*one)
        } else {
            let parts: Vec<ValueId> = leaves.iter().rev().map(|v| ValueId::new(*v)).collect();
            add(
                cx,
                OpSpec::Nary {
                    kind: sc_word::OpKind::Concat,
                    args: &parts,
                },
                span,
            )?
        };
        let parts = targets(cx, d, *lhs)?;
        let what = format!(
            "the connection of port `{}` of instance `{}`",
            port.name, inst.name
        );
        drive_parts(cx, d, &parts, value, span, &what)?;
    }
    Ok(op)
}

mod wires;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod scaling;
