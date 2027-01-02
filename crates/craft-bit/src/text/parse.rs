//! The text reader: tokens to a syntax tree, names to indexes, then the IR.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use craft_api::diag::Diagnostic;
use craft_core::id::{DpRegionId, LibCellId};
use craft_db::Txn;
use craft_irtext::cursor::{Cursor, Name, R, RegionDecl};
use craft_irtext::regions::{self, Regions};
use craft_irtext::{Span, TextError, Tok, check_layout, error_at, lex};

use super::{MAX_TEXT_BYTES, cell_kind_from_text, dialect};
use crate::codes::{BIT0601, BIT0602, BIT0603, BIT0604, BIT0605, BIT0606, BIT0607};
use crate::ids::{BModuleId, NONE};
use crate::ir::BitIr;
use crate::kind::{ASYNC_SETS, CellKind, NodeKind, SEQ_KEEP, SYNC_SETS};
use crate::lit::Lit;
use crate::verify::verify;

// ----- syntax tree -----

/// A literal as written: `%name` or `~%name`.
#[derive(Clone, Copy)]
struct LitRef<'a> {
    name: &'a str,
    compl: bool,
    span: Span,
}

/// A control with its polarity of action: `set` is true.
type Ctrl<'a> = (bool, LitRef<'a>);

enum Body<'a> {
    Input {
        name: String,
        bit: u32,
        vector: bool,
    },
    Gate {
        kind: NodeKind,
        ops: [LitRef<'a>; 2],
    },
    Dff {
        name: String,
        clk: LitRef<'a>,
        d: LitRef<'a>,
        en: Option<LitRef<'a>>,
        async_ctrl: Option<Ctrl<'a>>,
        sync_ctrl: Option<Ctrl<'a>>,
        keep: bool,
    },
    Latch {
        name: String,
        en: LitRef<'a>,
        d: LitRef<'a>,
        keep: bool,
    },
    ClockGate {
        name: String,
        clk: LitRef<'a>,
        en: LitRef<'a>,
        te: LitRef<'a>,
        keep: bool,
    },
    Cell {
        kind: CellKind,
        lib: u32,
        ins: Vec<LitRef<'a>>,
    },
    Fixed {
        lib: u32,
        name: String,
        ins: Vec<(u16, LitRef<'a>)>,
        outs: Vec<u16>,
        /// The row of the table of boundary pin cells: the port, its bit (`None` for a scalar
        /// port) and whether the port is an output of the scope of the cell.
        pin: Option<(String, Option<u32>, bool)>,
    },
    Inst {
        callee: String,
        callee_span: Span,
        name: String,
        ins: Vec<LitRef<'a>>,
    },
    Output {
        name: String,
        bit: u32,
        vector: bool,
        driver: LitRef<'a>,
    },
    Tri {
        name: String,
        bit: u32,
        en: LitRef<'a>,
        data: LitRef<'a>,
        lib: u32,
    },
    Inout {
        name: String,
        bit: u32,
        vector: bool,
    },
    Wire {
        name: String,
        members: Vec<WMember<'a>>,
    },
}

/// A member of a wire as written.
enum WMember<'a> {
    Port {
        name: String,
        bit: u32,
        span: Span,
    },
    CellPin {
        cell: String,
        pin: u16,
        span: Span,
    },
    InstPin {
        inst: String,
        port: String,
        bit: u32,
        span: Span,
    },
    Drive(LitRef<'a>),
    Load {
        cell: String,
        input: u32,
        span: Span,
    },
}

struct Line<'a> {
    results: Vec<Name<'a>>,
    body: Body<'a>,
    origin: u32,
    region: Option<(u32, Span)>,
}

struct ModuleAst<'a> {
    name: String,
    name_span: Span,
    scopes: u32,
    /// The number of nodes the lines make, not counting node 0.
    nodes: u32,
    lines: Vec<Line<'a>>,
}

struct Ast<'a> {
    regions: Vec<RegionDecl>,
    modules: Vec<ModuleAst<'a>>,
}

// ----- syntax -----

/// The cursor of the shared toolkit, with the syntax of the Bit IR on top.
struct P<'a> {
    c: Cursor<'a>,
    /// The number the next node of the module must get.
    next: u32,
}

/// The number of a node name such as `12`; none for any other spelling.
fn local(name: &str) -> Option<u32> {
    if name.is_empty()
        || !name.bytes().all(|b| b.is_ascii_digit())
        || (name.len() > 1 && name.starts_with('0'))
    {
        return None;
    }
    name.parse().ok()
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

impl<'a> P<'a> {
    fn ast(&mut self) -> R<Ast<'a>> {
        self.c.header("sc.bit", 1, &BIT0604)?;
        let mut ast = Ast {
            regions: Vec::new(),
            modules: Vec::new(),
        };
        loop {
            let t = self.c.peek().clone();
            if t.tok == Tok::Eof {
                return Ok(ast);
            }
            if t.tok == Tok::Newline {
                return self.c.fail(t.span, "blank lines are not allowed");
            }
            if self.c.is_ident("dp_region") {
                if !ast.modules.is_empty() {
                    return self
                        .c
                        .fail(t.span, "`dp_region` lines come before the modules");
                }
                self.c.pos += 1;
                ast.regions.push(self.c.region_decl()?);
            } else if self.c.is_ident("module") {
                self.c.pos += 1;
                ast.modules.push(self.module()?);
            } else {
                return self.c.fail(t.span, "expected `dp_region` or `module`");
            }
        }
    }

    fn module(&mut self) -> R<ModuleAst<'a>> {
        let (name, name_span) = self.c.string("the module name")?;
        let scopes = if self.c.eat_ident("scopes") {
            let (n, span) = self.c.dec("a scope count")?;
            if n == 1 {
                return self.c.fail(span, "a module with one scope has no `scopes`");
            }
            n
        } else {
            1
        };
        self.c.expect(&Tok::LBrace, "`{`")?;
        self.c.end_of_line()?;
        self.next = 1;
        let mut lines = Vec::new();
        loop {
            let t = self.c.peek().clone();
            match t.tok {
                Tok::Newline => return self.c.fail(t.span, "blank lines are not allowed"),
                Tok::RBrace => {
                    self.c.pos += 1;
                    self.c.end_of_line()?;
                    return Ok(ModuleAst {
                        name,
                        name_span,
                        scopes,
                        nodes: self.next - 1,
                        lines,
                    });
                }
                Tok::Eof => return self.c.fail(t.span, "the module is not closed by `}`"),
                _ => lines.push(self.line()?),
            }
        }
    }

    /// A node a line makes: it must be the next number.
    fn result(&mut self) -> R<Name<'a>> {
        let n = self.c.value()?;
        if local(n.name) != Some(self.next) {
            return self.c.fail(
                n.span,
                format!("nodes are numbered in order: expected `%{}`", self.next),
            );
        }
        self.next = self.next.saturating_add(1);
        Ok(n)
    }

    fn lit(&mut self) -> R<LitRef<'a>> {
        let compl = self.c.peek().tok == Tok::Tilde;
        if compl {
            self.c.pos += 1;
        }
        let n = self.c.value()?;
        Ok(LitRef {
            name: n.name,
            compl,
            span: n.span,
        })
    }

    /// The word `word`.
    fn keyword(&mut self, word: &str) -> R<()> {
        let t = self.c.bump();
        if t.tok == Tok::Ident && self.c.text(t.span) == word {
            Ok(())
        } else {
            self.c.fail(t.span, format!("expected `{word}`"))
        }
    }

    /// `kw L`.
    fn keyed(&mut self, word: &str) -> R<LitRef<'a>> {
        self.keyword(word)?;
        self.lit()
    }

    /// `set L` or `reset L` after the word `kw`, when the word is next.
    fn ctrl(&mut self, kw: &str) -> R<Option<Ctrl<'a>>> {
        if !self.c.eat_ident(kw) {
            return Ok(None);
        }
        let t = self.c.bump();
        let set = match (&t.tok, self.c.text(t.span)) {
            (Tok::Ident, "set") => true,
            (Tok::Ident, "reset") => false,
            _ => return self.c.fail(t.span, "expected `set` or `reset`"),
        };
        Ok(Some((set, self.lit()?)))
    }

    /// `(` and `)` around zero or more items.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> R<T>) -> R<Vec<T>> {
        self.c.expect(&Tok::LParen, "`(`")?;
        let mut v = Vec::new();
        if self.c.peek().tok != Tok::RParen {
            v.push(item(self)?);
            while self.c.peek().tok == Tok::Comma {
                self.c.pos += 1;
                v.push(item(self)?);
            }
        }
        self.c.expect(&Tok::RParen, "`)`")?;
        Ok(v)
    }

    /// A master pin number.
    fn pin(&mut self) -> R<u16> {
        let (n, span) = self.c.dec("a master pin number")?;
        u16::try_from(n).map_err(|_| TextError {
            code: BIT0607,
            span,
            msg: "a master pin is at most 65535".to_owned(),
        })
    }

    /// One member of a wire: `port "p" bit`, `cellpin "cell" pin`, `instpin "inst" "port" bit`,
    /// `drive %n` or `load "cell" input`.
    fn wire_member(&mut self) -> R<WMember<'a>> {
        let t = self.c.bump();
        let word = if t.tok == Tok::Ident {
            self.c.text(t.span)
        } else {
            ""
        };
        Ok(match word {
            "port" => {
                let (name, _) = self.c.string("the port name")?;
                let (bit, end) = self.c.dec("a bit number")?;
                let _ = end;
                WMember::Port {
                    name,
                    bit,
                    span: t.span,
                }
            }
            "cellpin" => {
                let (cell, _) = self.c.string("the cell name")?;
                let pin = self.pin()?;
                WMember::CellPin {
                    cell,
                    pin,
                    span: t.span,
                }
            }
            "instpin" => {
                let (inst, _) = self.c.string("the instance name")?;
                let (port, _) = self.c.string("the port name")?;
                let (bit, _) = self.c.dec("a bit number")?;
                WMember::InstPin {
                    inst,
                    port,
                    bit,
                    span: t.span,
                }
            }
            "drive" => WMember::Drive(self.lit()?),
            "load" => {
                let (cell, _) = self.c.string("the cell name")?;
                let (input, _) = self.c.dec("an input number")?;
                WMember::Load {
                    cell,
                    input,
                    span: t.span,
                }
            }
            _ => {
                return self.c.fail(
                    t.span,
                    "expected `port`, `cellpin`, `instpin`, `drive` or `load`",
                );
            }
        })
    }

    #[allow(clippy::too_many_lines, reason = "one arm per kind of line")]
    fn line(&mut self) -> R<Line<'a>> {
        let first = self.c.peek().span;
        let mut results = Vec::new();
        if self.c.peek().tok == Tok::Value {
            results.push(self.result()?);
            while self.c.peek().tok == Tok::Comma {
                self.c.pos += 1;
                results.push(self.result()?);
            }
            self.c.expect(&Tok::Eq, "`=`")?;
        }
        let t = self.c.bump();
        let word = if t.tok == Tok::Ident {
            self.c.text(t.span)
        } else {
            ""
        };
        let (body, want) = match word {
            "input" => {
                let (name, _) = self.c.string("the port name")?;
                let (bit, _) = self.c.dec("a bit number")?;
                let vector = self.c.eat_ident("vector");
                (Body::Input { name, bit, vector }, Some(1))
            }
            "and" | "xor" => {
                let a = self.lit()?;
                self.c.expect(&Tok::Comma, "`,`")?;
                let b = self.lit()?;
                let kind = if word == "and" {
                    NodeKind::And
                } else {
                    NodeKind::Xor
                };
                (Body::Gate { kind, ops: [a, b] }, Some(1))
            }
            "dff" => {
                let (name, _) = self.c.string("the flop name")?;
                let clk = self.keyed("clk")?;
                let d = self.keyed("d")?;
                let en = if self.c.eat_ident("en") {
                    Some(self.lit()?)
                } else {
                    None
                };
                let async_ctrl = self.ctrl("async")?;
                let sync_ctrl = self.ctrl("sync")?;
                let keep = self.c.eat_ident("keep");
                (
                    Body::Dff {
                        name,
                        clk,
                        d,
                        en,
                        async_ctrl,
                        sync_ctrl,
                        keep,
                    },
                    Some(1),
                )
            }
            "latch" => {
                let (name, _) = self.c.string("the latch name")?;
                let en = self.keyed("en")?;
                let d = self.keyed("d")?;
                let keep = self.c.eat_ident("keep");
                (Body::Latch { name, en, d, keep }, Some(1))
            }
            "clock_gate" => {
                let (name, _) = self.c.string("the clock gate name")?;
                let clk = self.keyed("clk")?;
                let en = self.keyed("en")?;
                let te = self.keyed("te")?;
                let keep = self.c.eat_ident("keep");
                (
                    Body::ClockGate {
                        name,
                        clk,
                        en,
                        te,
                        keep,
                    },
                    Some(1),
                )
            }
            "fixed" => {
                self.keyword("lib")?;
                let (lib, _) = self.c.dec("a library cell number")?;
                let (name, _) = self.c.string("the cell name")?;
                let ins = self.list(|p| {
                    let pin = p.pin()?;
                    Ok((pin, p.lit()?))
                })?;
                self.c.expect(&Tok::Arrow, "`->`")?;
                let outs = self.list(Self::pin)?;
                let n = outs.len();
                let pin = if self.c.eat_ident("pin") {
                    let (port, _) = self.c.string("the port name")?;
                    let bit = if self.c.eat_ident("scalar") {
                        None
                    } else {
                        Some(self.c.dec("a bit number or `scalar`")?.0)
                    };
                    let output = if self.c.eat_ident("out") {
                        true
                    } else if self.c.eat_ident("in") {
                        false
                    } else {
                        let span = self.c.peek().span;
                        return self.c.fail(span, "expected `in` or `out`");
                    };
                    Some((port, bit, output))
                } else {
                    None
                };
                (
                    Body::Fixed {
                        lib,
                        name,
                        ins,
                        outs,
                        pin,
                    },
                    // The count of results is checked against the output pins below.
                    Some(n),
                )
            }
            "inst" => {
                let (callee, callee_span) = self.c.string("the module name")?;
                let (name, _) = self.c.string("the instance name")?;
                let ins = self.list(Self::lit)?;
                (
                    Body::Inst {
                        callee,
                        callee_span,
                        name,
                        ins,
                    },
                    None,
                )
            }
            "output" => {
                let (name, _) = self.c.string("the port name")?;
                let (bit, _) = self.c.dec("a bit number")?;
                let vector = self.c.eat_ident("vector");
                let driver = self.lit()?;
                (
                    Body::Output {
                        name,
                        bit,
                        vector,
                        driver,
                    },
                    Some(0),
                )
            }
            "inout" => {
                let (name, _) = self.c.string("the port name")?;
                let (bit, _) = self.c.dec("a bit number")?;
                let vector = self.c.eat_ident("vector");
                (Body::Inout { name, bit, vector }, Some(0))
            }
            "wire" => {
                let (name, _) = self.c.string("the name of the wire")?;
                let mut members = vec![self.wire_member()?];
                while self.c.peek().tok == Tok::Comma {
                    self.c.pos += 1;
                    members.push(self.wire_member()?);
                }
                (Body::Wire { name, members }, Some(0))
            }
            "tri" => {
                let (name, _) = self.c.string("the port name")?;
                let (bit, _) = self.c.dec("a bit number")?;
                let en = self.keyed("en")?;
                let data = self.keyed("data")?;
                self.keyword("lib")?;
                let (lib, _) = self.c.dec("a library cell number")?;
                (
                    Body::Tri {
                        name,
                        bit,
                        en,
                        data,
                        lib,
                    },
                    Some(0),
                )
            }
            _ => match cell_kind_from_text(word).filter(|k| *k != CellKind::Fixed) {
                Some(kind) => {
                    self.keyword("lib")?;
                    let (lib, _) = self.c.dec("a library cell number")?;
                    let ins = self.list(Self::lit)?;
                    (Body::Cell { kind, lib, ins }, None)
                }
                None => {
                    return self.c.fail(
                        t.span,
                        "expected a line kind such as `and`, `dff` or `output`",
                    );
                }
            },
        };
        if let Some(n) = want
            && results.len() != n
        {
            let end = self.c.toks[self.c.pos - 1].span;
            let span = Span {
                start: first.start,
                end: end.end,
            };
            return if matches!(body, Body::Fixed { .. }) {
                self.c.fail(
                    span,
                    format!(
                        "the line names {} nodes and {} output pins",
                        results.len(),
                        n
                    ),
                )
            } else {
                self.c.fail(
                    span,
                    format!(
                        "this line makes {}, the line names {}",
                        plural(n, "node"),
                        results.len()
                    ),
                )
            };
        }
        // Ports make no node, cell or instance row, so they have no scope to write.
        let has_row = !matches!(
            body,
            Body::Output { .. } | Body::Tri { .. } | Body::Inout { .. } | Body::Wire { .. }
        );
        let origin = if has_row && self.c.eat_ident("scope") {
            let (n, span) = self.c.dec("a scope number")?;
            if n == 0 {
                return self.c.fail(span, "scope 0 is not written");
            }
            n
        } else {
            0
        };
        let region = self.c.region_tag();
        self.c.end_of_line()?;
        Ok(Line {
            results,
            body,
            origin,
            region,
        })
    }
}

// ----- names -----

/// What a line needs from the name pass.
#[derive(Clone, Copy, Default)]
struct Resolved {
    region: Option<usize>,
    callee: Option<u32>,
}

/// Resolves the names of the tree: nodes, regions and callees. Returns per module and line
/// what the build needs, or every diagnostic.
#[allow(
    clippy::too_many_lines,
    reason = "the names of every kind of line in one pass"
)]
fn resolve(ast: &Ast<'_>, file: &str) -> Result<Vec<Vec<Resolved>>, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let mut regions = Regions::declare(&ast.regions, &BIT0603, file, &mut diags);
    let mut modules: BTreeMap<&str, u32> = BTreeMap::new();
    for (i, m) in ast.modules.iter().enumerate() {
        match modules.entry(m.name.as_str()) {
            Entry::Occupied(_) => diags.push(error_at(
                BIT0603,
                m.name_span,
                file,
                format!("module {:?} is defined twice", m.name),
            )),
            Entry::Vacant(v) => {
                v.insert(u32::try_from(i).unwrap_or(NONE));
            }
        }
    }
    // The `inout` port bits of each module, for the pins of the instances that wires name.
    let inouts: Vec<std::collections::BTreeSet<(&str, u32)>> = ast
        .modules
        .iter()
        .map(|m| {
            m.lines
                .iter()
                .filter_map(|l| match &l.body {
                    Body::Inout { name, bit, .. } => Some((name.as_str(), *bit)),
                    _ => None,
                })
                .collect()
        })
        .collect();
    let mut out = Vec::new();
    for (mi, m) in ast.modules.iter().enumerate() {
        let mut lines = Vec::new();
        let cells: std::collections::BTreeSet<&str> = m
            .lines
            .iter()
            .filter_map(|l| match &l.body {
                Body::Fixed { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        let insts: BTreeMap<&str, &str> = m
            .lines
            .iter()
            .filter_map(|l| match &l.body {
                Body::Inst { name, callee, .. } => Some((name.as_str(), callee.as_str())),
                _ => None,
            })
            .collect();
        for l in &m.lines {
            if let Body::Wire { members, .. } = &l.body {
                for mem in members {
                    let missing = |span: Span, what: String, diags: &mut Vec<Diagnostic>| {
                        diags.push(error_at(BIT0602, span, file, what));
                    };
                    match mem {
                        WMember::Port { name, bit, span } => {
                            if !inouts[mi].contains(&(name.as_str(), *bit)) {
                                missing(
                                    *span,
                                    format!(
                                        "module {:?} has no inout port {name:?} bit {bit}",
                                        m.name
                                    ),
                                    &mut diags,
                                );
                            }
                        }
                        WMember::CellPin { cell, span, .. } | WMember::Load { cell, span, .. } => {
                            if !cells.contains(cell.as_str()) {
                                missing(
                                    *span,
                                    format!("module {:?} has no fixed cell {cell:?}", m.name),
                                    &mut diags,
                                );
                            }
                        }
                        WMember::InstPin {
                            inst,
                            port,
                            bit,
                            span,
                        } => {
                            let callee = insts
                                .get(inst.as_str())
                                .and_then(|c| modules.get(*c))
                                .and_then(|i| inouts.get(*i as usize));
                            match callee {
                                None => missing(
                                    *span,
                                    format!("module {:?} has no instance {inst:?}", m.name),
                                    &mut diags,
                                ),
                                Some(set) if !set.contains(&(port.as_str(), *bit)) => missing(
                                    *span,
                                    format!(
                                        "the callee of instance {inst:?} has no inout port {port:?} bit {bit}"
                                    ),
                                    &mut diags,
                                ),
                                Some(_) => {}
                            }
                        }
                        WMember::Drive(_) => {}
                    }
                }
            }
            for r in refs(&l.body) {
                if local(r.name).is_none_or(|k| k > m.nodes) {
                    diags.push(error_at(
                        BIT0602,
                        r.span,
                        file,
                        format!("`%{}` is not defined in module {:?}", r.name, m.name),
                    ));
                }
            }
            let region = l
                .region
                .and_then(|(k, span)| regions.use_key(k, span, &BIT0602, file, &mut diags));
            let mut callee = None;
            if let Body::Inst {
                callee: name,
                callee_span,
                ..
            } = &l.body
            {
                match modules.get(name.as_str()) {
                    Some(i) => callee = Some(*i),
                    None => diags.push(error_at(
                        BIT0602,
                        *callee_span,
                        file,
                        format!("there is no module {name:?}"),
                    )),
                }
            }
            lines.push(Resolved { region, callee });
        }
        out.push(lines);
    }
    regions.report_unused(&BIT0606, "node or cell", file, &mut diags);
    if diags.is_empty() {
        Ok(out)
    } else {
        Err(diags)
    }
}

/// The literals a body names, in text order.
fn refs<'a>(body: &Body<'a>) -> Vec<LitRef<'a>> {
    match body {
        Body::Input { .. } | Body::Inout { .. } => vec![],
        Body::Gate { ops, .. } => ops.to_vec(),
        Body::Dff {
            clk,
            d,
            en,
            async_ctrl,
            sync_ctrl,
            ..
        } => {
            let mut v = vec![*clk, *d];
            v.extend(*en);
            v.extend(async_ctrl.map(|c| c.1));
            v.extend(sync_ctrl.map(|c| c.1));
            v
        }
        Body::Latch { en, d, .. } => vec![*en, *d],
        Body::ClockGate { clk, en, te, .. } => vec![*clk, *en, *te],
        Body::Cell { ins, .. } | Body::Inst { ins, .. } => ins.clone(),
        Body::Fixed { ins, .. } => ins.iter().map(|p| p.1).collect(),
        Body::Output { driver, .. } => vec![*driver],
        Body::Tri { en, data, .. } => vec![*en, *data],
        Body::Wire { members, .. } => members
            .iter()
            .filter_map(|m| match m {
                WMember::Drive(r) => Some(*r),
                _ => None,
            })
            .collect(),
    }
}

// ----- build -----

/// Builds the IR. The tree resolved without errors, so every lookup succeeds.
#[allow(clippy::too_many_lines, reason = "one arm per kind of line")]
fn build(ast: &Ast<'_>, resolved: &[Vec<Resolved>], region_ids: &[DpRegionId]) -> BitIr {
    let mut ir = BitIr::new();
    let mods: Vec<BModuleId> = ast.modules.iter().map(|m| ir.add_module(&m.name)).collect();
    // The first node of each module, for the wires that are added after every module.
    let mut bases: Vec<u32> = Vec::new();
    for ((m, ast_m), lines) in mods.iter().zip(&ast.modules).zip(resolved) {
        // The nodes of the module are consecutive: local number k is node `base + k - 1`.
        let base = ir.nodes.alive.len();
        bases.push(base);
        let raw = |r: &LitRef<'_>| -> u32 {
            let k = local(r.name).unwrap_or(0);
            let node = if k == 0 { 0 } else { base.wrapping_add(k - 1) };
            node.wrapping_shl(1) | u32::from(r.compl)
        };
        let ctrl = |c: Option<Ctrl<'_>>| c.map_or(NONE, |c| raw(&c.1));
        ir.raw_scopes(*m, ast_m.scopes);
        for (l, r) in ast_m.lines.iter().zip(lines) {
            let before = ir.mark();
            let dp = r.region.and_then(|i| region_ids.get(i).copied());
            let n_out = u32::try_from(l.results.len()).unwrap_or(u32::MAX);
            match &l.body {
                Body::Input { name, bit, vector } => {
                    ir.raw_input(*m, name, *bit, *vector, dp);
                }
                Body::Gate { kind, ops } => {
                    ir.raw_gate(*m, *kind, [raw(&ops[0]), raw(&ops[1])], dp);
                }
                Body::Dff {
                    name,
                    clk,
                    d,
                    en,
                    async_ctrl,
                    sync_ctrl,
                    keep,
                } => {
                    let mut flags = if *keep { SEQ_KEEP } else { 0 };
                    if matches!(async_ctrl, Some((true, _))) {
                        flags |= ASYNC_SETS;
                    }
                    if matches!(sync_ctrl, Some((true, _))) {
                        flags |= SYNC_SETS;
                    }
                    ir.raw_seq(
                        *m,
                        NodeKind::Dff,
                        [raw(clk), en.as_ref().map_or(NONE, raw)],
                        raw(d),
                        ctrl(*async_ctrl),
                        ctrl(*sync_ctrl),
                        flags,
                        name,
                        dp,
                    );
                }
                Body::Latch { name, en, d, keep } => {
                    ir.raw_seq(
                        *m,
                        NodeKind::Latch,
                        [raw(en), NONE],
                        raw(d),
                        NONE,
                        NONE,
                        if *keep { SEQ_KEEP } else { 0 },
                        name,
                        dp,
                    );
                }
                Body::ClockGate {
                    name,
                    clk,
                    en,
                    te,
                    keep,
                } => {
                    ir.raw_seq(
                        *m,
                        NodeKind::ClockGate,
                        [raw(clk), raw(en)],
                        raw(te),
                        NONE,
                        NONE,
                        if *keep { SEQ_KEEP } else { 0 },
                        name,
                        dp,
                    );
                }
                Body::Cell { kind, lib, ins } => {
                    let lits: Vec<Lit> = ins.iter().map(|i| Lit::from_raw(raw(i))).collect();
                    ir.raw_cell(*m, *kind, LibCellId::new(*lib), &lits, n_out, dp);
                }
                Body::Fixed {
                    lib,
                    name,
                    ins,
                    outs,
                    pin,
                } => {
                    let pins: Vec<(u16, Lit)> = ins
                        .iter()
                        .map(|(p, i)| (*p, Lit::from_raw(raw(i))))
                        .collect();
                    let (cell, _) =
                        ir.raw_fixed_cell(*m, LibCellId::new(*lib), name, &pins, outs, dp);
                    if let Some((port, bit, output)) = pin {
                        ir.add_pin_cell(cell, l.origin, port, *bit, *output);
                    }
                }
                Body::Inst { name, ins, .. } => {
                    let lits: Vec<Lit> = ins.iter().map(|i| Lit::from_raw(raw(i))).collect();
                    let callee = BModuleId::new(r.callee.unwrap_or(NONE));
                    ir.raw_inst(*m, callee, name, &lits, n_out);
                }
                Body::Output {
                    name,
                    bit,
                    vector,
                    driver,
                } => {
                    ir.raw_output(*m, name, *bit, *vector, raw(driver));
                }
                Body::Inout { name, bit, vector } => ir.raw_inout(*m, name, *bit, *vector),
                // Wires name the rows of every module, so they come after the last one.
                Body::Wire { .. } => {}
                Body::Tri {
                    name,
                    bit,
                    en,
                    data,
                    lib,
                } => {
                    ir.raw_tri_output(
                        *m,
                        name,
                        *bit,
                        Lit::from_raw(raw(en)),
                        Lit::from_raw(raw(data)),
                        LibCellId::new(*lib),
                    );
                }
            }
            ir.raw_origin_since(before, l.origin);
        }
    }
    build_wires(&mut ir, ast, &mods, &bases);
    ir
}

/// Adds the wires of every module. The names were resolved, so a lookup that fails (a
/// repeated name picks the first row) only makes the verifier say so.
fn build_wires(ir: &mut BitIr, ast: &Ast<'_>, mods: &[BModuleId], bases: &[u32]) {
    use crate::ids::{BInstId, BPortId, CellId, NodeId};
    use crate::wires::WireMember;
    let inout_port = |ir: &BitIr, m: BModuleId, name: &str, bit: u32| -> BPortId {
        ir.inouts_of(m)
            .into_iter()
            .find(|p| {
                ir.str(crate::ids::BStrId::new(*ir.ports.name.get(p.raw()))) == name
                    && *ir.ports.bit.get(p.raw()) == bit
            })
            .unwrap_or_else(|| BPortId::new(NONE))
    };
    for ((m, ast_m), base) in mods.iter().zip(&ast.modules).zip(bases) {
        for l in &ast_m.lines {
            let Body::Wire { name, members } = &l.body else {
                continue;
            };
            let mut list = Vec::with_capacity(members.len());
            for mem in members {
                let by_cell = |ir: &BitIr, n: &str| {
                    ir.cells_of(*m)
                        .into_iter()
                        .find(|c| ir.str(crate::ids::BStrId::new(*ir.cells.name.get(c.raw()))) == n)
                        .unwrap_or_else(|| CellId::new(NONE))
                };
                list.push(match mem {
                    WMember::Port { name, bit, .. } => {
                        WireMember::Port(inout_port(ir, *m, name, *bit))
                    }
                    WMember::CellPin { cell, pin, .. } => WireMember::CellPin {
                        cell: by_cell(ir, cell),
                        pin: *pin,
                    },
                    WMember::Load { cell, input, .. } => WireMember::Load {
                        cell: by_cell(ir, cell),
                        input: *input,
                    },
                    WMember::InstPin {
                        inst, port, bit, ..
                    } => {
                        let found = ir.insts_of(*m).into_iter().find(|i| {
                            ir.str(crate::ids::BStrId::new(*ir.insts.name.get(i.raw()))) == inst
                        });
                        match found {
                            Some(i) => WireMember::InstPin {
                                inst: i,
                                port: inout_port(
                                    ir,
                                    BModuleId::new(*ir.insts.callee.get(i.raw())),
                                    port,
                                    *bit,
                                ),
                            },
                            None => WireMember::InstPin {
                                inst: BInstId::new(NONE),
                                port: BPortId::new(NONE),
                            },
                        }
                    }
                    WMember::Drive(r) => {
                        let k = local(r.name).unwrap_or(0);
                        WireMember::Drive(NodeId::new(if k == 0 {
                            0
                        } else {
                            base.wrapping_add(k - 1)
                        }))
                    }
                });
            }
            ir.raw_wire(*m, name, &list);
        }
    }
}

/// Reads the first line of `text` as the header, lexing only that line.
fn check_header(text: &str, dialect: &craft_irtext::Dialect) -> Result<(), TextError> {
    let end = text.find('\n').map_or(text.len(), |i| i + 1);
    let toks = lex(&text[..end], dialect)?;
    Cursor::new(text, &toks, BIT0601).header("sc.bit", 1, &BIT0604)
}

/// The text must not be longer than `MAX_TEXT_BYTES`.
pub(super) fn check_size(len: usize, file: &str) -> Result<(), Vec<Diagnostic>> {
    if craft_irtext::text_too_long(len) {
        return Err(vec![error_at(
            BIT0605,
            Span::from_range(0, 0),
            file,
            format!("the text has {len} bytes, the limit is {MAX_TEXT_BYTES}"),
        )]);
    }
    Ok(())
}

/// Reads a Bit IR from its text form.
///
/// The text must be in the canonical form of [`print()`](super::print()): single spaces, two
/// spaces of indent in a module, `\n` line ends (the last line too), the nodes of a module
/// numbered `%1`, `%2`, ... in order, and the `dp_region` lines before the modules. A literal
/// may name a node that a later line makes, and an instance may name a module that comes
/// later. Region numbers are free. `file` names the text in the locations of diagnostics.
///
/// The verifier runs on the result. A region the text declares is created in `txn` only when
/// the verifier finds no error, so a failing call leaves `txn` as it was. A declared region
/// that no node or cell uses is an error (`BIT0606`).
///
/// # Errors
/// `BIT0601` syntax (including every deviation from the canonical form), `BIT0602` unknown
/// name, `BIT0603` name defined twice, `BIT0604` missing or unsupported header, `BIT0605` the
/// text is too long, `BIT0606` an unused region, `BIT0607` a master pin above 65535: each
/// with a span of the text. Then every diagnostic of the verifier.
pub fn parse(text: &str, file: &str, txn: &mut Txn<'_>) -> Result<BitIr, Vec<Diagnostic>> {
    check_size(text.len(), file)?;
    let one = |e: TextError| vec![e.diag(file)];
    let dialect = dialect();
    // The header is read before the rest is lexed, so a text that is not a Bit IR text costs
    // one line, not a token list of its whole size.
    check_header(text, &dialect).map_err(one)?;
    let toks = lex(text, &dialect).map_err(one)?;
    let ast = P {
        c: Cursor::new(text, &toks, BIT0601),
        next: 1,
    }
    .ast()
    .map_err(one)?;
    check_layout(&toks, &dialect).map_err(one)?;
    let resolved = resolve(&ast, file)?;
    // Verify against a table with the new regions appended; the transaction changes only
    // when the verifier finds no error.
    let (table, planned) = regions::plan(txn, &ast.regions);
    let ir = build(&ast, &resolved, &planned);
    let report = verify(&ir, &table);
    if !report.is_ok() {
        return Err(report.diags);
    }
    // Free the rows of the first build before the second one.
    drop(ir);
    let ids = regions::create(txn, &ast.regions);
    // The transaction may skip rows, so the tags come from the IDs it returns.
    Ok(build(&ast, &resolved, &ids))
}
