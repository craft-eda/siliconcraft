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
    EQV0312, EQV0314,
};
use crate::ir::{
    Bit4, Dir, Inst, InstTarget, Model, Module, ModuleId, Node, Op, SelectForm, SigId,
};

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

/// The bounds of the bit-level loop check. The defaults are those of the reference reader (see
/// the format page, "Combinational cycles"): past a bound the check stops and gives
/// `EQV0314` for the cycle of the word graph.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// The most nodes of one bit graph.
    pub nodes: u64,
    /// The most words of 8 bytes of one summary of a module, counting every set that the
    /// summary holds while it is built and its classes at the end.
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
            summary_words: 1 << 26,
        }
    }
}

/// What the bit-level loop check did, for tests that count work instead of time.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Work {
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

/// The word graph of a module: one node per signal, and with `insts` one node per instance
/// after the signals, which every input of the instance feeds and which feeds every output.
fn word_graph(module: &Module, insts: bool) -> Csr {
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
    Csr::new(ns + if insts { module.insts.len() } else { 0 }, &edges)
}

/// The cycles of the word graph of a module, found once and used twice.
struct LoopPlan {
    /// The cycles without instances, as sorted signal lists.
    word: Vec<Vec<u32>>,
    /// The cycles that pass an instance and hold no cycle without one: the signals of each.
    through: Vec<Vec<u32>>,
}

fn plan_loops(module: &Module) -> LoopPlan {
    let ns = module.sigs.len();
    let mut word = cyclic(&word_graph(module, false));
    word.sort();
    let mut through = Vec::new();
    if !module.insts.is_empty() {
        let mut in_word = vec![false; ns];
        for s in word.iter().flatten() {
            in_word[*s as usize] = true;
        }
        for comp in cyclic(&word_graph(module, true)) {
            if comp
                .iter()
                .any(|&s| (s as usize) < ns && in_word[s as usize])
            {
                continue;
            }
            through.push(comp.into_iter().filter(|&s| (s as usize) < ns).collect());
        }
        through.sort();
    }
    LoopPlan { word, through }
}

/// What a module passes from its inputs to its outputs bit by bit: classes of input bits that
/// reach the same output bits. An input bit of a class reaches exactly the output bits of the
/// class. Bits are (position of the port, bit).
enum Summary {
    /// Not built: no loop check needs it.
    Missing,
    /// A bound was passed; the text says which.
    Overflow(String),
    /// The classes.
    Classes(Vec<Class>),
}

struct Class {
    ins: Vec<(u32, u32)>,
    outs: Vec<(u32, u32)>,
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
    over: bool,
    /// Why `over` is set, when it is not the node bound.
    why: Option<String>,
    edges: Vec<(u32, u32)>,
    /// The value of a signal that a two-valued constant drives, for the amount of a shift.
    consts: Vec<Option<u64>>,
}

impl<'a> Bits<'a> {
    fn new(module: &'a Module, scope: &[bool], limit: u64) -> Bits<'a> {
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
            over,
            why: None,
            edges: Vec::new(),
            consts,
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
            self.over = true;
            return 0;
        }
        self.nodes += 1;
        self.nodes - 1
    }

    fn edge(&mut self, from: Option<u32>, to: Option<u32>) {
        if let (Some(a), Some(b)) = (from, to) {
            self.edges.push((a, b));
        }
    }

    /// Every bit of `srcs` feeds every bit of `out`.
    fn all_to(&mut self, srcs: &[SigId], out: SigId) {
        let from: Vec<u32> = srcs.iter().flat_map(|s| self.span(*s)).collect();
        let to = self.span(out);
        self.fan(&from, to);
    }

    fn fan(&mut self, from: &[u32], to: std::ops::Range<u32>) {
        let n = from.len();
        let m = (to.end - to.start) as usize;
        if n == 0 || m == 0 {
            return;
        }
        if n == 1 || m == 1 {
            for &a in from {
                for b in to.clone() {
                    self.edges.push((a, b));
                }
            }
        } else {
            let hub = self.aux();
            if self.over {
                return;
            }
            self.edges.extend(from.iter().map(|&a| (a, hub)));
            self.edges.extend(to.map(|b| (hub, b)));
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
        self.fan(&from, self.span(out));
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

    fn node(&mut self, n: &Node) {
        let out = n.out;
        let w = self.width(out);
        let args = &n.args;
        let total: u64 = args.iter().map(|a| u64::from(self.width(*a))).sum();
        match &n.op {
            Op::Const(_) | Op::Free => {}
            Op::Not | Op::And | Op::Or | Op::Xor | Op::Xnor => self.same(args, out),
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
                self.all_to(&args[..1], out);
                self.same(&args[1..], out);
            }
            Op::Select { .. } if args.len() >= 4 && args.len().is_multiple_of(2) => {
                let last = args.len() - 1;
                let mut control = vec![args[0]];
                let mut values = vec![args[last]];
                for k in (1..last).step_by(2) {
                    control.push(args[k]);
                    values.push(args[k + 1]);
                }
                self.all_to(&control, out);
                self.same(&values, out);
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
                if let Summary::Overflow(why) = &summaries[id.index()] {
                    self.over = true;
                    self.why = Some(why.clone());
                    return;
                }
                let Summary::Classes(classes) = &summaries[id.index()] else {
                    // No summary: every output reads every input.
                    let from: Vec<u32> = inst
                        .conns
                        .iter()
                        .filter(|c| c.dir == Dir::In)
                        .flat_map(|c| self.span(c.sig))
                        .collect();
                    let hub = self.aux();
                    if self.over {
                        return;
                    }
                    self.edges.extend(from.iter().map(|&a| (a, hub)));
                    for o in inst.conns.iter().filter(|c| c.dir == Dir::Out) {
                        for b in self.span(o.sig) {
                            self.edges.push((hub, b));
                        }
                    }
                    return;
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
                    if ins.len() == 1 || outs.len() == 1 {
                        for &a in &ins {
                            for &b in &outs {
                                self.edges.push((a, b));
                            }
                        }
                    } else {
                        let hub = self.aux();
                        if self.over {
                            return;
                        }
                        self.edges.extend(ins.iter().map(|&a| (a, hub)));
                        self.edges.extend(outs.iter().map(|&b| (hub, b)));
                    }
                }
            }
        }
    }
}

/// The bit graph of the signals of `module` in `scope`, or why a bound stopped it.
fn build_bits<'a>(
    m: &Model,
    module: &'a Module,
    scope: &[bool],
    summaries: &[Summary],
    limits: Limits,
    work: &mut Work,
) -> Result<Bits<'a>, String> {
    let nodes_why = || format!("a bit graph of more than {} nodes", limits.nodes);
    let mut b = Bits::new(module, scope, limits.nodes);
    if b.over {
        return Err(nodes_why());
    }
    for n in &module.nodes {
        if scope[n.out.index()] {
            b.node(n);
        }
        if b.over {
            return Err(nodes_why());
        }
    }
    for g in &module.clock_gates {
        if scope[g.gclk.index()] {
            b.all_to(&[g.clk], g.gclk);
        }
    }
    for inst in &module.insts {
        b.instance(m, inst, summaries);
        if b.over {
            return Err(b.why.take().unwrap_or_else(nodes_why));
        }
    }
    work.bit_nodes += u64::from(b.nodes);
    work.bit_edges += b.edges.len() as u64;
    Ok(b)
}

/// A set of output bits (positions in the numbering of the outputs of a module): a sorted list
/// while small, a bit set once the bit set is the smaller form. Equal sets have equal forms.
#[derive(PartialEq, Eq)]
enum Set {
    Sparse(Vec<u32>),
    Dense(Vec<u64>),
}

impl Set {
    /// The size in words of 8 bytes: two list entries to a word.
    fn words(&self) -> u64 {
        match self {
            Set::Sparse(v) => (v.len() as u64).div_ceil(2),
            Set::Dense(w) => w.len() as u64,
        }
    }

    fn push_into(&self, out: &mut Vec<u32>) {
        match self {
            Set::Sparse(v) => out.extend_from_slice(v),
            Set::Dense(words) => {
                for (i, w) in words.iter().enumerate() {
                    let mut w = *w;
                    while w != 0 {
                        out.push(index_u32(i * 64 + w.trailing_zeros() as usize));
                        w &= w - 1;
                    }
                }
            }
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
}

struct SetEntry {
    set: Set,
    refs: u32,
    hash: u64,
}

/// The distinct live sets of one summary, counted in words. A set is stored once however many
/// nodes reach it (interned by a hash of its elements and compared by content), and it is
/// dropped when its last holder lets go.
struct SetTable {
    /// The set with id `k + 1` (id 0 is the empty set).
    entries: Vec<Option<SetEntry>>,
    by_hash: BTreeMap<u64, Vec<u32>>,
    /// The words of all live sets.
    live: u64,
    /// The words of a bit set over all output bits.
    dense_words: usize,
}

impl SetTable {
    fn new(out_bits: usize) -> SetTable {
        SetTable {
            entries: Vec::new(),
            by_hash: BTreeMap::new(),
            live: 0,
            dense_words: out_bits.div_ceil(64),
        }
    }

    fn entry(&self, id: u32) -> Option<&SetEntry> {
        self.entries.get(id as usize - 1).and_then(Option::as_ref)
    }

    /// The id of the set of `elems` (sorted, no repeats, not empty), with one more holder.
    fn intern(&mut self, elems: &[u32]) -> u32 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for e in elems {
            hash = (hash ^ u64::from(*e)).wrapping_mul(0x0100_0000_01b3);
        }
        for &id in self.by_hash.get(&hash).map_or(&[][..], Vec::as_slice) {
            if let Some(Some(en)) = self.entries.get_mut(id as usize - 1)
                && en.set.matches(elems)
            {
                en.refs += 1;
                return id;
            }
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
        self.live += set.words();
        self.entries.push(Some(SetEntry { set, refs: 1, hash }));
        let id = index_u32(self.entries.len());
        self.by_hash.entry(hash).or_default().push(id);
        id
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

/// The summary of a module: which output bits each input bit reaches, in classes.
///
/// Cost: the bit graph (linear in the bits of the module) and, for each strongly connected
/// component of it, the union of the sets of its successors. The sets are sparse lists while
/// small and interned, so a node that only passes on the set of one successor costs nothing;
/// a set is dropped when the last component that reads it is done. Every live set counts
/// against `Limits::summary_words` when it is made, so the check gives up on a summary that
/// is too large before it is built. The classes themselves are the result and are as large as
/// the dependency relation of the module needs.
fn summarize(
    m: &Model,
    mi: usize,
    summaries: &[Summary],
    limits: Limits,
    work: &mut Work,
) -> Summary {
    let module = &m.modules[mi];
    let scope = vec![true; module.sigs.len()];
    let b = match build_bits(m, module, &scope, summaries, limits, work) {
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
    let mut ids: Vec<u32> = Vec::new();
    let mut drop: Vec<u32> = Vec::new();
    let mut elems: Vec<u32> = Vec::new();
    for (c, comp) in comps.iter().enumerate() {
        ids.clear();
        drop.clear();
        for &v in comp {
            for &w in g.out(v as usize) {
                let cw = comp_of[w as usize] as usize;
                if cw == c {
                    continue;
                }
                if reach[cw] != 0 {
                    ids.push(reach[cw]);
                }
                pending[cw] -= 1;
                if pending[cw] == 0 && !keep[cw] && reach[cw] != 0 {
                    drop.push(reach[cw]);
                    reach[cw] = 0;
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let mine = own.get(&index_u32(c));
        reach[c] = match (ids.as_slice(), mine) {
            ([], None) => 0,
            ([one], None) => {
                table.retain(*one);
                *one
            }
            _ => {
                elems.clear();
                for id in &ids {
                    table.elements(*id, &mut elems);
                }
                elems.extend(mine.map(Vec::as_slice).unwrap_or_default());
                if (elems.len() as u64).div_ceil(2) > limits.summary_words {
                    return over();
                }
                elems.sort_unstable();
                elems.dedup();
                let id = table.intern(&elems);
                peak = peak.max(table.live);
                if table.live > limits.summary_words {
                    return over();
                }
                id
            }
        };
        for id in &drop {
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
    Summary::Classes(classes)
}

/// The classes of a summary: the input bits that reach the same set of output bits. `None` when
/// the live sets and the classes together pass the word bound.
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
    let mut numbers = 0u64;
    let mut classes = Vec::new();
    let mut elems: Vec<u32> = Vec::new();
    for (id, ins) in groups {
        elems.clear();
        table.elements(id, &mut elems);
        let outs: Vec<(u32, u32)> = elems.iter().map(|k| out_bits[*k as usize]).collect();
        numbers += (ins.len() + outs.len()) as u64;
        *peak = (*peak).max(table.live + numbers.div_ceil(2));
        if table.live + numbers.div_ceil(2) > limits.summary_words {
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

fn word_loop(module: &Module, comp: &[u32], note: &str, diags: &mut Vec<Diagnostic>) {
    let sigs: Vec<String> = comp.iter().map(|s| sig_label(module, SigId(*s))).collect();
    diags.push(diag(
        EQV0303,
        module,
        format!("combinational loop through {}{note}", sigs.join(", ")),
    ));
}

/// The most bits that a loop message names.
const NAMED_BITS: usize = 8;

fn check_loops(
    m: &Model,
    module: &Module,
    plan: &LoopPlan,
    summaries: &[Summary],
    limits: Limits,
    work: &mut Work,
    diags: &mut Vec<Diagnostic>,
) {
    for comp in &plan.word {
        word_loop(module, comp, "", diags);
    }
    if plan.through.is_empty() {
        return;
    }
    let mut scope = vec![false; module.sigs.len()];
    for s in plan.through.iter().flatten() {
        scope[*s as usize] = true;
    }
    let b = match build_bits(m, module, &scope, summaries, limits, work) {
        Ok(b) => b,
        Err(why) => {
            for comp in &plan.through {
                let sigs: Vec<String> = comp.iter().map(|s| sig_label(module, SigId(*s))).collect();
                diags.push(diag(
                    EQV0314,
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
    let mut loops: Vec<Vec<(u32, u32)>> = cyclic(&g)
        .into_iter()
        .map(|c| {
            let mut bits: Vec<(u32, u32)> = c
                .into_iter()
                .filter(|v| *v < b.bit_nodes)
                .map(|v| {
                    let k = starts.partition_point(|(base, _)| *base <= v) - 1;
                    (starts[k].1, v - starts[k].0)
                })
                .collect();
            bits.sort_unstable();
            bits
        })
        .filter(|bits| !bits.is_empty())
        .collect();
    loops.sort();
    for bits in loops {
        let mut names: Vec<String> = bits
            .iter()
            .take(NAMED_BITS)
            .map(|&(s, j)| bit_label(module, s, j))
            .collect();
        if bits.len() > NAMED_BITS {
            names.push(format!("and {} more", bits.len() - NAMED_BITS));
        }
        diags.push(diag(
            EQV0303,
            module,
            format!("combinational loop through bits {}", names.join(", ")),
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
    verify_with(m, Limits::default()).0
}

/// [`verify`] with the bounds of the bit-level loop check given, and a count of its work.
pub fn verify_with(m: &Model, limits: Limits) -> (Result<(), Vec<Diagnostic>>, Work) {
    let limits = limits.clamped();
    let mut work = Work::default();
    let mut diags = Vec::new();
    let order = stage_one(m, &mut diags);
    if !diags.is_empty() {
        return (Err(diags), work);
    }
    let plans: Vec<LoopPlan> = m.modules.iter().map(plan_loops).collect();
    // The modules whose summaries a bit-level check needs: the callees of a module with a
    // cycle through instances, and everything below them.
    let mut needed = vec![false; m.modules.len()];
    let mut todo: Vec<usize> = Vec::new();
    for (mi, plan) in plans.iter().enumerate() {
        if !plan.through.is_empty() {
            todo.push(mi);
        }
    }
    while let Some(mi) = todo.pop() {
        for inst in &m.modules[mi].insts {
            if let InstTarget::Module(id) = inst.target
                && !needed[id.index()]
            {
                needed[id.index()] = true;
                todo.push(id.index());
            }
        }
    }
    let mut summaries: Vec<Summary> = m.modules.iter().map(|_| Summary::Missing).collect();
    for &mi in &order {
        if needed[mi] {
            summaries[mi] = summarize(m, mi, &summaries, limits, &mut work);
        }
    }
    for (mi, module) in m.modules.iter().enumerate() {
        check_ports(module, &mut diags);
        check_widths(m, module, &mut diags);
        check_drivers(module, &mut diags);
        check_loops(
            m, module, &plans[mi], &summaries, limits, &mut work, &mut diags,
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
            summary_words: 7,
        }
        .clamped();
        assert_eq!(l.nodes, u64::from(u32::MAX) - 2);
        assert_eq!(l.summary_words, 7);
        assert_eq!(Limits::default().clamped(), Limits::default());
    }
}
