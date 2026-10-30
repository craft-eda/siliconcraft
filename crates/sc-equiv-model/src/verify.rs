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

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::{Code, Diagnostic};

use crate::codes::{
    EQV0301, EQV0302, EQV0303, EQV0304, EQV0305, EQV0306, EQV0307, EQV0308, EQV0309, EQV0310,
    EQV0312,
};
use crate::ir::{Dir, Inst, InstTarget, Model, Module, ModuleId, Node, Op, SelectForm, SigId};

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
        if let Some((s, _, _)) = &r.async_rst {
            add(*s, UseKind::Read, format!("{label} asynchronous reset"));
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
            let what = format!("instance `{}` port `{}`", inst.name, c.port);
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
                        inst.name,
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
        Op::Const(_) | Op::Free | Op::Tristate { .. } => Some(0),
        Op::Not
        | Op::RedAnd
        | Op::RedOr
        | Op::RedXor
        | Op::RedNand
        | Op::RedNor
        | Op::RedXnor
        | Op::LogNot
        | Op::Neg
        | Op::Repl(_)
        | Op::Slice { .. }
        | Op::Ext { .. }
        | Op::WildEq { .. }
        | Op::WildNe { .. } => Some(1),
        Op::Mux { .. } => Some(3),
        Op::Concat | Op::Select { .. } => None,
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
        Op::Not | Op::Neg | Op::Shl | Op::Shr | Op::AShr => {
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
        Op::Free => {}
    }
    out
}

fn check_ports(module: &Module, diags: &mut Vec<Diagnostic>) {
    let mut first: BTreeMap<String, usize> = BTreeMap::new();
    for (k, p) in module.ports.iter().enumerate() {
        let name = p.name.to_string();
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
            want(
                diags,
                format!("{label} asynchronous reset value"),
                v.width(),
                q,
            );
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
                    inst.name, c.port, callee.name
                ),
            ));
            continue;
        };
        if !seen.insert(c.port.as_str()) {
            diags.push(diag(
                EQV0308,
                module,
                format!("instance `{}` binds port `{}` twice", inst.name, c.port),
            ));
            continue;
        }
        if p.dir != c.dir {
            diags.push(diag(
                EQV0308,
                module,
                format!(
                    "instance `{}` binds port `{}` as {:?}, but module `{}` declares it {:?}",
                    inst.name, c.port, c.dir, callee.name, p.dir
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
                    inst.name, c.port, callee.name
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
                    inst.name, callee.name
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

/// For every port of a module, the input ports that the port depends on combinationally
/// (empty for inputs).
type PortDeps = Vec<Vec<usize>>;

/// The combinational dependencies of the signals of a module: `preds[s]` are the signals that
/// `s` depends on in the same step.
fn build_preds(m: &Model, module: &Module, memo: &[Option<PortDeps>]) -> Vec<Vec<u32>> {
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); module.sigs.len()];
    for n in &module.nodes {
        let p = &mut preds[n.out.index()];
        p.extend(n.args.iter().map(|a| a.0));
        if let Op::Tristate { en, d } = n.op {
            p.push(en.0);
            p.push(d.0);
        }
    }
    for g in &module.clock_gates {
        preds[g.gclk.index()].push(g.clk.0);
    }
    for inst in &module.insts {
        let inputs = inst.conns.iter().filter(|c| c.dir == Dir::In);
        match inst.target {
            InstTarget::Cell(_) => {
                let all: Vec<u32> = inputs.map(|c| c.sig.0).collect();
                for c in inst.conns.iter().filter(|c| c.dir == Dir::Out) {
                    preds[c.sig.index()].extend(all.iter().copied());
                }
            }
            InstTarget::Module(id) => {
                let callee = &m.modules[id.index()];
                let index: BTreeMap<String, usize> = callee
                    .ports
                    .iter()
                    .enumerate()
                    .map(|(k, p)| (p.name.to_string(), k))
                    .collect();
                let deps = memo[id.index()].as_ref();
                let inputs: Vec<(Option<usize>, u32)> = inputs
                    .map(|c| (index.get(&c.port).copied(), c.sig.0))
                    .collect();
                for c in inst.conns.iter().filter(|c| c.dir == Dir::Out) {
                    let Some(&o) = index.get(&c.port) else {
                        continue;
                    };
                    for (pi, sig) in &inputs {
                        let depends = match (deps, pi) {
                            (Some(d), Some(pi)) => d[o].contains(pi),
                            _ => true,
                        };
                        if depends {
                            preds[c.sig.index()].push(*sig);
                        }
                    }
                }
            }
        }
    }
    preds
}

fn port_deps(module: &Module, preds: &[Vec<u32>]) -> PortDeps {
    let mut input_of: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (k, p) in module.ports.iter().enumerate() {
        if p.dir == Dir::In {
            input_of.entry(p.sig.0).or_default().push(k);
        }
    }
    module
        .ports
        .iter()
        .map(|p| {
            if p.dir == Dir::In {
                return Vec::new();
            }
            let mut seen = vec![false; preds.len()];
            let mut stack = vec![p.sig.0];
            seen[p.sig.index()] = true;
            let mut found = BTreeSet::new();
            while let Some(s) = stack.pop() {
                if let Some(ports) = input_of.get(&s) {
                    found.extend(ports.iter().copied());
                }
                for &q in &preds[s as usize] {
                    if !seen[q as usize] {
                        seen[q as usize] = true;
                        stack.push(q);
                    }
                }
            }
            found.into_iter().collect()
        })
        .collect()
}

/// Strongly connected components (Tarjan, without recursion).
fn sccs(succ: &[Vec<u32>]) -> Vec<Vec<u32>> {
    const UNSET: u32 = u32::MAX;
    let n = succ.len();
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
            if let Some(&w) = succ[v].get(e) {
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

fn check_loops(module: &Module, preds: &[Vec<u32>], diags: &mut Vec<Diagnostic>) {
    let mut loops: Vec<Vec<u32>> = sccs(preds)
        .into_iter()
        .filter(|c| c.len() > 1 || preds[c[0] as usize].contains(&c[0]))
        .collect();
    loops.sort();
    for c in loops {
        let sigs: Vec<String> = c.iter().map(|s| sig_label(module, SigId(*s))).collect();
        diags.push(diag(
            EQV0303,
            module,
            format!("combinational loop through {}", sigs.join(", ")),
        ));
    }
}

/// Checks a model: ids, widths, one driver per signal, every read signal driven, no
/// combinational loop and every instance bound to the ports of its callee.
///
/// # Errors
///
/// Returns every diagnostic found (`EQV0301` to `EQV0310`), in a deterministic order.
pub fn verify(m: &Model) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let order = stage_one(m, &mut diags);
    if !diags.is_empty() {
        return Err(diags);
    }
    let mut instantiated = vec![false; m.modules.len()];
    for module in &m.modules {
        for inst in &module.insts {
            if let InstTarget::Module(id) = inst.target {
                instantiated[id.index()] = true;
            }
        }
    }
    let mut memo: Vec<Option<PortDeps>> = vec![None; m.modules.len()];
    let mut preds_of: Vec<Vec<Vec<u32>>> = vec![Vec::new(); m.modules.len()];
    for &mi in &order {
        let module = &m.modules[mi];
        let preds = build_preds(m, module, &memo);
        if instantiated[mi] {
            memo[mi] = Some(port_deps(module, &preds));
        }
        preds_of[mi] = preds;
    }
    for (mi, module) in m.modules.iter().enumerate() {
        check_ports(module, &mut diags);
        check_widths(m, module, &mut diags);
        check_drivers(module, &mut diags);
        check_loops(module, &preds_of[mi], &mut diags);
    }
    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// The id of the signal with index `i`; a module holds fewer than `u32::MAX` signals.
fn sig_id(i: usize) -> SigId {
    SigId(index_u32(i))
}

/// An index of a table of at most `u32::MAX` entries, the size of the ids.
fn index_u32(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}
