//! The model verifier: ids, widths, single driver, no combinational loop, ports bound.
//!
//! Registers, latches and the enable of a clock gate hold state, so a path through them is no
//! combinational loop; the gated clock follows its clock combinationally. An instance of a
//! module of the model passes exactly the dependencies that the callee has from its input ports
//! to its output ports. An instance of a library cell is taken to depend on all its inputs
//! in every output (the cell function is not known here).
//!
//! The checks run in two stages. Stage one checks ids and the hierarchy (`EQV0305`,
//! `EQV0306`); when it finds an error the verifier stops, because the later checks index the
//! tables. Stage two checks every module in order: widths and operand counts (`EQV0301`,
//! `EQV0307`, `EQV0308`, `EQV0309`, `EQV0310`), drivers (`EQV0302`), reads (`EQV0304`) and loops (`EQV0303`). The
//! diagnostics come in that order, by module, signal and item position, so the result is
//! deterministic.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use craft_api::diag::{Code, Diagnostic};

use crate::codes::{
    EQV0301, EQV0302, EQV0303, EQV0304, EQV0305, EQV0306, EQV0307, EQV0308, EQV0309, EQV0310,
    EQV0312, EQV0321, EQV0332, EQV0341,
};
use crate::ir::{
    Bit4, Dir, Inst, InstTarget, Model, Module, ModuleId, Node, Op, SelectForm, SigId,
};
use crate::rules::Rules;

#[derive(Clone, Copy, PartialEq, Eq)]
enum UseKind {
    Read,
    Drive,
}

struct Use {
    sig: SigId,
    kind: UseKind,
    what: String,
}

fn op_name(op: &Op) -> String {
    let text = format!("{op:?}");
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn node_label(i: usize, node: &Node) -> String {
    format!("node {i} ({})", op_name(&node.op))
}

fn name_or_index(name: &crate::ir::RegName, kind: &str, i: usize) -> String {
    if name.0.is_empty() {
        format!("{kind} {i}")
    } else {
        format!("{kind} `{name}`")
    }
}

/// Every signal reference of a module, in a fixed order, with a description of the item.
fn uses(module: &Module) -> Vec<Use> {
    let mut out = Vec::new();
    let mut add = |sig: SigId, kind: UseKind, what: String| out.push(Use { sig, kind, what });
    for p in &module.ports {
        match p.dir {
            Dir::In => add(p.sig, UseKind::Drive, format!("input port `{}`", p.name)),
            Dir::Out => add(p.sig, UseKind::Read, format!("output port `{}`", p.name)),
        }
    }
    for (i, n) in module.nodes.iter().enumerate() {
        let label = node_label(i, n);
        add(n.out, UseKind::Drive, label.clone());
        for (k, a) in n.args.iter().enumerate() {
            add(*a, UseKind::Read, format!("{label} operand {k}"));
        }
        if let Op::Tristate { en, d } = n.op {
            add(en, UseKind::Read, format!("{label} enable"));
            add(d, UseKind::Read, format!("{label} data"));
        }
    }
    for (i, r) in module.regs.iter().enumerate() {
        let label = name_or_index(&r.name, "register", i);
        add(r.clk, UseKind::Read, format!("{label} clock"));
        add(r.d, UseKind::Read, format!("{label} data"));
        if let Some(en) = r.en {
            add(en, UseKind::Read, format!("{label} enable"));
        }
        if let Some((s, _)) = &r.sync_rst {
            add(*s, UseKind::Read, format!("{label} synchronous reset"));
        }
        if let Some((s, _, v)) = &r.async_rst {
            add(*s, UseKind::Read, format!("{label} asynchronous reset"));
            add(
                *v,
                UseKind::Read,
                format!("{label} asynchronous reset value"),
            );
        }
        add(r.q, UseKind::Drive, label);
    }
    for (i, l) in module.latches.iter().enumerate() {
        let label = name_or_index(&l.name, "latch", i);
        add(l.en, UseKind::Read, format!("{label} enable"));
        add(l.d, UseKind::Read, format!("{label} data"));
        add(l.q, UseKind::Drive, label);
    }
    for (i, g) in module.clock_gates.iter().enumerate() {
        let label = format!("clock gate {i}");
        add(g.clk, UseKind::Read, format!("{label} clock"));
        add(g.en, UseKind::Read, format!("{label} enable"));
        add(g.te, UseKind::Read, format!("{label} test enable"));
        add(g.gclk, UseKind::Drive, label);
    }
    for inst in &module.insts {
        for c in &inst.conns {
            let what = format!("instance `{}` port `{}`", inst.name.as_flat(), c.port);
            let kind = match c.dir {
                Dir::In => UseKind::Read,
                Dir::Out => UseKind::Drive,
            };
            add(c.sig, kind, what);
        }
    }
    out
}

fn sig_label(module: &Module, s: SigId) -> String {
    match module.sigs.get(s.index()).and_then(|g| g.name.as_ref()) {
        Some(n) => format!("`{n}` (sig {})", s.0),
        None => format!("sig {}", s.0),
    }
}

fn diag(code: Code, module: &Module, msg: impl AsRef<str>) -> Diagnostic {
    Diagnostic::new(code, format!("module `{}`: {}", module.name, msg.as_ref()))
}

/// Stage one: ids and hierarchy. Returns the modules callee first.
fn stage_one(m: &Model, diags: &mut Vec<Diagnostic>) -> Vec<usize> {
    if m.top.index() >= m.modules.len() {
        diags.push(Diagnostic::new(
            EQV0305,
            format!(
                "the top module is {}, but the model has {} modules",
                m.top.0,
                m.modules.len()
            ),
        ));
    }
    for module in &m.modules {
        for u in uses(module) {
            if u.sig.index() >= module.sigs.len() {
                diags.push(diag(
                    EQV0305,
                    module,
                    format!(
                        "{} names sig {}, but the module has {} sigs",
                        u.what,
                        u.sig.0,
                        module.sigs.len()
                    ),
                ));
            }
        }
        for inst in &module.insts {
            if let InstTarget::Module(id) = inst.target
                && id.index() >= m.modules.len()
            {
                diags.push(diag(
                    EQV0305,
                    module,
                    format!(
                        "instance `{}` names module {}, but the model has {} modules",
                        inst.name.as_flat(),
                        id.0,
                        m.modules.len()
                    ),
                ));
            }
        }
    }
    if !diags.is_empty() {
        return Vec::new();
    }
    // Depth first search over the instance edges, callees first, without recursion.
    let n = m.modules.len();
    let callees: Vec<Vec<usize>> = m
        .modules
        .iter()
        .map(|module| {
            module
                .insts
                .iter()
                .filter_map(|i| match i.target {
                    InstTarget::Module(id) => Some(id.index()),
                    InstTarget::Cell(_) => None,
                })
                .collect()
        })
        .collect();
    let mut state = vec![0u8; n]; // 0 new, 1 on the path, 2 done
    let mut order = Vec::with_capacity(n);
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        let mut path: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&(v, e)) = path.last() {
            if let Some(&w) = callees[v].get(e) {
                if let Some(top) = path.last_mut() {
                    top.1 += 1;
                }
                match state[w] {
                    0 => {
                        state[w] = 1;
                        path.push((w, 0));
                    }
                    1 => {
                        let from = path.iter().position(|&(x, _)| x == w).unwrap_or(0);
                        let mut chain: Vec<&str> = path[from..]
                            .iter()
                            .map(|&(x, _)| m.modules[x].name.as_str())
                            .collect();
                        chain.push(m.modules[w].name.as_str());
                        diags.push(Diagnostic::new(
                            EQV0306,
                            format!("module hierarchy is recursive: {}", chain.join(" -> ")),
                        ));
                    }
                    _ => {}
                }
            } else {
                state[v] = 2;
                order.push(v);
                path.pop();
            }
        }
    }
    order
}

enum Problem {
    Form(String),
    Arity(String),
    Width(String),
}

fn arity_of(op: &Op) -> Option<usize> {
    match op {
        Op::Const(_) | Op::Free | Op::Undriven | Op::Tristate { .. } => Some(0),
        Op::Not
        | Op::RedAnd
        | Op::RedOr
        | Op::RedXor
        | Op::RedNand
        | Op::RedNor
        | Op::RedXnor
        | Op::LogNot
        | Op::TwoState
        | Op::Neg
        | Op::Repl(_)
        | Op::Slice { .. }
        | Op::Ext { .. }
        | Op::WildEq { .. }
        | Op::WildNe { .. } => Some(1),
        Op::Mux { .. } => Some(3),
        Op::Concat | Op::Select { .. } | Op::Resolve => None,
        _ => Some(2),
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per op class")]
fn node_problems(module: &Module, i: usize, node: &Node) -> Vec<Problem> {
    let label = node_label(i, node);
    let w = |s: SigId| module.sigs[s.index()].width;
    let aw: Vec<u32> = node.args.iter().map(|a| w(*a)).collect();
    let ow = w(node.out);
    let mut out = Vec::new();
    match arity_of(&node.op) {
        Some(k) if k != aw.len() => {
            out.push(Problem::Arity(format!(
                "{label} has {} operands, but the op takes {k}",
                aw.len()
            )));
            return out;
        }
        None if aw.is_empty() => {
            out.push(Problem::Arity(format!(
                "{label} has 0 operands, but the op takes at least 1"
            )));
            return out;
        }
        _ => {}
    }
    let result_is = |out: &mut Vec<Problem>, want: u64| {
        if u64::from(ow) != want {
            out.push(Problem::Width(format!(
                "{label} has result width {ow}, but the op gives {want}"
            )));
        }
    };
    let equal = |out: &mut Vec<Problem>| {
        if aw[0] != aw[1] {
            out.push(Problem::Width(format!(
                "{label} has operand widths {} and {}, which must be equal",
                aw[0], aw[1]
            )));
        }
    };
    match &node.op {
        Op::Const(b) => result_is(&mut out, u64::from(b.width())),
        Op::Not | Op::TwoState | Op::Neg | Op::Shl | Op::Shr | Op::AShr => {
            result_is(&mut out, u64::from(aw[0]));
        }
        Op::And
        | Op::Or
        | Op::Xor
        | Op::Xnor
        | Op::Add
        | Op::Sub
        | Op::Mul
        | Op::Div { .. }
        | Op::Mod { .. } => {
            equal(&mut out);
            result_is(&mut out, u64::from(aw[0]));
        }
        Op::RedAnd
        | Op::RedOr
        | Op::RedXor
        | Op::RedNand
        | Op::RedNor
        | Op::RedXnor
        | Op::LogNot
        | Op::LogAnd
        | Op::LogOr => result_is(&mut out, 1),
        Op::Lt { .. }
        | Op::Le { .. }
        | Op::Gt { .. }
        | Op::Ge { .. }
        | Op::Eq
        | Op::Ne
        | Op::CaseEq
        | Op::CaseNe => {
            equal(&mut out);
            result_is(&mut out, 1);
        }
        Op::WildEq { pattern } | Op::WildNe { pattern } => {
            if u64::from(pattern.width()) != u64::from(aw[0]) {
                out.push(Problem::Width(format!(
                    "{label} compares an operand of width {} with a pattern of width {}",
                    aw[0],
                    pattern.width()
                )));
            }
            result_is(&mut out, 1);
        }
        Op::Concat => result_is(&mut out, aw.iter().map(|x| u64::from(*x)).sum()),
        Op::Repl(k) => {
            if *k == 0 {
                out.push(Problem::Width(format!("{label} replicates 0 times")));
            }
            result_is(&mut out, u64::from(*k) * u64::from(aw[0]));
        }
        Op::Slice { lo, width } => {
            if *width == 0 || u64::from(*lo) + u64::from(*width) > u64::from(aw[0]) {
                out.push(Problem::Width(format!(
                    "{label} reads bits {lo} +: {width} of an operand of width {}",
                    aw[0]
                )));
            }
            result_is(&mut out, u64::from(*width));
        }
        Op::DynSlice { width, .. } => {
            if *width == 0 {
                out.push(Problem::Width(format!("{label} reads 0 bits")));
            }
            result_is(&mut out, u64::from(*width));
        }
        Op::Ext { width, .. } => {
            if *width < aw[0] {
                out.push(Problem::Width(format!(
                    "{label} extends an operand of width {} to the smaller width {width}",
                    aw[0]
                )));
            }
            result_is(&mut out, u64::from(*width));
        }
        Op::Mux { form } => {
            if *form == SelectForm::Case {
                out.push(Problem::Form(format!(
                    "{label} is a two-way mux in the Case form; a case is one Select, never a \
                     chain of muxes"
                )));
            }
            if aw[1] != aw[2] {
                out.push(Problem::Width(format!(
                    "{label} has branch widths {} and {}, which must be equal",
                    aw[1], aw[2]
                )));
            }
            result_is(&mut out, u64::from(aw[1]));
        }
        Op::Select { form, wild } => {
            if matches!(form, SelectForm::Cond | SelectForm::If) {
                out.push(Problem::Form(format!(
                    "{label} is a Select in the {form:?} form; only Case, Unique and Priority \
                     select by labels"
                )));
            }
            // Selector, items of (label, value), default.
            let items = aw.len().saturating_sub(2) / 2;
            if !wild.is_empty()
                && (wild.len() != items
                    || wild
                        .iter()
                        .any(|w| u64::try_from(w.len()) != Ok(u64::from(aw[0]))))
            {
                out.push(Problem::Width(format!(
                    "{label} has wildcard masks that are not one per item of the selector width {}",
                    aw[0]
                )));
            }
            if aw.len() < 4 || !aw.len().is_multiple_of(2) {
                out.push(Problem::Arity(format!(
                    "{label} has {} operands, but a select takes a selector, one or more \
                     (label, value) pairs and a default",
                    aw.len()
                )));
                return out;
            }
            let dw = aw[aw.len() - 1];
            for (k, pair) in aw[1..aw.len() - 1].chunks(2).enumerate() {
                if pair[0] != aw[0] {
                    out.push(Problem::Width(format!(
                        "{label} has label {k} of width {}, but the selector has width {}",
                        pair[0], aw[0]
                    )));
                }
                if pair[1] != dw {
                    out.push(Problem::Width(format!(
                        "{label} has value {k} of width {}, but the default has width {dw}",
                        pair[1]
                    )));
                }
            }
            result_is(&mut out, u64::from(dw));
        }
        Op::Tristate { en, d } => {
            if w(*en) != 1 {
                out.push(Problem::Width(format!(
                    "{label} has an enable of width {}, which must be 1",
                    w(*en)
                )));
            }
            result_is(&mut out, u64::from(w(*d)));
        }
        Op::Resolve => {
            if let Some(k) = aw.iter().position(|a| *a != aw[0]) {
                out.push(Problem::Width(format!(
                    "{label} has driver {k} of width {}, but driver 0 has width {}",
                    aw[k], aw[0]
                )));
            }
            result_is(&mut out, u64::from(aw[0]));
        }
        Op::Free | Op::Undriven => {}
    }
    out
}

/// Two instances of a module, of modules or of library cells, must not share a name: the
/// miter pairs cell instances by name and the flattened paths are built from the names.
fn check_inst_names(module: &Module, diags: &mut Vec<Diagnostic>) {
    let mut first: BTreeMap<&str, usize> = BTreeMap::new();
    for (k, inst) in module.insts.iter().enumerate() {
        if let Some(&j) = first.get(inst.name.as_flat()) {
            diags.push(diag(
                EQV0332,
                module,
                format!(
                    "instance {k} repeats the name `{}` of instance {j}",
                    inst.name.as_flat()
                ),
            ));
        } else {
            first.insert(inst.name.as_flat(), k);
        }
    }
}

fn check_ports(module: &Module, diags: &mut Vec<Diagnostic>) {
    let mut first: BTreeMap<String, usize> = BTreeMap::new();
    for (k, p) in module.ports.iter().enumerate() {
        let name = p.name.key();
        if let Some(&j) = first.get(&name) {
            diags.push(diag(
                EQV0309,
                module,
                format!("port {k} repeats the name `{name}` of port {j}"),
            ));
        } else {
            first.insert(name, k);
        }
    }
}

#[allow(clippy::too_many_lines, reason = "one block per kind of element")]
fn check_widths(m: &Model, module: &Module, diags: &mut Vec<Diagnostic>) {
    let w = |s: SigId| module.sigs[s.index()].width;
    for (i, s) in module.sigs.iter().enumerate() {
        if s.width == 0 {
            diags.push(diag(
                EQV0301,
                module,
                format!("sig {i} has width 0, but a signal has at least 1 bit"),
            ));
        }
        if let Some(n) = &s.name
            && n.width() != Some(u64::from(s.width))
        {
            diags.push(diag(
                EQV0310,
                module,
                format!(
                    "sig {i} has width {}, but its declared name `{n}` holds {} bits",
                    s.width,
                    width_text(n.width())
                ),
            ));
        }
    }
    for (i, n) in module.nodes.iter().enumerate() {
        for p in node_problems(module, i, n) {
            match p {
                Problem::Form(msg) => diags.push(diag(EQV0312, module, msg)),
                Problem::Arity(msg) => diags.push(diag(EQV0307, module, msg)),
                Problem::Width(msg) => diags.push(diag(EQV0301, module, msg)),
            }
        }
    }
    let want = |diags: &mut Vec<Diagnostic>, what: String, got: u32, want: u32| {
        if got != want {
            diags.push(diag(
                EQV0301,
                module,
                format!("{what} has width {got}, but it must be {want}"),
            ));
        }
    };
    for (i, r) in module.regs.iter().enumerate() {
        let label = name_or_index(&r.name, "register", i);
        let q = w(r.q);
        if !r.name.0.is_empty() && r.name.width() != Some(u64::from(q)) {
            diags.push(diag(
                EQV0310,
                module,
                format!(
                    "{label} has width {q}, but its declared name holds {} bits",
                    width_text(r.name.width())
                ),
            ));
        }
        want(diags, format!("{label} clock"), w(r.clk), 1);
        want(diags, format!("{label} data"), w(r.d), q);
        if let Some(en) = r.en {
            want(diags, format!("{label} enable"), w(en), 1);
        }
        if let Some((s, v)) = &r.sync_rst {
            want(diags, format!("{label} synchronous reset"), w(*s), 1);
            want(
                diags,
                format!("{label} synchronous reset value"),
                v.width(),
                q,
            );
        }
        if let Some((s, _, v)) = &r.async_rst {
            want(diags, format!("{label} asynchronous reset"), w(*s), 1);
            want(diags, format!("{label} asynchronous reset value"), w(*v), q);
        }
        if let Some(v) = &r.init {
            want(diags, format!("{label} initial value"), v.width(), q);
        }
    }
    for (i, l) in module.latches.iter().enumerate() {
        let label = name_or_index(&l.name, "latch", i);
        let q = w(l.q);
        if !l.name.0.is_empty() && l.name.width() != Some(u64::from(q)) {
            diags.push(diag(
                EQV0310,
                module,
                format!(
                    "{label} has width {q}, but its declared name holds {} bits",
                    width_text(l.name.width())
                ),
            ));
        }
        want(diags, format!("{label} enable"), w(l.en), 1);
        want(diags, format!("{label} data"), w(l.d), q);
    }
    for (i, g) in module.clock_gates.iter().enumerate() {
        for (what, s) in [
            ("clock", g.clk),
            ("enable", g.en),
            ("test enable", g.te),
            ("gated clock", g.gclk),
        ] {
            want(diags, format!("clock gate {i} {what}"), w(s), 1);
        }
    }
    for inst in &module.insts {
        if let InstTarget::Module(id) = inst.target {
            check_inst(m, module, inst, id, diags);
        }
    }
}

fn width_text(w: Option<u64>) -> String {
    w.map_or_else(|| "more than 2^64".to_owned(), |w| w.to_string())
}

fn check_inst(
    m: &Model,
    module: &Module,
    inst: &Inst,
    callee_id: ModuleId,
    diags: &mut Vec<Diagnostic>,
) {
    let callee = &m.modules[callee_id.index()];
    let ports: BTreeMap<String, &crate::ir::Port> = callee
        .ports
        .iter()
        .map(|p| (p.name.to_string(), p))
        .collect();
    let mut seen = BTreeSet::new();
    for c in &inst.conns {
        let Some(p) = ports.get(&c.port) else {
            diags.push(diag(
                EQV0308,
                module,
                format!(
                    "instance `{}` binds port `{}`, which module `{}` does not have",
                    inst.name.as_flat(),
                    c.port,
                    callee.name
                ),
            ));
            continue;
        };
        if !seen.insert(c.port.as_str()) {
            diags.push(diag(
                EQV0308,
                module,
                format!(
                    "instance `{}` binds port `{}` twice",
                    inst.name.as_flat(),
                    c.port
                ),
            ));
            continue;
        }
        if p.dir != c.dir {
            diags.push(diag(
                EQV0308,
                module,
                format!(
                    "instance `{}` binds port `{}` as {:?}, but module `{}` declares it {:?}",
                    inst.name.as_flat(),
                    c.port,
                    c.dir,
                    callee.name,
                    p.dir
                ),
            ));
        }
        let want = callee.sigs[p.sig.index()].width;
        let got = module.sigs[c.sig.index()].width;
        if want != got {
            diags.push(diag(
                EQV0301,
                module,
                format!(
                    "instance `{}` port `{}` is bound to a signal of width {got}, but module \
                     `{}` declares width {want}",
                    inst.name.as_flat(),
                    c.port,
                    callee.name
                ),
            ));
        }
    }
    for name in ports.keys() {
        if !seen.contains(name.as_str()) {
            diags.push(diag(
                EQV0308,
                module,
                format!(
                    "instance `{}` leaves port `{name}` of module `{}` unbound",
                    inst.name.as_flat(),
                    callee.name
                ),
            ));
        }
    }
}

fn check_drivers(module: &Module, diags: &mut Vec<Diagnostic>) {
    let n = module.sigs.len();
    let mut drivers: Vec<Vec<String>> = vec![Vec::new(); n];
    let mut reader: Vec<Option<String>> = vec![None; n];
    for u in uses(module) {
        match u.kind {
            UseKind::Drive => drivers[u.sig.index()].push(u.what),
            UseKind::Read => {
                reader[u.sig.index()].get_or_insert(u.what);
            }
        }
    }
    for (i, d) in drivers.iter().enumerate() {
        if d.len() > 1 {
            diags.push(diag(
                EQV0302,
                module,
                format!(
                    "{} has {} drivers: {}",
                    sig_label(module, sig_id(i)),
                    d.len(),
                    d.join(", ")
                ),
            ));
        }
    }
    for i in 0..n {
        if let (true, Some(r)) = (drivers[i].is_empty(), &reader[i]) {
            diags.push(diag(
                EQV0304,
                module,
                format!(
                    "{} has no driver, but {r} reads it",
                    sig_label(module, sig_id(i))
                ),
            ));
        }
    }
}

/// The bounds of the bit-level loop check. The defaults are those of the reference reader (see
/// the format page, "Combinational cycles"): past a bound the check stops and gives
/// `EQV0321` for the cycles it could not decide.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// The most nodes of one bit graph.
    pub nodes: u64,
    /// The most edges of one bit graph.
    pub edges: u64,
    /// The most words of 8 bytes of one summary of a module. A summary counts every set that
    /// it holds while it is built (the words of its entries and a fixed overhead for each set)
    /// and, at the end, its classes (one word for each pair of a port and a bit).
    pub summary_words: u64,
}

/// The most nodes any bit graph can hold: node numbers are 32 bits and one is reserved.
const MAX_NODES: u64 = u32::MAX as u64 - 2;

impl Limits {
    /// The limits with `nodes` cut to what node numbers can hold.
    fn clamped(self) -> Limits {
        Limits {
            nodes: self.nodes.min(MAX_NODES),
            ..self
        }
    }
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            nodes: 1 << 27,
            edges: 1 << 27,
            summary_words: 1 << 26,
        }
    }
}

/// The bounds and the rules of one loop check.
#[derive(Clone, Copy)]
struct Setup {
    limits: Limits,
    rules: Rules,
}

/// Whether the seeded fault that leaves the control of every choice out of the loop check is on.
#[cfg(feature = "mutation-controls")]
fn control_ignored(rules: Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::LoopIgnoresControl)
}

#[cfg(not(feature = "mutation-controls"))]
fn control_ignored(_rules: Rules) -> bool {
    false
}

/// What the bit-level loop check did, for tests that count work instead of time.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Work {
    /// The limits that the check ran with, after the node bound was cut to what node numbers
    /// can hold.
    pub limits: Limits,
    /// The summaries built: one per module that a loop check needs, never one per instance.
    pub summaries: u64,
    /// The nodes of all bit graphs built, those of summaries and those of loop checks.
    pub bit_nodes: u64,
    /// The edges of all bit graphs built.
    pub bit_edges: u64,
    /// The most words that the live sets and the classes of one summary held together.
    pub summary_words: u64,
}

const NONE: u32 = u32::MAX;

/// A graph in compressed row form. An edge goes from the value read to the value that reads it.
struct Csr {
    start: Vec<usize>,
    adj: Vec<u32>,
}

impl Csr {
    fn new(n: usize, edges: &[(u32, u32)]) -> Csr {
        let mut start = vec![0usize; n + 1];
        for &(a, _) in edges {
            start[a as usize + 1] += 1;
        }
        for i in 0..n {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut adj = vec![0u32; edges.len()];
        for &(a, b) in edges {
            adj[fill[a as usize]] = b;
            fill[a as usize] += 1;
        }
        Csr { start, adj }
    }

    fn len(&self) -> usize {
        self.start.len() - 1
    }

    fn out(&self, v: usize) -> &[u32] {
        &self.adj[self.start[v]..self.start[v + 1]]
    }
}

/// Strongly connected components (Tarjan, without recursion), each sorted. A component comes
/// after every component that it reaches.
fn sccs(g: &Csr) -> Vec<Vec<u32>> {
    const UNSET: u32 = u32::MAX;
    let n = g.len();
    let mut index = vec![UNSET; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    let mut counter = 0u32;
    let mut comps = Vec::new();
    for root in 0..n {
        if index[root] != UNSET {
            continue;
        }
        index[root] = counter;
        low[root] = counter;
        counter += 1;
        stack.push(index_u32(root));
        on_stack[root] = true;
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&(v, e)) = call.last() {
            if let Some(&w) = g.out(v).get(e) {
                if let Some(top) = call.last_mut() {
                    top.1 += 1;
                }
                let w = w as usize;
                if index[w] == UNSET {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(index_u32(w));
                    on_stack[w] = true;
                    call.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if low[v] == index[v] {
                    let mut comp = Vec::new();
                    while let Some(x) = stack.pop() {
                        on_stack[x as usize] = false;
                        comp.push(x);
                        if x as usize == v {
                            break;
                        }
                    }
                    comp.sort_unstable();
                    comps.push(comp);
                }
                if let Some(&(p, _)) = call.last() {
                    low[p] = low[p].min(low[v]);
                }
            }
        }
    }
    comps
}

/// The components that hold a cycle: more than one node, or a node that reads itself.
fn cyclic(g: &Csr) -> Vec<Vec<u32>> {
    sccs(g)
        .into_iter()
        .filter(|c| c.len() > 1 || g.out(c[0] as usize).contains(&c[0]))
        .collect()
}

/// The edges of the word graph of a module (see [`word_graph`]) and its number of nodes.
fn word_edges(module: &Module, insts: bool) -> (usize, Vec<(u32, u32)>) {
    let ns = module.sigs.len();
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for n in &module.nodes {
        edges.extend(n.args.iter().map(|a| (a.0, n.out.0)));
        if let Op::Tristate { en, d } = n.op {
            edges.push((en.0, n.out.0));
            edges.push((d.0, n.out.0));
        }
    }
    for g in &module.clock_gates {
        edges.push((g.clk.0, g.gclk.0));
    }
    if insts {
        for (k, inst) in module.insts.iter().enumerate() {
            let hub = index_u32(ns + k);
            for c in &inst.conns {
                match c.dir {
                    Dir::In => edges.push((c.sig.0, hub)),
                    Dir::Out => edges.push((hub, c.sig.0)),
                }
            }
        }
    }
    (ns + if insts { module.insts.len() } else { 0 }, edges)
}

/// The word graph of a module: one node per signal, and with `insts` one node per instance
/// after the signals, which every input of the instance feeds and which feeds every output.
/// Registers, latches and the enables of a clock gate have no edges: they cut every path.
fn word_graph(module: &Module, insts: bool) -> Csr {
    let (n, edges) = word_edges(module, insts);
    Csr::new(n, &edges)
}

/// The nodes of `g` that can be reached from `from`.
fn marked(g: &Csr, from: &[u32]) -> Vec<bool> {
    let mut seen = vec![false; g.len()];
    let mut stack: Vec<u32> = Vec::new();
    for &s in from {
        if !seen[s as usize] {
            seen[s as usize] = true;
            stack.push(s);
        }
    }
    while let Some(v) = stack.pop() {
        for &w in g.out(v as usize) {
            if !seen[w as usize] {
                seen[w as usize] = true;
                stack.push(w);
            }
        }
    }
    seen
}

/// The signals and instances of a module on a combinational path from an input port to an
/// output port: reached forward from the inputs and backward from the outputs on the word
/// graph. Only these can matter to a caller, so a summary is built over them alone.
struct Cone {
    sigs: Vec<bool>,
    insts: Vec<bool>,
}

/// The cone of a module, in two linear passes.
fn cone(module: &Module) -> Cone {
    let ns = module.sigs.len();
    let (n, edges) = word_edges(module, true);
    let forward = Csr::new(n, &edges);
    let reversed: Vec<(u32, u32)> = edges.iter().map(|&(a, b)| (b, a)).collect();
    let backward = Csr::new(n, &reversed);
    let port_sigs = |dir: Dir| -> Vec<u32> {
        module
            .ports
            .iter()
            .filter(|p| p.dir == dir)
            .map(|p| p.sig.0)
            .collect()
    };
    let from_inputs = marked(&forward, &port_sigs(Dir::In));
    let to_outputs = marked(&backward, &port_sigs(Dir::Out));
    let on = |i: usize| from_inputs[i] && to_outputs[i];
    Cone {
        sigs: (0..ns).map(on).collect(),
        insts: (0..module.insts.len()).map(|k| on(ns + k)).collect(),
    }
}

/// A cycle of the word graph that passes instances.
struct Through {
    /// The signals of the cycle, sorted.
    sigs: Vec<u32>,
    /// The instances of the cycle, by position.
    insts: Vec<u32>,
}

/// The cycles of the word graph of a module, found once and used twice.
struct LoopPlan {
    /// The cycles of the word graph, instances included, by their signals.
    through: Vec<Through>,
}

fn plan_loops(module: &Module) -> LoopPlan {
    let ns = module.sigs.len();
    // Every cycle of words is decided at bit level: a word that is built from parts of itself
    // (a struct whose field reads another field, a tree of bits in one vector) is a cycle of
    // words but not of bits.
    let mut through: Vec<Through> = cyclic(&word_graph(module, true))
        .into_iter()
        .map(|comp| Through {
            sigs: comp
                .iter()
                .copied()
                .filter(|&s| (s as usize) < ns)
                .collect(),
            insts: comp
                .iter()
                .filter(|&&s| (s as usize) >= ns)
                .map(|&s| s - index_u32(ns))
                .collect(),
        })
        .collect();
    through.sort_by(|a, b| a.sigs.cmp(&b.sigs));
    LoopPlan { through }
}

/// What a module passes from its inputs to its outputs bit by bit: classes of input bits that
/// reach the same output bits. An input bit of a class reaches exactly the output bits of the
/// class. Bits are (position of the port, bit).
enum Summary {
    /// Not built: no loop check needs it.
    Missing,
    /// A bound was passed; the text says which. An instance of the module reads every input in
    /// every output.
    Overflow(String),
    /// The classes, and why they are approximate when the module holds an instance with no
    /// exact summary (they only have more edges than the exact ones).
    Classes(Vec<Class>, Option<String>),
}

struct Class {
    ins: Vec<(u32, u32)>,
    outs: Vec<(u32, u32)>,
}

/// Where a bit comes from through wiring and choices of one value (see [`Origins`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origin {
    /// A constant 0 or 1.
    Const(bool),
    /// A bit of a signal.
    Bit(SigId, u32),
}

/// Follows a bit through nodes that pass it on: wiring (concatenation, replication, slice and
/// extension) and a choice whose arms all have one origin for the bit. IEEE 1800-2023 11.4.11 merges
/// the arms bit by bit under an x condition, and Table 11-20 gives a 0 for two 0, a 1 for two 1 and
/// an x for every other pair, so a bit merged with itself is itself, x included. A z of a constant is
/// an x in the model, and a net with a three-state driver may not be the data of a choice (`EQV0311`).
///
/// Cost: one entry for each bit of a choice that is reached, and its wiring once for each reader.
struct Origins<'a> {
    module: &'a Module,
    /// The node that drives a signal, filled on the first use.
    def: Vec<u32>,
    /// The origin of the bits of choices; a bit that is not decided yet is its own origin.
    memo: HashMap<(SigId, u32), Origin>,
}

/// The values that a choice chooses between: the data of a conditional, the values and the default
/// of a select. Empty for every other op.
fn arms_of(n: &Node) -> Vec<SigId> {
    match n.op {
        Op::Mux { .. } if n.args.len() == 3 => n.args[1..].to_vec(),
        Op::Select { .. } if n.args.len() >= 4 && n.args.len().is_multiple_of(2) => {
            let values = n.args[..n.args.len() - 1].iter().skip(2).step_by(2);
            values.chain(n.args.last()).copied().collect()
        }
        _ => Vec::new(),
    }
}

impl<'a> Origins<'a> {
    fn new(module: &'a Module) -> Origins<'a> {
        Origins {
            module,
            def: Vec::new(),
            memo: HashMap::new(),
        }
    }

    fn width(&self, s: SigId) -> u32 {
        self.module.sigs[s.index()].width
    }

    fn driver(&mut self, s: SigId) -> Option<&'a Node> {
        if self.def.is_empty() {
            self.def = vec![NONE; self.module.sigs.len()];
            for (i, n) in self.module.nodes.iter().enumerate() {
                self.def[n.out.index()] = index_u32(i);
            }
        }
        self.module.nodes.get(self.def[s.index()] as usize)
    }

    /// The bit that bit `at` of `sig` is a copy of by one node of wiring.
    fn before(&mut self, sig: SigId, at: u32) -> Option<(SigId, u32)> {
        let node = self.driver(sig)?;
        let first = *node.args.first()?;
        match node.op {
            Op::Concat => {
                let mut pos = at;
                for part in node.args.iter().rev() {
                    let width = self.width(*part);
                    if pos < width {
                        return Some((*part, pos));
                    }
                    pos -= width;
                }
                None
            }
            Op::Repl(_) => Some((first, at % self.width(first).max(1))),
            Op::Slice { lo, .. } => Some((first, at.checked_add(lo)?)),
            Op::Ext { signed, .. } if at >= self.width(first) => {
                signed.then(|| (first, self.width(first).saturating_sub(1)))
            }
            Op::Ext { .. } => Some((first, at)),
            _ => None,
        }
        .filter(|(from, bit)| *bit < self.width(*from))
    }

    /// Follows wiring only. Wiring in a ring stops at a bit of the ring.
    fn wired(&mut self, s: SigId, j: u32) -> Origin {
        let mut at = (s, j);
        // Brent: `mark` moves to the current bit after 1, 2, 4, ... steps.
        let (mut mark, mut steps, mut limit) = (at, 0u32, 1u32);
        while let Some(next) = self.before(at.0, at.1) {
            at = next;
            if at == mark {
                break;
            }
            steps += 1;
            if steps == limit {
                (mark, steps, limit) = (at, 0, limit.saturating_mul(2));
            }
        }
        if let Some(n) = self.driver(at.0) {
            match (&n.op, n.args.first()) {
                (Op::Const(b), _) => match b.bits().get(at.1 as usize) {
                    Some(Bit4::Zero) => return Origin::Const(false),
                    Some(Bit4::One) => return Origin::Const(true),
                    _ => {}
                },
                // The bits above a zero extension.
                (Op::Ext { signed: false, .. }, Some(a)) if at.1 >= self.width(*a) => {
                    return Origin::Const(false);
                }
                _ => {}
            }
        }
        Origin::Bit(at.0, at.1)
    }

    /// The origin of a bit. A choice on the path that is not decided yet is taken as an origin of its
    /// own: that is true of it, and a path that leads back to it is a loop of data, whose edges stay.
    fn of(&mut self, s: SigId, j: u32) -> Origin {
        let first = self.wired(s, j);
        let mut path: Vec<Frame> = Vec::new();
        self.enter(first, &mut path);
        while let Some(top) = path.last_mut() {
            let key = (top.sig, top.bit);
            let Some(&arm) = top.arms.get(top.next) else {
                if let Some(o) = top.one {
                    self.memo.insert(key, o);
                }
                path.pop();
                continue;
            };
            let below = self.wired(arm, key.1);
            if self.enter(below, &mut path) {
                continue;
            }
            let o = self.settled(below);
            if let Some(top) = path.last_mut() {
                if top.one.is_some_and(|x| x != o) {
                    path.pop();
                } else {
                    top.one = Some(o);
                    top.next += 1;
                }
            }
        }
        self.settled(first)
    }

    fn settled(&self, o: Origin) -> Origin {
        match o {
            Origin::Bit(s, j) => self.memo.get(&(s, j)).copied().unwrap_or(o),
            Origin::Const(_) => o,
        }
    }

    /// Puts a choice that has not been seen on the path.
    fn enter(&mut self, o: Origin, path: &mut Vec<Frame>) -> bool {
        let Origin::Bit(sig, bit) = o else {
            return false;
        };
        if self.memo.contains_key(&(sig, bit)) {
            return false;
        }
        let Some(n) = self.driver(sig) else {
            return false;
        };
        let arms = arms_of(n);
        if arms.is_empty() || arms.iter().any(|a| self.width(*a) != self.width(sig)) {
            return false;
        }
        self.memo.insert((sig, bit), o);
        path.push(Frame {
            sig,
            bit,
            arms,
            next: 0,
            one: None,
        });
        true
    }
}

/// A bit of a choice whose arms [`Origins::of`] follows.
struct Frame {
    sig: SigId,
    bit: u32,
    arms: Vec<SigId>,
    next: usize,
    /// The origin of the arms before `next`.
    one: Option<Origin>,
}

/// The bit graph of the signals of a module that a scope marks.
struct Bits<'a> {
    module: &'a Module,
    /// The node of bit 0 of each signal, or `NONE` outside the scope.
    base: Vec<u32>,
    /// The nodes that stand for signal bits come first.
    bit_nodes: u32,
    nodes: u32,
    limit: u64,
    edge_limit: u64,
    over: bool,
    /// Why `over` is set.
    why: Option<String>,
    edges: Vec<(u32, u32)>,
    /// The hubs that stand for an instance with no exact summary, and why.
    approx: BTreeMap<u32, String>,
    /// The value of a signal that a two-valued constant drives, for the amount of a shift.
    consts: Vec<Option<u64>>,
    /// Arithmetic reads every operand bit in every result bit (the x rail of the blaster does:
    /// one x bit makes the whole result x), for the encoder's plan; the loop check keeps the
    /// carry chain of the value rail.
    x_rail: bool,
    /// The origins of bits, for the choices of one value.
    origins: Origins<'a>,
    rules: Rules,
}

impl<'a> Bits<'a> {
    fn new(module: &'a Module, scope: &[bool], setup: Setup) -> Bits<'a> {
        let limits = setup.limits;
        let limit = limits.nodes;
        let mut base = vec![NONE; module.sigs.len()];
        let mut total = 0u64;
        for (i, s) in module.sigs.iter().enumerate() {
            if scope[i] {
                base[i] = u32::try_from(total.min(u64::from(NONE) - 1)).unwrap_or(NONE - 1);
                total += u64::from(s.width);
            }
        }
        let over = total > limit;
        let nodes = if over {
            0
        } else {
            u32::try_from(total).unwrap_or(0)
        };
        let mut consts = vec![None; module.sigs.len()];
        for n in &module.nodes {
            if let Op::Const(b) = &n.op
                && b.is_two_valued()
            {
                let mut v = 0u64;
                for (k, bit) in b.bits().iter().enumerate() {
                    if *bit == Bit4::One {
                        v = if k < 64 { v | 1 << k } else { u64::MAX };
                    }
                }
                consts[n.out.index()] = Some(v);
            }
        }
        Bits {
            module,
            base,
            bit_nodes: nodes,
            nodes,
            limit,
            edge_limit: limits.edges,
            over,
            why: over.then(|| format!("a bit graph of more than {limit} nodes")),
            edges: Vec::new(),
            approx: BTreeMap::new(),
            consts,
            x_rail: false,
            origins: Origins::new(module),
            rules: setup.rules,
        }
    }

    fn width(&self, s: SigId) -> u32 {
        self.module.sigs[s.index()].width
    }

    /// The nodes of the bits of a signal, empty outside the scope.
    fn span(&self, s: SigId) -> std::ops::Range<u32> {
        match self.base[s.index()] {
            NONE => 0..0,
            b => b..b + self.width(s),
        }
    }

    fn bit(&self, s: SigId, j: u32) -> Option<u32> {
        (j < self.width(s))
            .then(|| self.base[s.index()])
            .filter(|b| *b != NONE)
            .map(|b| b + j)
    }

    fn aux(&mut self) -> u32 {
        if u64::from(self.nodes) >= self.limit {
            self.set_over(format!("a bit graph of more than {} nodes", self.limit));
            return 0;
        }
        self.nodes += 1;
        self.nodes - 1
    }

    fn edge(&mut self, from: Option<u32>, to: Option<u32>) {
        if let (Some(a), Some(b)) = (from, to) {
            self.push(a, b);
        }
    }

    fn set_over(&mut self, why: String) {
        if !self.over {
            self.over = true;
            self.why = Some(why);
        }
    }

    /// Adds an edge, or stops the graph at the edge bound.
    fn push(&mut self, a: u32, b: u32) {
        if self.over {
            return;
        }
        if self.edges.len() as u64 >= self.edge_limit {
            self.set_over(format!(
                "a bit graph of more than {} edges",
                self.edge_limit
            ));
            return;
        }
        self.edges.push((a, b));
    }

    /// Every bit of `srcs` feeds every bit of `out`.
    fn all_to(&mut self, srcs: &[SigId], out: SigId) {
        let from: Vec<u32> = srcs.iter().flat_map(|s| self.span(*s)).collect();
        let to: Vec<u32> = self.span(out).collect();
        self.fan(&from, &to);
    }

    /// Every node of `from` feeds every node of `to`.
    fn fan(&mut self, from: &[u32], to: &[u32]) {
        let n = from.len();
        let m = to.len();
        if n == 0 || m == 0 {
            return;
        }
        if n == 1 || m == 1 {
            for &a in from {
                for &b in to {
                    self.push(a, b);
                }
            }
        } else {
            let hub = self.aux();
            if self.over {
                return;
            }
            for &a in from {
                self.push(a, hub);
            }
            for &b in to {
                self.push(hub, b);
            }
        }
    }

    /// Result bit `j` reads bit `j` of every operand, or every bit of all of them when a width
    /// differs from the result.
    fn same(&mut self, args: &[SigId], out: SigId) {
        let w = self.width(out);
        if args.iter().any(|a| self.width(*a) != w) {
            self.all_to(args, out);
            return;
        }
        for a in args {
            for j in 0..w {
                self.edge(self.bit(*a, j), self.bit(out, j));
            }
        }
    }

    /// `And` and `Or`: when an operand is a two-valued constant of the width of the result
    /// whose bits are all 0 (`And`) or all 1 (`Or`), the result is that constant whatever the
    /// other operands are (x included) and reads nothing. This is the rule of `decide_by_constants`
    /// in `seq`, which the encoder applies; the two must agree, or a design passes here and
    /// cannot be ordered there.
    fn dominated(&mut self, op: &Op, args: &[SigId], out: SigId) {
        let w = self.width(out);
        if w <= 64 && args.iter().all(|a| self.width(*a) == w) {
            let ones = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
            let control = if matches!(op, Op::Or) { ones } else { 0 };
            if args.iter().any(|a| self.consts[a.index()] == Some(control)) {
                return;
            }
        }
        self.same(args, out);
    }

    /// Result bit `j` reads bits 0 to `j` of every operand.
    fn prefix(&mut self, args: &[SigId], out: SigId) {
        let w = self.width(out);
        if args.iter().any(|a| self.width(*a) != w) {
            self.all_to(args, out);
            return;
        }
        let mut prev: Option<u32> = None;
        for j in 0..w {
            let p = self.aux();
            if self.over {
                return;
            }
            for a in args {
                self.edge(self.bit(*a, j), Some(p));
            }
            self.edge(prev, Some(p));
            self.edge(Some(p), self.bit(out, j));
            prev = Some(p);
        }
    }

    fn shift(&mut self, op: &Op, args: &[SigId], out: SigId) {
        let (v, amt) = (args[0], args[1]);
        let w = self.width(out);
        if self.width(v) != w {
            self.all_to(args, out);
            return;
        }
        if let Some(k) = self.consts[amt.index()] {
            for j in 0..w {
                let jj = u64::from(j);
                let src = match op {
                    Op::Shl => jj.checked_sub(k),
                    Op::Shr => jj.checked_add(k).filter(|s| *s < u64::from(w)),
                    _ => Some(jj.saturating_add(k).min(u64::from(w) - 1)),
                };
                if let Some(s) = src.and_then(|s| u32::try_from(s).ok()) {
                    self.edge(self.bit(v, s), self.bit(out, j));
                }
            }
            return;
        }
        let from: Vec<u32> = self.span(amt).collect();
        let to: Vec<u32> = self.span(out).collect();
        self.fan(&from, &to);
        let order: Vec<u32> = if matches!(op, Op::Shl) {
            (0..w).collect()
        } else {
            (0..w).rev().collect()
        };
        let mut prev: Option<u32> = None;
        for j in order {
            let p = self.aux();
            if self.over {
                return;
            }
            self.edge(self.bit(v, j), Some(p));
            self.edge(prev, Some(p));
            self.edge(Some(p), self.bit(out, j));
            prev = Some(p);
        }
    }

    /// A conditional or a select: result bit `j` reads bit `j` of every value, and all of `control`
    /// unless the values have one origin for the bit. The edges to the values stay in any case, so what
    /// is left out is only a read that does not decide the bit (see [`Origins`]).
    fn choice(&mut self, control: &[SigId], values: &[SigId], out: SigId) {
        self.same(values, out);
        let w = self.width(out);
        let from: Vec<u32> = control.iter().flat_map(|s| self.span(*s)).collect();
        let Some(base) = self.bit(out, 0).filter(|_| !from.is_empty()) else {
            return;
        };
        let to: Vec<u32> = if values.iter().any(|a| self.width(*a) != w) {
            (base..base + w).collect()
        } else {
            (0..w)
                .filter(|j| !self.one_origin(values, *j))
                .map(|j| base + j)
                .collect()
        };
        self.fan(&from, &to);
    }

    /// Whether bit `j` of all `values` comes from one place.
    fn one_origin(&mut self, values: &[SigId], j: u32) -> bool {
        if control_ignored(self.rules) {
            return true;
        }
        let mut all = values.iter().map(|v| self.origins.of(*v, j));
        let first = all.next();
        all.all(|o| Some(o) == first)
    }

    fn node(&mut self, n: &Node) {
        let out = n.out;
        let w = self.width(out);
        let args = &n.args;
        let total: u64 = args.iter().map(|a| u64::from(self.width(*a))).sum();
        match &n.op {
            Op::Const(_) | Op::Free | Op::Undriven => {}
            Op::And | Op::Or => self.dominated(&n.op, args, out),
            Op::Not | Op::TwoState | Op::Xor | Op::Xnor | Op::Resolve => self.same(args, out),
            Op::Add | Op::Sub | Op::Mul | Op::Neg if self.x_rail => self.all_to(args, out),
            Op::Add | Op::Sub | Op::Mul | Op::Neg => self.prefix(args, out),
            Op::Shl | Op::Shr | Op::AShr if args.len() == 2 => self.shift(&n.op, args, out),
            Op::Concat if total == u64::from(w) => {
                let mut pos = 0u32;
                for a in args.iter().rev() {
                    for b in 0..self.width(*a) {
                        self.edge(self.bit(*a, b), self.bit(out, pos + b));
                    }
                    pos += self.width(*a);
                }
            }
            Op::Repl(k) if args.len() == 1 && total * u64::from(*k) == u64::from(w) => {
                let a = args[0];
                for j in 0..w {
                    self.edge(self.bit(a, j % self.width(a)), self.bit(out, j));
                }
            }
            Op::Slice { lo, width }
                if args.len() == 1
                    && *width == w
                    && u64::from(*lo) + u64::from(*width) <= total =>
            {
                for j in 0..w {
                    self.edge(self.bit(args[0], lo + j), self.bit(out, j));
                }
            }
            Op::Ext { signed, width }
                if args.len() == 1 && *width == w && self.width(args[0]) <= w =>
            {
                let a = args[0];
                let wa = self.width(a);
                for j in 0..w {
                    if j < wa {
                        self.edge(self.bit(a, j), self.bit(out, j));
                    } else if *signed {
                        self.edge(self.bit(a, wa - 1), self.bit(out, j));
                    }
                }
            }
            Op::Mux { .. } if args.len() == 3 => {
                self.choice(&args[..1], &args[1..], out);
            }
            Op::Select { .. } if args.len() >= 4 && args.len().is_multiple_of(2) => {
                let last = args.len() - 1;
                let mut control = vec![args[0]];
                let mut values = vec![args[last]];
                for k in (1..last).step_by(2) {
                    control.push(args[k]);
                    values.push(args[k + 1]);
                }
                self.choice(&control, &values, out);
            }
            Op::Tristate { en, d } => {
                self.all_to(&[*en], out);
                self.same(&[*d], out);
            }
            _ => self.all_to(args, out),
        }
    }

    fn instance(&mut self, m: &Model, inst: &Inst, summaries: &[Summary]) {
        match &inst.target {
            InstTarget::Cell(cell) => {
                for o in inst.conns.iter().filter(|c| c.dir == Dir::Out) {
                    // A list that names an input the instance does not bind is not trusted:
                    // the names may not match, so the output reads every input.
                    let listed = cell.deps.as_ref().and_then(|d| d.get(&o.port)).filter(|l| {
                        l.iter().all(|name| {
                            inst.conns
                                .iter()
                                .any(|c| c.dir == Dir::In && c.port == *name)
                        })
                    });
                    let srcs: Vec<SigId> = inst
                        .conns
                        .iter()
                        .filter(|c| c.dir == Dir::In && listed.is_none_or(|l| l.contains(&c.port)))
                        .map(|c| c.sig)
                        .collect();
                    self.all_to(&srcs, o.sig);
                }
            }
            InstTarget::Module(id) => {
                let callee = &m.modules[id.index()];
                let (classes, approx): (&[Class], Option<String>) = match &summaries[id.index()] {
                    Summary::Classes(classes, approx) => (classes.as_slice(), approx.clone()),
                    Summary::Overflow(why) => return self.approximate(inst, why),
                    Summary::Missing => {
                        let why = format!("module `{}` has no summary", callee.name);
                        return self.approximate(inst, &why);
                    }
                };
                let index: BTreeMap<String, usize> = callee
                    .ports
                    .iter()
                    .enumerate()
                    .map(|(k, p)| (p.name.to_string(), k))
                    .collect();
                let mut conn_of: Vec<Option<&crate::ir::Conn>> = vec![None; callee.ports.len()];
                for c in &inst.conns {
                    if let Some(&k) = index.get(&c.port)
                        && callee.ports[k].dir == c.dir
                        && conn_of[k].is_none()
                    {
                        conn_of[k] = Some(c);
                    }
                }
                for class in classes {
                    let ends = |s: &Bits<'_>, bits: &[(u32, u32)]| -> Vec<u32> {
                        bits.iter()
                            .filter_map(|&(p, b)| conn_of[p as usize].and_then(|c| s.bit(c.sig, b)))
                            .collect()
                    };
                    let ins = ends(self, &class.ins);
                    let outs = ends(self, &class.outs);
                    if ins.is_empty() || outs.is_empty() {
                        continue;
                    }
                    if approx.is_none() && (ins.len() == 1 || outs.len() == 1) {
                        for &a in &ins {
                            for &b in &outs {
                                self.push(a, b);
                            }
                        }
                    } else {
                        let hub = self.aux();
                        if self.over {
                            return;
                        }
                        if let Some(why) = &approx {
                            self.approx.insert(hub, why.clone());
                        }
                        for &a in &ins {
                            self.push(a, hub);
                        }
                        for &b in &outs {
                            self.push(hub, b);
                        }
                    }
                }
            }
        }
    }

    /// An instance with no exact summary: every output bit reads every input bit through a hub
    /// that is marked approximate. The edges only add to the exact ones, so a graph without a
    /// cycle through the hub has no cycle in the exact graph either.
    fn approximate(&mut self, inst: &Inst, why: &str) {
        let from: Vec<u32> = inst
            .conns
            .iter()
            .filter(|c| c.dir == Dir::In)
            .flat_map(|c| self.span(c.sig))
            .collect();
        let to: Vec<u32> = inst
            .conns
            .iter()
            .filter(|c| c.dir == Dir::Out)
            .flat_map(|c| self.span(c.sig))
            .collect();
        if from.is_empty() || to.is_empty() {
            return;
        }
        let hub = self.aux();
        if self.over {
            return;
        }
        self.approx.insert(hub, why.to_owned());
        for a in from {
            self.push(a, hub);
        }
        for b in to {
            self.push(hub, b);
        }
    }
}

/// The bit graph of the signals of `module` in `scope`, with the instances in `insts` expanded,
/// or why a bound stopped it.
fn build_bits<'a>(
    m: &Model,
    module: &'a Module,
    scope: &[bool],
    insts: &[bool],
    summaries: &[Summary],
    setup: Setup,
    work: &mut Work,
) -> Result<Bits<'a>, String> {
    let mut b = Bits::new(module, scope, setup);
    for n in &module.nodes {
        if b.over {
            break;
        }
        if scope[n.out.index()] {
            b.node(n);
        }
    }
    for g in &module.clock_gates {
        if !b.over && scope[g.gclk.index()] {
            b.all_to(&[g.clk], g.gclk);
        }
    }
    for (k, inst) in module.insts.iter().enumerate() {
        if b.over {
            break;
        }
        if insts[k] {
            b.instance(m, inst, summaries);
        }
    }
    if b.over {
        return Err(b.why.take().unwrap_or_default());
    }
    work.bit_nodes += u64::from(b.nodes);
    work.bit_edges += b.edges.len() as u64;
    Ok(b)
}

/// The bound of the output bits of all copies that one encoder call makes.
const UNROLL_BITS: u64 = 1 << 22;

/// A cycle of words of a flat design that holds no cycle of bits, and the number of copies of
/// its nodes that order it (see [`unroll_plan`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unroll {
    /// The nodes of the strongly connected component of the word graph, ascending.
    pub nodes: Vec<usize>,
    /// The copies: copy `c` of a node reads copy `c` of the nodes before it and copy `c - 1`
    /// of the nodes from itself on. The last copy is the node itself.
    pub passes: u32,
}

/// Orders the cycles of words among the nodes of `stuck` (the nodes a word-level pass cannot
/// order, ascending) by their bit graph, for the encoder.
///
/// A component of the word graph is walked in node order, a copy at a time: a node reads the
/// current copy of a node before it and the copy before of a node from itself on (the copy
/// before the first is a placeholder). A bit is right in copy `1 + d`, where `d` is the most
/// edges from a node to an earlier or the same node on a path of the bit graph to the bit.
/// So the copies needed are two more than the longest such path in the bit graph of the
/// component (one for the bits, one for the checks of the blaster on the copy before the
/// last). The rules are those of the loop check (hubs of shifts included, so the count is an
/// upper bound), except that arithmetic reads every operand bit in every result bit: the x
/// rail of the blaster does, and a cycle through it is a loop here. A cycle that passes a
/// three-state net is not planned (the placeholder has no drive).
///
/// The bit graph holds the outputs of the nodes of the components only: the cost is one
/// vector of the signals once and work in the size of the components.
///
/// # Errors
///
/// The reason, when the bit graph has a loop (no number of copies orders it) or passes the
/// bound of nodes or edges.
#[allow(
    clippy::too_many_lines,
    reason = "one pass: word graph, bit graph, longest path, copies"
)]
pub(crate) fn unroll_plan(
    module: &Module,
    stuck: &[usize],
    rules: Rules,
) -> Result<Vec<Unroll>, String> {
    let local: HashMap<SigId, u32> = stuck
        .iter()
        .enumerate()
        .map(|(k, i)| (module.nodes[*i].out, index_u32(k)))
        .collect();
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for (k, &i) in stuck.iter().enumerate() {
        let n = &module.nodes[i];
        let mut reads = n.args.clone();
        if let Op::Tristate { en, d } = n.op {
            reads.push(en);
            reads.push(d);
        }
        for s in reads {
            if let Some(&j) = local.get(&s) {
                edges.push((j, index_u32(k)));
            }
        }
    }
    let regions: Vec<Vec<usize>> = cyclic(&Csr::new(stuck.len(), &edges))
        .into_iter()
        .map(|c| c.iter().map(|k| stuck[*k as usize]).collect())
        .collect();
    if regions.is_empty() {
        return Ok(Vec::new());
    }
    if regions.iter().flatten().any(|i| {
        matches!(
            module.nodes[*i].op,
            Op::Tristate { .. } | Op::Resolve | Op::Undriven
        )
    }) {
        return Err("a three-state net in a cycle".to_owned());
    }
    let setup = Setup {
        limits: Limits::default(),
        rules,
    };
    let mut scope = vec![false; module.sigs.len()];
    for &i in regions.iter().flatten() {
        scope[module.nodes[i].out.index()] = true;
    }
    let mut b = Bits::new(module, &scope, setup);
    b.x_rail = true;
    // The edges each node adds, as a range of `b.edges`.
    let mut ranges: Vec<(usize, usize, usize)> = Vec::new();
    for &i in regions.iter().flatten() {
        let start = b.edges.len();
        if !b.over {
            b.node(&module.nodes[i]);
        }
        ranges.push((i, start, b.edges.len()));
    }
    if b.over {
        return Err(b.why.take().unwrap_or_default());
    }
    let mut owner = vec![usize::MAX; b.bit_nodes as usize];
    for &i in regions.iter().flatten() {
        for v in b.span(module.nodes[i].out) {
            owner[v as usize] = i;
        }
    }
    // An edge from a bit of a node from the reader on weighs 1, from an earlier node 0; the
    // hubs of a node are the node's own.
    let mut weighted: Vec<(u32, u32, u32)> = Vec::with_capacity(b.edges.len());
    for &(p, start, end) in &ranges {
        for &(a, c) in &b.edges[start..end] {
            let w = u32::from(owner.get(a as usize).is_some_and(|q| *q >= p));
            weighted.push((a, c, w));
        }
    }
    weighted.sort_unstable_by_key(|e| e.0);
    let n = b.nodes as usize;
    let mut first = vec![0usize; n + 1];
    let mut indeg = vec![0u32; n];
    for &(a, c, _) in &weighted {
        first[a as usize + 1] += 1;
        indeg[c as usize] += 1;
    }
    for v in 0..n {
        first[v + 1] += first[v];
    }
    let mut dist = vec![0u32; n];
    let mut queue: Vec<u32> = (0..n).filter(|v| indeg[*v] == 0).map(index_u32).collect();
    let mut done = 0usize;
    while let Some(v) = queue.pop() {
        done += 1;
        let v = v as usize;
        for &(_, c, w) in &weighted[first[v]..first[v + 1]] {
            let c = c as usize;
            dist[c] = dist[c].max(dist[v] + w);
            indeg[c] -= 1;
            if indeg[c] == 0 {
                queue.push(index_u32(c));
            }
        }
    }
    if done != n {
        let plain: Vec<(u32, u32)> = weighted.iter().map(|e| (e.0, e.1)).collect();
        let cycle = cyclic(&Csr::new(n, &plain))
            .into_iter()
            .next()
            .unwrap_or_default();
        let names: Vec<String> = cycle
            .iter()
            .filter(|v| (**v as usize) < owner.len())
            .take(6)
            .map(|v| {
                let out = module.nodes[owner[*v as usize]].out;
                format!("sig {}[{}]", out.0, *v - b.base[out.index()])
            })
            .collect();
        return Err(format!(
            "combinational loop through bits {}",
            names.join(", ")
        ));
    }
    let mut plan = Vec::with_capacity(regions.len());
    let mut copies = 0u64;
    for nodes in regions {
        let deepest = nodes
            .iter()
            .flat_map(|i| b.span(module.nodes[*i].out))
            .map(|v| dist[v as usize])
            .max()
            .unwrap_or(0);
        // One more than the bits need: the original node reads the copy before the last, and
        // the checks of the blaster (z, labels) look at bits the bit graph has no edge to.
        let passes = deepest + 2;
        let bits: u64 = nodes
            .iter()
            .map(|i| u64::from(module.sigs[module.nodes[*i].out.index()].width))
            .sum();
        copies += u64::from(passes) * bits;
        if copies > UNROLL_BITS {
            return Err(format!(
                "the cycles need {copies} bits of copies, more than the {UNROLL_BITS} allowed"
            ));
        }
        plan.push(Unroll { nodes, passes });
    }
    Ok(plan)
}

/// The words counted for each live set besides its elements: the entry, its hash, its count
/// and its holders.
const SET_OVERHEAD: u64 = 4;

/// A set of output bits (positions in the numbering of the outputs of a module): a sorted list
/// while small, a bit set once the bit set is the smaller form. Equal sets have equal forms.
#[derive(PartialEq, Eq)]
enum Set {
    Sparse(Vec<u32>),
    Dense(Vec<u64>),
}

/// The members of a bit set, ascending.
fn bit_elems(bits: &[u64]) -> impl Iterator<Item = u32> + '_ {
    bits.iter().enumerate().flat_map(|(i, w)| {
        let mut w = *w;
        std::iter::from_fn(move || {
            (w != 0).then(|| {
                let t = w.trailing_zeros() as usize;
                w &= w - 1;
                index_u32(i * 64 + t)
            })
        })
    })
}

fn hash_elems(elems: impl Iterator<Item = u32>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for e in elems {
        hash = (hash ^ u64::from(e)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

impl Set {
    /// The size in words of 8 bytes, two list entries to a word, with the overhead of an entry.
    fn words(&self) -> u64 {
        SET_OVERHEAD
            + match self {
                Set::Sparse(v) => (v.len() as u64).div_ceil(2),
                Set::Dense(w) => w.len() as u64,
            }
    }

    fn push_into(&self, out: &mut Vec<u32>) {
        match self {
            Set::Sparse(v) => out.extend_from_slice(v),
            Set::Dense(w) => out.extend(bit_elems(w)),
        }
    }

    fn matches(&self, elems: &[u32]) -> bool {
        match self {
            Set::Sparse(v) => v == elems,
            Set::Dense(w) => {
                let n: usize = w.iter().map(|x| x.count_ones() as usize).sum();
                n == elems.len()
                    && elems
                        .iter()
                        .all(|e| w[*e as usize / 64] >> (*e % 64) & 1 == 1)
            }
        }
    }

    fn matches_bits(&self, bits: &[u64], count: usize) -> bool {
        match self {
            Set::Dense(w) => w == bits,
            Set::Sparse(v) => {
                v.len() == count
                    && v.iter()
                        .all(|e| bits[*e as usize / 64] >> (*e % 64) & 1 == 1)
            }
        }
    }

    fn or_into(&self, dense: &mut [u64]) {
        match self {
            Set::Sparse(v) => {
                for e in v {
                    dense[*e as usize / 64] |= 1 << (*e % 64);
                }
            }
            Set::Dense(w) => {
                for (x, y) in dense.iter_mut().zip(w) {
                    *x |= *y;
                }
            }
        }
    }
}

struct SetEntry {
    set: Set,
    count: usize,
    refs: u32,
    hash: u64,
}

/// The distinct live sets of one summary, counted in words. A set is stored once however many
/// nodes reach it (interned by a hash of its elements and compared by content), and it is
/// dropped when its last holder lets go; its slot is then reused.
struct SetTable {
    /// The set with id `k + 1` (id 0 is the empty set).
    entries: Vec<Option<SetEntry>>,
    free: Vec<u32>,
    by_hash: BTreeMap<u64, Vec<u32>>,
    /// The words of all live sets, with the overhead of each.
    live: u64,
    /// The words of a bit set over all output bits.
    dense_words: usize,
}

impl SetTable {
    fn new(out_bits: usize) -> SetTable {
        SetTable {
            entries: Vec::new(),
            free: Vec::new(),
            by_hash: BTreeMap::new(),
            live: 0,
            dense_words: out_bits.div_ceil(64),
        }
    }

    fn entry(&self, id: u32) -> Option<&SetEntry> {
        self.entries.get(id as usize - 1).and_then(Option::as_ref)
    }

    /// The words of a new set of `count` members, with its overhead.
    fn words_of(&self, count: usize) -> u64 {
        SET_OVERHEAD + (count.div_ceil(2).min(self.dense_words)) as u64
    }

    fn count_of(&self, id: u32) -> usize {
        self.entry(id).map_or(0, |e| e.count)
    }

    fn is_dense(&self, id: u32) -> bool {
        self.entry(id)
            .is_some_and(|e| matches!(e.set, Set::Dense(_)))
    }

    /// The holder of a set of the hash `hash` that `same` accepts, with one more holder.
    fn find(&mut self, hash: u64, same: impl Fn(&Set) -> bool) -> Option<u32> {
        let ids = self.by_hash.get(&hash)?;
        for &id in ids {
            if let Some(Some(en)) = self.entries.get_mut(id as usize - 1)
                && same(&en.set)
            {
                en.refs += 1;
                return Some(id);
            }
        }
        None
    }

    fn add(&mut self, set: Set, count: usize, hash: u64) -> u32 {
        self.live += set.words();
        let entry = Some(SetEntry {
            set,
            count,
            refs: 1,
            hash,
        });
        let id = if let Some(id) = self.free.pop() {
            self.entries[id as usize - 1] = entry;
            id
        } else {
            self.entries.push(entry);
            index_u32(self.entries.len())
        };
        self.by_hash.entry(hash).or_default().push(id);
        id
    }

    /// The id of the set of `elems` (sorted, no repeats, not empty), with one more holder. A
    /// set that is already live costs nothing; a new one is refused (`None`) when its words
    /// would take the live words past `limit`.
    fn intern(&mut self, elems: &[u32], limit: u64) -> Option<u32> {
        let hash = hash_elems(elems.iter().copied());
        if let Some(id) = self.find(hash, |s| s.matches(elems)) {
            return Some(id);
        }
        if self.live + self.words_of(elems.len()) > limit {
            return None;
        }
        let set = if elems.len().div_ceil(2) > self.dense_words {
            let mut w = vec![0u64; self.dense_words];
            for e in elems {
                w[*e as usize / 64] |= 1 << (*e % 64);
            }
            Set::Dense(w)
        } else {
            Set::Sparse(elems.to_vec())
        };
        Some(self.add(set, elems.len(), hash))
    }

    /// The same for a bit set of `count` members, without a list of them when it is large.
    fn intern_dense(&mut self, bits: &[u64], count: usize, limit: u64) -> Option<u32> {
        let hash = hash_elems(bit_elems(bits));
        if let Some(id) = self.find(hash, |s| s.matches_bits(bits, count)) {
            return Some(id);
        }
        if self.live + self.words_of(count) > limit {
            return None;
        }
        let set = if count.div_ceil(2) > self.dense_words {
            Set::Dense(bits.to_vec())
        } else {
            Set::Sparse(bit_elems(bits).collect())
        };
        Some(self.add(set, count, hash))
    }

    fn retain(&mut self, id: u32) {
        if let Some(Some(en)) = self.entries.get_mut(id as usize - 1) {
            en.refs += 1;
        }
    }

    fn release(&mut self, id: u32) {
        let Some(slot) = self.entries.get_mut(id as usize - 1) else {
            return;
        };
        let Some(en) = slot.as_mut() else {
            return;
        };
        en.refs -= 1;
        if en.refs == 0 {
            let hash = en.hash;
            self.live -= en.set.words();
            *slot = None;
            self.free.push(id);
            if let Some(ids) = self.by_hash.get_mut(&hash) {
                ids.retain(|x| *x != id);
                if ids.is_empty() {
                    self.by_hash.remove(&hash);
                }
            }
        }
    }

    fn elements(&self, id: u32, out: &mut Vec<u32>) {
        if let Some(en) = self.entry(id) {
            en.set.push_into(out);
        }
    }

    fn or_into(&self, id: u32, dense: &mut [u64]) {
        if let Some(en) = self.entry(id) {
            en.set.or_into(dense);
        }
    }
}

/// For each component the number of edges that read it from other components, and whether it
/// holds an input bit (its set is part of the result and is kept).
fn readers(
    module: &Module,
    b: &Bits<'_>,
    g: &Csr,
    comp_of: &[u32],
    comps: usize,
) -> (Vec<u32>, Vec<bool>) {
    let mut pending = vec![0u32; comps];
    for (v, &cv) in comp_of.iter().enumerate() {
        for &w in g.out(v) {
            let cw = comp_of[w as usize];
            if cw != cv {
                pending[cw as usize] += 1;
            }
        }
    }
    let mut keep = vec![false; comps];
    for p in module.ports.iter().filter(|p| p.dir == Dir::In) {
        for j in 0..b.width(p.sig) {
            if let Some(node) = b.bit(p.sig, j) {
                keep[comp_of[node as usize] as usize] = true;
            }
        }
    }
    (pending, keep)
}

/// The component of each node.
fn component_of(nodes: usize, comps: &[Vec<u32>]) -> Vec<u32> {
    let mut comp_of = vec![0u32; nodes];
    for (c, comp) in comps.iter().enumerate() {
        for &v in comp {
            comp_of[v as usize] = index_u32(c);
        }
    }
    comp_of
}

/// The scratch space of the unions of one summary.
#[derive(Default)]
struct Scratch {
    ids: Vec<u32>,
    drop: Vec<u32>,
    elems: Vec<u32>,
    dense: Vec<u64>,
}

/// The union of the sets `ids` and the output bits `mine`, interned.
///
/// Time: the stored sizes of the operands added up (entries of a list, words of a bit set), plus
/// `dense_words` to clear and scan the scratch set when the union is an OR; a union of large or
/// many sets is an OR into a dense scratch set, small ones merge sorted lists.
///
/// Memory: the result only. The scratch set is reused, and only a set that is not live yet is
/// charged against the bound, by the size of the result and never by the sum of the operands.
fn union_of(
    table: &mut SetTable,
    s: &mut Scratch,
    mine: Option<&Vec<u32>>,
    limit: u64,
) -> Option<u32> {
    let total: usize =
        s.ids.iter().map(|id| table.count_of(*id)).sum::<usize>() + mine.map_or(0, Vec::len);
    let any_dense = s.ids.iter().any(|id| table.is_dense(*id));
    if any_dense || total >= 2 * table.dense_words {
        s.dense.clear();
        s.dense.resize(table.dense_words, 0);
        for id in &s.ids {
            table.or_into(*id, &mut s.dense);
        }
        for &k in mine.map(Vec::as_slice).unwrap_or_default() {
            s.dense[k as usize / 64] |= 1 << (k % 64);
        }
        let count: usize = s.dense.iter().map(|w| w.count_ones() as usize).sum();
        table.intern_dense(&s.dense, count, limit)
    } else {
        s.elems.clear();
        for id in &s.ids {
            table.elements(*id, &mut s.elems);
        }
        s.elems.extend(mine.map(Vec::as_slice).unwrap_or_default());
        s.elems.sort_unstable();
        s.elems.dedup();
        table.intern(&s.elems, limit)
    }
}

/// The summary of a module: which output bits each input bit reaches, in classes, over the
/// cone of the module (the signals and instances on a path from an input to an output).
///
/// Cost: the bit graph of the cone, linear in its bits, plus for every instance in the cone
/// the size of the summary of its callee (the edges of its classes), so a module with `K`
/// instances of a callee whose summary holds `P` pairs costs `K * P` edges; `Limits::edges`
/// bounds it. Per strongly connected component the union of the sets of its successors takes
/// time in the sizes of the operands and memory in the size of the result (see `union_of`). The sets are sparse lists while small and interned, so a node that
/// only passes on the set of one successor costs nothing, and a set is dropped when the last
/// component that reads it is done. Every live set counts against `Limits::summary_words`
/// when it is made, so a summary that is too large is given up before it is built. The
/// classes are the result and are as large as the dependency relation needs (quadratic for an
/// adder, where every input bit reaches all higher output bits).
fn summarize(
    m: &Model,
    mi: usize,
    cone: &Cone,
    summaries: &[Summary],
    setup: Setup,
    work: &mut Work,
) -> Summary {
    let module = &m.modules[mi];
    let limits = setup.limits;
    let b = match build_bits(m, module, &cone.sigs, &cone.insts, summaries, setup, work) {
        Ok(b) => b,
        Err(why) => return Summary::Overflow(why),
    };
    work.summaries += 1;
    let over = || {
        Summary::Overflow(format!(
            "the summary of module `{}` needs more than {} words",
            module.name, limits.summary_words
        ))
    };
    let g = Csr::new(b.nodes as usize, &b.edges);
    let comps = sccs(&g);
    let comp_of = component_of(g.len(), &comps);
    // The output bits, numbered, and the components that hold them.
    let mut out_bits: Vec<(u32, u32)> = Vec::new();
    let mut own: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (k, p) in module.ports.iter().enumerate() {
        if p.dir == Dir::Out {
            for j in 0..b.width(p.sig) {
                if let Some(node) = b.bit(p.sig, j) {
                    own.entry(comp_of[node as usize])
                        .or_default()
                        .push(index_u32(out_bits.len()));
                    out_bits.push((index_u32(k), j));
                }
            }
        }
    }
    let (mut pending, keep) = readers(module, &b, &g, &comp_of, comps.len());
    let mut table = SetTable::new(out_bits.len());
    let mut peak = 0u64;
    let mut reach = vec![0u32; comps.len()];
    let mut s = Scratch::default();
    for (c, comp) in comps.iter().enumerate() {
        s.ids.clear();
        s.drop.clear();
        for &v in comp {
            for &w in g.out(v as usize) {
                let cw = comp_of[w as usize] as usize;
                if cw == c {
                    continue;
                }
                if reach[cw] != 0 {
                    s.ids.push(reach[cw]);
                }
                pending[cw] -= 1;
                if pending[cw] == 0 && !keep[cw] && reach[cw] != 0 {
                    s.drop.push(reach[cw]);
                    reach[cw] = 0;
                }
            }
        }
        s.ids.sort_unstable();
        s.ids.dedup();
        let mine = own.get(&index_u32(c));
        reach[c] = match (s.ids.as_slice(), mine) {
            ([], None) => 0,
            ([one], None) => {
                table.retain(*one);
                *one
            }
            _ => {
                let Some(id) = union_of(&mut table, &mut s, mine, limits.summary_words) else {
                    return over();
                };
                peak = peak.max(table.live);
                if table.live > limits.summary_words {
                    return over();
                }
                id
            }
        };
        for id in &s.drop {
            table.release(*id);
        }
        if pending[c] == 0 && !keep[c] && reach[c] != 0 {
            table.release(reach[c]);
            reach[c] = 0;
        }
    }
    let Some(classes) = classes_of(
        module, &b, &comp_of, &reach, &table, &out_bits, limits, &mut peak,
    ) else {
        return over();
    };
    work.summary_words = work.summary_words.max(peak);
    Summary::Classes(classes, b.approx.values().next().cloned())
}

/// The classes of a summary: the input bits that reach the same set of output bits. `None` when
/// the live sets and the classes together pass the word bound; a pair of a port and a bit is
/// one word, as the page counts it.
#[allow(clippy::too_many_arguments, reason = "the pieces of one summary")]
fn classes_of(
    module: &Module,
    b: &Bits<'_>,
    comp_of: &[u32],
    reach: &[u32],
    table: &SetTable,
    out_bits: &[(u32, u32)],
    limits: Limits,
    peak: &mut u64,
) -> Option<Vec<Class>> {
    let mut groups: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
    for (k, p) in module.ports.iter().enumerate() {
        if p.dir == Dir::In {
            for j in 0..b.width(p.sig) {
                if let Some(node) = b.bit(p.sig, j) {
                    let id = reach[comp_of[node as usize] as usize];
                    if id != 0 {
                        groups.entry(id).or_default().push((index_u32(k), j));
                    }
                }
            }
        }
    }
    let mut pairs = 0u64;
    let mut classes = Vec::new();
    let mut elems: Vec<u32> = Vec::new();
    for (id, ins) in groups {
        elems.clear();
        table.elements(id, &mut elems);
        let outs: Vec<(u32, u32)> = elems.iter().map(|k| out_bits[*k as usize]).collect();
        pairs += (ins.len() + outs.len()) as u64;
        *peak = (*peak).max(table.live + pairs);
        if table.live + pairs > limits.summary_words {
            return None;
        }
        classes.push(Class { ins, outs });
    }
    Some(classes)
}

fn bit_label(module: &Module, s: u32, j: u32) -> String {
    module
        .sigs
        .get(s as usize)
        .and_then(|g| g.name.as_ref())
        .and_then(|n| n.try_bit(u64::from(j)))
        .unwrap_or_else(|| format!("sig {s}[{j}]"))
}

/// The most bits that a loop message names.
const NAMED_BITS: usize = 8;

/// A cycle of bits (signal, bit), and the reason when it passes an approximate instance.
type BitLoop<'a> = (Vec<(u32, u32)>, Option<&'a String>);

fn check_loops(
    m: &Model,
    module: &Module,
    plan: &LoopPlan,
    summaries: &[Summary],
    setup: Setup,
    work: &mut Work,
    diags: &mut Vec<Diagnostic>,
) {
    if plan.through.is_empty() {
        return;
    }
    let mut scope = vec![false; module.sigs.len()];
    let mut inst_scope = vec![false; module.insts.len()];
    for t in &plan.through {
        for s in &t.sigs {
            scope[*s as usize] = true;
        }
        for k in &t.insts {
            inst_scope[*k as usize] = true;
        }
    }
    let b = match build_bits(m, module, &scope, &inst_scope, summaries, setup, work) {
        Ok(b) => b,
        Err(why) => {
            for t in &plan.through {
                let sigs: Vec<String> = t
                    .sigs
                    .iter()
                    .map(|s| sig_label(module, SigId(*s)))
                    .collect();
                let code = if t.insts.is_empty() { EQV0341 } else { EQV0321 };
                diags.push(diag(
                    code,
                    module,
                    format!(
                        "the loop check passed its bound ({why}) and gave up on the cycle \
                         through {}",
                        sigs.join(", ")
                    ),
                ));
            }
            return;
        }
    };
    let g = Csr::new(b.nodes as usize, &b.edges);
    // The first node of each signal in scope, to name the signal of a bit node.
    let starts: Vec<(u32, u32)> = (0..module.sigs.len())
        .filter(|i| scope[*i])
        .map(|i| (b.base[i], index_u32(i)))
        .collect();
    // A cycle of bits, and the reason when it passes an approximate instance.
    let mut loops: Vec<BitLoop<'_>> = cyclic(&g)
        .into_iter()
        .map(|c| {
            let approx = c.iter().find_map(|v| b.approx.get(v));
            let mut bits: Vec<(u32, u32)> = c
                .into_iter()
                .filter(|v| *v < b.bit_nodes)
                .map(|v| {
                    let k = starts.partition_point(|(base, _)| *base <= v) - 1;
                    (starts[k].1, v - starts[k].0)
                })
                .collect();
            bits.sort_unstable();
            (bits, approx)
        })
        .filter(|(bits, _)| !bits.is_empty())
        .collect();
    loops.sort();
    for (bits, approx) in loops {
        let mut names: Vec<String> = bits
            .iter()
            .take(NAMED_BITS)
            .map(|&(s, j)| bit_label(module, s, j))
            .collect();
        if bits.len() > NAMED_BITS {
            names.push(format!("and {} more", bits.len() - NAMED_BITS));
        }
        match approx {
            None => diags.push(diag(
                EQV0303,
                module,
                format!("combinational loop through bits {}", names.join(", ")),
            )),
            Some(why) => diags.push(diag(
                EQV0321,
                module,
                format!(
                    "the loop check passed its bound ({why}) and gave up on the cycle through \
                     bits {}",
                    names.join(", ")
                ),
            )),
        }
    }
}

/// Checks a model: ids, widths, one driver per signal, every read signal driven, no
/// combinational loop and every instance bound to the ports of its callee.
///
/// # Errors
///
/// Returns every diagnostic found (`EQV0301` to `EQV0310`), in a deterministic order.
pub fn verify(m: &Model) -> Result<(), Vec<Diagnostic>> {
    verify_under(m, &Rules::exact())
}

/// [`verify`] under a set of rules: only a seeded fault makes a difference.
///
/// # Errors
///
/// As [`verify`].
pub fn verify_under(m: &Model, rules: &Rules) -> Result<(), Vec<Diagnostic>> {
    let setup = Setup {
        limits: Limits::default(),
        rules: *rules,
    };
    run(m, setup).0
}

/// The modules whose summaries the bit-level checks need, with their cones: the callees of the
/// instances on a cycle through instances, and below them the callees of the instances in the
/// cone of each (an instance outside the cone cannot lie on a path through the module).
fn needed_summaries(m: &Model, plans: &[LoopPlan]) -> (Vec<bool>, Vec<Option<Cone>>) {
    let mut needed = vec![false; m.modules.len()];
    let mut cones: Vec<Option<Cone>> = m.modules.iter().map(|_| None).collect();
    let mut todo: Vec<usize> = Vec::new();
    let want = |target: &InstTarget, needed: &mut [bool], todo: &mut Vec<usize>| {
        if let InstTarget::Module(id) = target
            && !needed[id.index()]
        {
            needed[id.index()] = true;
            todo.push(id.index());
        }
    };
    for (mi, plan) in plans.iter().enumerate() {
        for t in &plan.through {
            for &k in &t.insts {
                want(
                    &m.modules[mi].insts[k as usize].target,
                    &mut needed,
                    &mut todo,
                );
            }
        }
    }
    while let Some(mi) = todo.pop() {
        let c = cone(&m.modules[mi]);
        for (k, inst) in m.modules[mi].insts.iter().enumerate() {
            if c.insts[k] {
                want(&inst.target, &mut needed, &mut todo);
            }
        }
        cones[mi] = Some(c);
    }
    (needed, cones)
}

/// [`verify`] with the bounds of the bit-level loop check given, and a count of its work.
pub fn verify_with(m: &Model, limits: Limits) -> (Result<(), Vec<Diagnostic>>, Work) {
    let rules = Rules::exact();
    run(m, Setup { limits, rules })
}

fn run(m: &Model, setup: Setup) -> (Result<(), Vec<Diagnostic>>, Work) {
    let setup = Setup {
        limits: setup.limits.clamped(),
        ..setup
    };
    let mut work = Work {
        limits: setup.limits,
        ..Work::default()
    };
    let mut diags = Vec::new();
    let order = stage_one(m, &mut diags);
    if !diags.is_empty() {
        return (Err(diags), work);
    }
    let plans: Vec<LoopPlan> = m.modules.iter().map(plan_loops).collect();
    let (needed, cones) = needed_summaries(m, &plans);
    let mut summaries: Vec<Summary> = m.modules.iter().map(|_| Summary::Missing).collect();
    for &mi in &order {
        if let (true, Some(c)) = (needed[mi], &cones[mi]) {
            summaries[mi] = summarize(m, mi, c, &summaries, setup, &mut work);
        }
    }
    for (mi, module) in m.modules.iter().enumerate() {
        check_ports(module, &mut diags);
        check_inst_names(module, &mut diags);
        check_widths(m, module, &mut diags);
        check_drivers(module, &mut diags);
        check_loops(
            m, module, &plans[mi], &summaries, setup, &mut work, &mut diags,
        );
    }
    let result = if diags.is_empty() { Ok(()) } else { Err(diags) };
    (result, work)
}

/// The id of the signal with index `i`; a module holds fewer than `u32::MAX` signals.
fn sig_id(i: usize) -> SigId {
    SigId(index_u32(i))
}

/// An index of a table of at most `u32::MAX` entries, the size of the ids.
fn index_u32(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_limits_are_clamped_to_what_node_numbers_hold() {
        let l = Limits {
            nodes: u64::MAX,
            edges: 9,
            summary_words: 7,
        }
        .clamped();
        assert_eq!(l.nodes, u64::from(u32::MAX) - 2);
        assert_eq!(l.summary_words, 7);
        assert_eq!(l.edges, 9);
        assert_eq!(Limits::default().clamped(), Limits::default());
    }

    #[test]
    fn a_freed_slot_is_reused_and_its_words_are_given_back() {
        let mut t = SetTable::new(128);
        let first = t.intern(&[1, 70], u64::MAX).unwrap();
        assert_eq!(t.live, SET_OVERHEAD + 1);
        t.release(first);
        assert_eq!(t.live, 0);
        let second = t.intern(&[2], u64::MAX).unwrap();
        assert_eq!(second, first);
        assert_eq!(t.entries.len(), 1);
    }

    #[test]
    fn a_list_and_a_bit_set_with_the_same_members_are_one_set() {
        let mut t = SetTable::new(128);
        let small = t.intern(&[1, 70], u64::MAX).unwrap();
        assert_eq!(t.intern_dense(&[1 << 1, 1 << 6], 2, u64::MAX), Some(small));
        let all: Vec<u32> = (0..128).collect();
        let big = t.intern(&all, u64::MAX).unwrap();
        assert!(t.is_dense(big));
        assert_eq!(t.intern_dense(&[u64::MAX; 2], 128, u64::MAX), Some(big));
        assert_ne!(small, big);
    }

    #[test]
    fn a_set_that_is_already_live_is_not_charged_at_the_bound() {
        let mut t = SetTable::new(128);
        let first = t.intern(&[1, 70], u64::MAX).unwrap();
        // The live words equal the limit: the same set is found, a new one is refused.
        let limit = t.live;
        assert_eq!(t.intern(&[1, 70], limit), Some(first));
        assert_eq!(t.intern_dense(&[1 << 1, 1 << 6], 2, limit), Some(first));
        assert_eq!(t.intern(&[3], limit), None);
        assert_eq!(t.intern_dense(&[1 << 3, 0], 1, limit), None);
        assert_eq!(t.live, limit);
    }
}
