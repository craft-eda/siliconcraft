//! The rules that the format page puts on a parsed text: definitions and uses of values, the
//! operand counts and width table of the ops, regions, ports, instances and the hierarchy.
//!
//! Not checked: the absence of a combinational cycle and the names of registers (the page
//! gives them to the mapping into the model, which reads the name of a register on its own).

use std::collections::{HashMap, HashSet};

use sc_api::diag::{Code, Diagnostic};

use crate::ast::{Line, ListOp, Module, ModuleKind, Op, ResetKind, Span, UnaryOp, Val, WordText};
use crate::codes::{
    EQV0204, EQV0205, EQV0206, EQV0208, EQV0209, EQV0210, EQV0212, EQV0213, EQV0215, EQV0216,
    EQV0217, EQV0218, EQV0219, EQV0220, EQV0221, EQV0222, EQV0223, EQV0224, EQV0225, EQV0226,
    EQV0227,
};
use crate::parse::push_capped;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DefKind {
    Const,
    Other,
}

#[derive(Clone, Copy)]
struct Def {
    width: u32,
    kind: DefKind,
}

struct Ports {
    inputs: Vec<u32>,
    outputs: Vec<Option<u32>>,
}

struct Checker<'a> {
    file: &'a str,
    ast: &'a WordText,
    diags: Vec<Diagnostic>,
    tables: Vec<HashMap<&'a str, Def>>,
    by_name: HashMap<&'a str, usize>,
    ports: Vec<Ports>,
}

/// Checks a parsed text. The result is empty if the text obeys every rule that is checked.
pub(crate) fn check(file: &str, ast: &WordText) -> Vec<Diagnostic> {
    let mut c = Checker {
        file,
        ast,
        diags: Vec::new(),
        tables: Vec::new(),
        by_name: HashMap::new(),
        ports: Vec::new(),
    };
    c.names();
    c.define_values();
    c.collect_ports();
    for (mi, m) in ast.modules.iter().enumerate() {
        c.check_module(mi, m);
    }
    c.regions();
    c.recursion();
    c.diags
}

impl<'a> Checker<'a> {
    fn err(&mut self, code: Code, message: impl Into<String>, span: Span) {
        push_capped(&mut self.diags, self.file, code, message, span);
    }

    /// Unique region numbers and module names.
    fn names(&mut self) {
        let ast = self.ast;
        let mut seen = HashMap::new();
        for r in &ast.regions {
            if seen.insert(r.id, r.span).is_some() {
                self.err(
                    EQV0213,
                    format!("the region #{} is declared twice", r.id),
                    r.span,
                );
            }
        }
        for (i, m) in ast.modules.iter().enumerate() {
            if self.by_name.contains_key(m.name.as_str()) {
                self.err(
                    EQV0218,
                    format!("the module name \"{}\" is defined twice", m.name),
                    m.name_span,
                );
            } else {
                self.by_name.insert(m.name.as_str(), i);
            }
        }
    }

    /// One table of values per module.
    fn define_values(&mut self) {
        let ast = self.ast;
        for m in &ast.modules {
            let mut table: HashMap<&str, Def> = HashMap::new();
            for line in &m.lines {
                let kind = if matches!(line.op, Op::Const { .. }) {
                    DefKind::Const
                } else {
                    DefKind::Other
                };
                for (r, t) in line.results.iter().zip(&line.types) {
                    let def = Def {
                        width: t.width,
                        kind,
                    };
                    if table.insert(r.name.as_str(), def).is_some() {
                        self.err(
                            EQV0205,
                            format!(
                                "the value %{} is defined twice in module \"{}\"",
                                r.name, m.name
                            ),
                            r.span,
                        );
                    }
                }
            }
            self.tables.push(table);
        }
    }

    fn collect_ports(&mut self) {
        let ast = self.ast;
        for (mi, m) in ast.modules.iter().enumerate() {
            let mut ports = Ports {
                inputs: Vec::new(),
                outputs: Vec::new(),
            };
            for line in &m.lines {
                match (&line.op, line.types.first()) {
                    (Op::Input { .. }, Some(t)) => ports.inputs.push(t.width),
                    (Op::OutputLib { .. }, Some(t)) => ports.outputs.push(Some(t.width)),
                    (Op::Output { value, .. }, _) => ports
                        .outputs
                        .push(self.tables[mi].get(value.name.as_str()).map(|d| d.width)),
                    _ => {}
                }
            }
            self.ports.push(ports);
        }
    }

    fn width_of(&mut self, mi: usize, v: &Val) -> Option<u32> {
        if let Some(d) = self.tables[mi].get(v.name.as_str()) {
            Some(d.width)
        } else {
            let module = &self.ast.modules[mi].name;
            self.err(
                EQV0204,
                format!(
                    "the value %{} is not defined in module \"{module}\"",
                    v.name
                ),
                v.span,
            );
            None
        }
    }

    fn check_module(&mut self, mi: usize, m: &'a Module) {
        let mut port_names: HashSet<&str> = HashSet::new();
        let input_pos: HashMap<&str, usize> = m
            .lines
            .iter()
            .filter(|l| matches!(l.op, Op::Input { .. }))
            .enumerate()
            .filter_map(|(i, l)| l.results.first().map(|r| (r.name.as_str(), i + 1)))
            .collect();
        for line in &m.lines {
            match &line.op {
                Op::Input { name } | Op::Output { name, .. } | Op::OutputLib { name, .. }
                    if !port_names.insert(name.as_str()) =>
                {
                    self.err(
                        EQV0212,
                        format!("the port name \"{name}\" is used twice in \"{}\"", m.name),
                        line.span,
                    );
                }
                _ => {}
            }
            self.container_rule(m, line);
            if let Op::OutputLib { deps, .. } = &line.op {
                let mut last_input_pos = 0usize;
                for d in deps {
                    if self.width_of(mi, d).is_none() {
                        continue;
                    }
                    match input_pos.get(d.name.as_str()) {
                        Some(&p) if p > last_input_pos => last_input_pos = p,
                        Some(_) => self.err(
                            EQV0226,
                            format!("the input %{} is listed out of order or twice", d.name),
                            d.span,
                        ),
                        None => self.err(
                            EQV0226,
                            format!("%{} is not an input of the library \"{}\"", d.name, m.name),
                            d.span,
                        ),
                    }
                }
            }
            self.check_line(mi, line);
        }
    }

    /// The rules of the two kinds of block.
    fn container_rule(&mut self, m: &Module, line: &Line) {
        match (m.kind, &line.op) {
            (ModuleKind::Library, Op::Input { .. } | Op::OutputLib { .. })
            | (ModuleKind::Module, _) => {}
            (ModuleKind::Library, Op::Output { .. }) => self.err(
                EQV0225,
                format!(
                    "the module form of `output` is not allowed in the library \"{}\"",
                    m.name
                ),
                line.span,
            ),
            (ModuleKind::Library, op) => self.err(
                EQV0221,
                format!(
                    "a library holds ports only, found `{}` in \"{}\"",
                    op.name(),
                    m.name
                ),
                line.span,
            ),
        }
        if m.kind == ModuleKind::Module && matches!(line.op, Op::OutputLib { .. }) {
            self.err(
                EQV0225,
                format!(
                    "the library form of `output` is not allowed in the module \"{}\"",
                    m.name
                ),
                line.span,
            );
        }
    }

    fn count_error(&mut self, line: &Line, rule: &str, found: usize) {
        self.err(
            EQV0217,
            format!("`{}` takes {rule} operands, found {found}", line.op.name()),
            line.span,
        );
    }

    #[allow(clippy::too_many_lines)]
    fn check_line(&mut self, mi: usize, line: &'a Line) {
        let result = line.types.first().map(|t| (t.width, t.span));
        match &line.op {
            Op::Input { .. } | Op::Dontcare | Op::OutputLib { .. } => {}
            Op::Output { value, .. } => {
                self.width_of(mi, value);
            }
            Op::Const { hex } => self.check_const(line, hex),
            Op::List { op, args } => self.check_list(mi, line, *op, args),
            Op::Unary { op, arg } => {
                let (Some(w), Some((r, rspan))) = (self.width_of(mi, arg), result) else {
                    return;
                };
                let name = op.name();
                match op {
                    UnaryOp::Neg | UnaryOp::Not => {
                        self.expect_width(name, "the result", r, rspan, w);
                    }
                    UnaryOp::AndR | UnaryOp::OrR | UnaryOp::XorR => {
                        self.expect_width(name, "the result", r, rspan, 1);
                    }
                    UnaryOp::Zext | UnaryOp::Sext => {
                        if r <= w {
                            self.err(
                                EQV0206,
                                format!("`{name}` needs a result wider than its operand: result i{r}, operand i{w}"),
                                rspan,
                            );
                        }
                    }
                }
            }
            Op::Icmp { a, b, .. } => {
                let (wa, wb) = (self.width_of(mi, a), self.width_of(mi, b));
                if let (Some(wa), Some(wb)) = (wa, wb) {
                    self.expect_width("icmp", &format!("operand %{}", b.name), wb, b.span, wa);
                }
                if let Some((r, rspan)) = result {
                    self.expect_width("icmp", "the result", r, rspan, 1);
                }
            }
            Op::Slice { arg, lo } => {
                if let (Some(w), Some((r, _))) = (self.width_of(mi, arg), result)
                    && u64::from(*lo) + u64::from(r) > u64::from(w)
                {
                    self.err(
                        EQV0220,
                        format!(
                            "`slice` of bits {lo} to {} reaches outside an operand of {w} bits",
                            u64::from(*lo) + u64::from(r) - 1
                        ),
                        line.span,
                    );
                }
            }
            Op::Replicate { arg, count } => {
                let w = self.width_of(mi, arg);
                if *count == 0 {
                    self.err(
                        EQV0215,
                        "`replicate` needs a count of at least 1",
                        line.span,
                    );
                } else if let (Some(w), Some((r, rspan))) = (w, result) {
                    let want = u64::from(w) * u64::from(*count);
                    if u64::from(r) != want {
                        self.err(
                            EQV0206,
                            format!("`replicate` of i{w} by {count} gives {want} bits, the result is i{r}"),
                            rspan,
                        );
                    }
                }
            }
            Op::Mux { sel, t, f } => {
                let ws = self.width_of(mi, sel);
                let (wt, wf) = (self.width_of(mi, t), self.width_of(mi, f));
                if let Some(ws) = ws {
                    self.expect_width("mux", "the select", ws, sel.span, 1);
                }
                if let (Some(wt), Some(wf)) = (wt, wf) {
                    self.expect_width("mux", &format!("operand %{}", f.name), wf, f.span, wt);
                }
                if let (Some(wt), Some((r, rspan))) = (wt, result) {
                    self.expect_width("mux", "the result", r, rspan, wt);
                }
            }
            Op::OnehotMux { args } => self.check_onehot(mi, line, args),
            Op::Tristate { en, data } => {
                let we = self.width_of(mi, en);
                let wd = self.width_of(mi, data);
                if let Some(we) = we {
                    self.expect_width("tristate", "the enable", we, en.span, 1);
                }
                if let (Some(wd), Some((r, rspan))) = (wd, result) {
                    self.expect_width("tristate", "the result", r, rspan, wd);
                }
            }
            Op::Reg {
                clk, d, en, rst, ..
            } => {
                let wc = self.width_of(mi, clk);
                let wd = self.width_of(mi, d);
                self.one_bit("reg", "the clock", clk, wc);
                if let (Some(wd), Some((r, rspan))) = (wd, result) {
                    self.expect_width("reg", "the result", r, rspan, wd);
                }
                if let Some(e) = en {
                    let we = self.width_of(mi, e);
                    self.one_bit("reg", "the enable", e, we);
                }
                if let Some(rs) = rst {
                    let wr = self.width_of(mi, &rs.signal);
                    self.one_bit("reg", "the reset", &rs.signal, wr);
                    let wv = self.width_of(mi, &rs.value);
                    if let (Some(wv), Some(wd)) = (wv, wd) {
                        self.expect_width("reg", "the reset value", wv, rs.value.span, wd);
                    }
                    if rs.kind == ResetKind::Async
                        && wv.is_some()
                        && self.tables[mi].get(rs.value.name.as_str()).map(|x| x.kind)
                            != Some(DefKind::Const)
                    {
                        self.err(
                            EQV0224,
                            format!("the value %{} of an asynchronous reset is not the result of a `const`", rs.value.name),
                            rs.value.span,
                        );
                    }
                }
            }
            Op::Latch { en, d, .. } => {
                let we = self.width_of(mi, en);
                let wd = self.width_of(mi, d);
                self.one_bit("latch", "the enable", en, we);
                if let (Some(wd), Some((r, rspan))) = (wd, result) {
                    self.expect_width("latch", "the result", r, rspan, wd);
                }
            }
            Op::ClockGate { clk, en, te, .. } => {
                for (what, v) in [
                    ("the clock", clk),
                    ("the enable", en),
                    ("the test enable", te),
                ] {
                    let w = self.width_of(mi, v);
                    self.one_bit("clock_gate", what, v, w);
                }
                if let Some((r, rspan)) = result {
                    self.expect_width("clock_gate", "the result", r, rspan, 1);
                }
            }
            Op::Inst { .. } => self.check_inst(mi, line),
        }
    }

    fn one_bit(&mut self, op: &str, what: &str, v: &Val, w: Option<u32>) {
        if let Some(w) = w {
            self.expect_width(op, &format!("{what} %{}", v.name), w, v.span, 1);
        }
    }

    fn expect_width(&mut self, op: &str, what: &str, found: u32, span: Span, want: u32) {
        if found != want {
            self.err(
                EQV0206,
                format!("`{op}`: {what} has width {found}, the rule needs {want}"),
                span,
            );
        }
    }

    fn check_const(&mut self, line: &Line, hex: &str) {
        let Some(t) = line.types.first() else { return };
        let first = hex.as_bytes().first().copied().unwrap_or(b'0');
        let nibble = match first {
            b'0'..=b'9' => first - b'0',
            _ => first - b'a' + 10,
        };
        let top = 8 - nibble.leading_zeros();
        let bits = if nibble == 0 && hex.len() == 1 {
            0
        } else {
            (hex.len() as u64 - 1) * 4 + u64::from(top)
        };
        if bits > u64::from(t.width) {
            self.err(
                EQV0216,
                format!(
                    "the constant 0x{hex} needs {bits} bits, the type is i{}",
                    t.width
                ),
                t.span,
            );
        }
    }

    fn check_list(&mut self, mi: usize, line: &Line, op: ListOp, args: &[Val]) {
        if op.is_variadic() {
            if args.len() < 2 {
                self.count_error(line, "2 or more", args.len());
            }
        } else if args.len() != 2 {
            self.count_error(line, "2", args.len());
        }
        let widths: Vec<Option<u32>> = args.iter().map(|a| self.width_of(mi, a)).collect();
        let Some((r, rspan)) = line.types.first().map(|t| (t.width, t.span)) else {
            return;
        };
        if op == ListOp::Concat {
            if widths.iter().all(Option::is_some) {
                let sum: u64 = widths.iter().flatten().map(|w| u64::from(*w)).sum();
                if u64::from(r) != sum {
                    self.err(
                        EQV0206,
                        format!(
                            "`concat` of operands with {sum} bits in all gives a result of i{r}"
                        ),
                        rspan,
                    );
                }
            }
            return;
        }
        let Some(Some(w0)) = widths.first().copied() else {
            return;
        };
        for (a, w) in args.iter().zip(&widths).skip(1) {
            if let Some(w) = w {
                self.expect_width(op.name(), &format!("operand %{}", a.name), *w, a.span, w0);
            }
        }
        self.expect_width(op.name(), "the result", r, rspan, w0);
    }

    fn check_onehot(&mut self, mi: usize, line: &Line, args: &[Val]) {
        if args.len() < 3 {
            self.count_error(line, "3 or more", args.len());
        }
        let widths: Vec<Option<u32>> = args.iter().map(|a| self.width_of(mi, a)).collect();
        let (Some(sel), Some(sw)) = (args.first(), widths.first().copied().flatten()) else {
            return;
        };
        let n = args.len() - 1;
        if u64::from(sw) != n as u64 {
            self.err(
                EQV0206,
                format!(
                    "`onehot_mux`: the select %{} has width {sw}, but there are {n} data values",
                    sel.name
                ),
                sel.span,
            );
        }
        let Some(Some(w0)) = widths.get(1).copied() else {
            return;
        };
        for (a, w) in args.iter().zip(&widths).skip(2) {
            if let Some(w) = w {
                self.expect_width(
                    "onehot_mux",
                    &format!("operand %{}", a.name),
                    *w,
                    a.span,
                    w0,
                );
            }
        }
        if let Some(t) = line.types.first() {
            self.expect_width("onehot_mux", "the result", t.width, t.span, w0);
        }
    }

    fn check_inst(&mut self, mi: usize, line: &Line) {
        let Op::Inst {
            callee,
            callee_span,
            args,
            ..
        } = &line.op
        else {
            return;
        };
        let widths: Vec<Option<u32>> = args.iter().map(|a| self.width_of(mi, a)).collect();
        let Some(&ci) = self.by_name.get(callee.as_str()) else {
            self.err(
                EQV0208,
                format!("the module \"{callee}\" is not defined in the text"),
                *callee_span,
            );
            return;
        };
        // The port lists of the callee are read by index and never copied: a text of many
        // instances of a cell with many ports must cost the size of the text.
        let n_inputs = self.ports.get(ci).map_or(0, |p| p.inputs.len());
        let n_outputs = self.ports.get(ci).map_or(0, |p| p.outputs.len());
        if args.len() == n_inputs {
            for (k, (a, w)) in args.iter().zip(&widths).enumerate() {
                let want = self.ports.get(ci).and_then(|p| p.inputs.get(k)).copied();
                // The message is built only for a mismatch.
                if let (Some(w), Some(want)) = (w, want)
                    && *w != want
                {
                    self.expect_width("inst", &format!("argument %{}", a.name), *w, a.span, want);
                }
            }
        } else {
            self.err(
                EQV0222,
                format!(
                    "`inst` of \"{callee}\" has {} arguments, the callee has {n_inputs} inputs",
                    args.len()
                ),
                line.span,
            );
        }
        if line.results.len() == n_outputs {
            for (k, t) in line.types.iter().enumerate() {
                let want = self
                    .ports
                    .get(ci)
                    .and_then(|p| p.outputs.get(k))
                    .copied()
                    .flatten();
                if let Some(want) = want {
                    self.expect_width("inst", "a result", t.width, t.span, want);
                }
            }
        } else {
            self.err(
                EQV0227,
                format!(
                    "`inst` of \"{callee}\" has {} results, the callee has {n_outputs} outputs",
                    line.results.len()
                ),
                line.span,
            );
        }
    }

    fn regions(&mut self) {
        let ast = self.ast;
        let declared: HashMap<u32, usize> = ast
            .regions
            .iter()
            .enumerate()
            .rev()
            .map(|(i, r)| (r.id, i))
            .collect();
        let mut used = vec![false; ast.regions.len()];
        let mut owner: HashMap<u32, usize> = HashMap::new();
        for (mi, m) in ast.modules.iter().enumerate() {
            for line in &m.lines {
                let Some(r) = line.region else { continue };
                if let Some(&i) = declared.get(&r.id) {
                    used[i] = true;
                    if *owner.entry(r.id).or_insert(mi) != mi {
                        self.err(
                            EQV0223,
                            format!("the region #{} is used in more than one module", r.id),
                            r.span,
                        );
                    }
                } else {
                    self.err(
                        EQV0209,
                        format!("the region #{} is not declared", r.id),
                        r.span,
                    );
                }
            }
        }
        for (r, u) in ast.regions.iter().zip(used) {
            // A duplicate declaration was reported, and only its first line counts.
            if !u
                && declared
                    .get(&r.id)
                    .is_some_and(|&i| ast.regions[i].span == r.span)
            {
                self.err(
                    EQV0210,
                    format!("the region #{} is declared and no line uses it", r.id),
                    r.span,
                );
            }
        }
    }

    /// Reports the first back edge of each depth-first walk of the instance graph.
    fn recursion(&mut self) {
        let ast = self.ast;
        let n = ast.modules.len();
        let edges: Vec<Vec<(usize, Span)>> = ast
            .modules
            .iter()
            .map(|m| {
                m.lines
                    .iter()
                    .filter_map(|l| match &l.op {
                        Op::Inst {
                            callee,
                            callee_span,
                            ..
                        } => self
                            .by_name
                            .get(callee.as_str())
                            .map(|&c| (c, *callee_span)),
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        // 0 white, 1 on the stack, 2 done
        let mut color = vec![0u8; n];
        for root in 0..n {
            if color[root] != 0 {
                continue;
            }
            let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
            color[root] = 1;
            while let Some(&mut (node, ref mut next)) = stack.last_mut() {
                if let Some(&(to, span)) = edges[node].get(*next) {
                    *next += 1;
                    match color[to] {
                        0 => {
                            color[to] = 1;
                            stack.push((to, 0));
                        }
                        1 => {
                            let from = &ast.modules[node].name;
                            let target = &ast.modules[to].name;
                            self.err(
                                EQV0219,
                                format!("the module \"{from}\" instantiates \"{target}\", which is already being instantiated above it"),
                                span,
                            );
                        }
                        _ => {}
                    }
                } else {
                    color[node] = 2;
                    stack.pop();
                }
            }
        }
    }
}
