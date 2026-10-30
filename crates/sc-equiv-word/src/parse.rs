//! The parser of the Word IR text form. It reads the canonical form of the format page, checks
//! the rules that the page puts on a parsed text (see `check`) and returns the tree.

use sc_api::diag::{Diagnostic, Location};

use crate::ast::{
    Line, ListOp, Loc, Module, ModuleKind, Op, Pred, Region, RegionRef, Reset, ResetKind, Span, Ty,
    UnaryOp, Val, WordText,
};
use crate::check;
use crate::codes::{EQV0201, EQV0202, EQV0203, EQV0207, EQV0211};
use crate::lex::{Cursor, Fail, off};

/// The longest text the reader takes, in bytes.
pub const MAX_TEXT_BYTES: usize = 1 << 26;
/// The most diagnostics a text reports. The next one is `EQV0211`, the last of the list.
pub const MAX_DIAGNOSTICS: usize = 1000;
/// The most 32-bit words that all constants of a text may hold together.
pub const MAX_CONST_WORDS: u64 = 1 << 22;

/// Reads a Word IR text. On success it returns the tree and the notes; on failure it returns
/// every error found (the first one that stops the reader, or all syntax errors, or all
/// errors of the checks of the page). Locations carry an empty file name; see [`parse_named`].
///
/// # Errors
///
/// The diagnostics `EQV0201` to `EQV0210` and `EQV0216` to `EQV0223`.
pub fn parse(text: &str) -> Result<(WordText, Vec<Diagnostic>), Vec<Diagnostic>> {
    parse_named("", text)
}

/// Like [`parse`], with `file` as the file name of the locations of the diagnostics.
///
/// # Errors
///
/// As [`parse`].
pub fn parse_named(file: &str, text: &str) -> Result<(WordText, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut p = Parser {
        file,
        text,
        diags: Vec::new(),
        const_words: 0,
    };
    match p.run() {
        Stop::Done(ast) => {
            if !p.diags.is_empty() {
                return Err(p.diags);
            }
            let found = check::check(file, &ast);
            if found.is_empty() {
                Ok((ast, Vec::new()))
            } else {
                Err(found)
            }
        }
        Stop::Fatal => Err(p.diags),
    }
}

/// Adds a diagnostic to `diags`. After `MAX_DIAGNOSTICS` it adds one `EQV0211` and then drops
/// every further one, so the list is bounded whatever the text holds.
pub(crate) fn push_capped(
    diags: &mut Vec<Diagnostic>,
    file: &str,
    code: sc_api::diag::Code,
    message: impl Into<String>,
    span: Span,
) {
    if diags.len() < MAX_DIAGNOSTICS {
        diags.push(diag(file, code, message, span));
    } else if diags.len() == MAX_DIAGNOSTICS {
        diags.push(diag(
            file,
            EQV0211,
            format!("more than {MAX_DIAGNOSTICS} errors, the reader stops reporting"),
            span,
        ));
    }
}

/// Parses `text` and returns the tree without running the checks of the page. For the tests of
/// the cost of the checks.
///
/// # Errors
///
/// The diagnostics of the parse.
#[cfg(feature = "testing")]
pub fn parse_unchecked(text: &str) -> Result<WordText, Vec<Diagnostic>> {
    let mut p = Parser {
        file: "",
        text,
        diags: Vec::new(),
        const_words: 0,
    };
    match p.run() {
        Stop::Done(ast) if p.diags.is_empty() => Ok(ast),
        Stop::Done(_) | Stop::Fatal => Err(p.diags),
    }
}

/// Runs the checks of the page on a tree. For the tests of the cost of the checks.
#[cfg(feature = "testing")]
#[must_use]
pub fn check_tree(ast: &WordText) -> Vec<Diagnostic> {
    check::check("", ast)
}

/// Builds a diagnostic with a location.
pub(crate) fn diag(
    file: &str,
    code: sc_api::diag::Code,
    message: impl Into<String>,
    span: Span,
) -> Diagnostic {
    Diagnostic::new(code, message).at(Location::Span {
        file: file.to_string(),
        start: span.start,
        end: span.end,
    })
}

enum Stop {
    Done(WordText),
    Fatal,
}

struct Parser<'a> {
    file: &'a str,
    text: &'a str,
    diags: Vec<Diagnostic>,
    const_words: u64,
}

impl Parser<'_> {
    fn fail(&mut self, f: Fail) {
        push_capped(&mut self.diags, self.file, f.code, f.message, f.span);
    }

    fn error(&mut self, code: sc_api::diag::Code, message: impl Into<String>, span: Span) {
        push_capped(&mut self.diags, self.file, code, message, span);
    }

    #[allow(clippy::too_many_lines)]
    fn run(&mut self) -> Stop {
        let text = self.text;
        if text.len() > MAX_TEXT_BYTES {
            self.error(
                EQV0207,
                format!(
                    "the text has {} bytes, the cap is {MAX_TEXT_BYTES}",
                    text.len()
                ),
                Span {
                    start: off(MAX_TEXT_BYTES),
                    end: off(text.len()),
                },
            );
            return Stop::Fatal;
        }
        let first_end = text.find('\n').unwrap_or(text.len());
        let header = text.get(..first_end).unwrap_or("");
        if header != "sc.word 1" {
            let message = if let Some(version) = header.strip_prefix("sc.word ") {
                format!("the version `{version}` is not supported, the reader knows 1")
            } else {
                "the text does not start with the header `sc.word 1`".to_string()
            };
            self.error(
                EQV0201,
                message,
                Span {
                    start: 0,
                    end: off(first_end),
                },
            );
            return Stop::Fatal;
        }
        if first_end == text.len() {
            self.error(
                EQV0202,
                "the header line has no line end",
                Span {
                    start: off(first_end),
                    end: off(first_end),
                },
            );
            return Stop::Fatal;
        }
        let mut ast = WordText {
            version: 1,
            regions: Vec::new(),
            modules: Vec::new(),
        };
        let mut open: Option<Module> = None;
        let mut start = first_end + 1;
        while start < text.len() {
            let Some(rel) = text.get(start..).and_then(|s| s.find('\n')) else {
                self.error(
                    EQV0202,
                    "the last line has no line end",
                    Span {
                        start: off(start),
                        end: off(text.len()),
                    },
                );
                break;
            };
            let end = start + rel;
            let mut cur = Cursor::new(text, start, end);
            let step = match open.as_mut() {
                Some(module) => self.in_module(&mut cur, module),
                None => self.top_level(&mut cur, &mut ast),
            };
            match step {
                Ok(Step::Open(m)) => open = Some(m),
                Ok(Step::Close) => {
                    if let Some(m) = open.take() {
                        ast.modules.push(m);
                    }
                }
                Ok(Step::Continue) => {}
                Err(f) => self.fail(f),
            }
            if self.diags.len() > MAX_DIAGNOSTICS {
                return Stop::Fatal;
            }
            if self.const_words > MAX_CONST_WORDS {
                self.error(
                    EQV0207,
                    format!("the constants hold more than {MAX_CONST_WORDS} words of 32 bits"),
                    Span {
                        start: off(start),
                        end: off(end),
                    },
                );
                return Stop::Fatal;
            }
            start = end + 1;
        }
        if let Some(m) = open {
            self.error(
                EQV0202,
                format!("the block `{}` is not closed", m.name),
                m.name_span,
            );
        }
        Stop::Done(ast)
    }

    #[allow(clippy::unused_self)]
    fn top_level(&mut self, cur: &mut Cursor, ast: &mut WordText) -> Result<Step, Fail> {
        let line_start = cur.pos();
        if cur.eat("dp_region ") {
            if !ast.modules.is_empty() {
                return Err(Fail {
                    code: EQV0202,
                    message: "a `dp_region` line after the first module".to_string(),
                    span: Span {
                        start: off(line_start),
                        end: off(line_start + 9),
                    },
                });
            }
            cur.expect("#")?;
            let id = cur.dec("a region number")?;
            cur.expect(" ")?;
            let (name, _) = cur.string()?;
            cur.expect_end()?;
            ast.regions.push(Region {
                id,
                name,
                span: Span {
                    start: off(line_start),
                    end: off(cur.pos()),
                },
            });
            return Ok(Step::Continue);
        }
        let kind = if cur.eat("module ") {
            ModuleKind::Module
        } else if cur.eat("library ") {
            ModuleKind::Library
        } else {
            return Err(cur.fail("expected `dp_region`, `module` or `library`"));
        };
        let (name, name_span) = cur.string()?;
        cur.expect(" {")?;
        cur.expect_end()?;
        Ok(Step::Open(Module {
            kind,
            name,
            name_span,
            lines: Vec::new(),
        }))
    }

    fn in_module(&mut self, cur: &mut Cursor, module: &mut Module) -> Result<Step, Fail> {
        if cur.rest() == "}" {
            return Ok(Step::Close);
        }
        let line = parse_line(cur)?;
        if let (Op::Const { .. }, Some(t)) = (&line.op, line.types.first()) {
            self.const_words += u64::from(t.width).div_ceil(32);
        }
        module.lines.push(line);
        Ok(Step::Continue)
    }
}

enum Step {
    Continue,
    Open(Module),
    Close,
}

/// Reads `%a, %b, ...`: at least one value.
fn values(cur: &mut Cursor) -> Result<Vec<Val>, Fail> {
    let mut out = vec![val(cur)?];
    while cur.eat(", ") {
        out.push(val(cur)?);
    }
    Ok(out)
}

fn val(cur: &mut Cursor) -> Result<Val, Fail> {
    let (name, span) = cur.value()?;
    Ok(Val {
        name: name.to_string(),
        span,
    })
}

fn pred(cur: &mut Cursor) -> Result<Pred, Fail> {
    let at = cur.here();
    let Some((w, span)) = cur.word() else {
        return Err(Fail {
            code: EQV0202,
            message: "expected a predicate after `icmp`".to_string(),
            span: at,
        });
    };
    Pred::ALL
        .iter()
        .copied()
        .find(|p| p.name() == w)
        .ok_or_else(|| Fail {
            code: EQV0203,
            message: format!("the predicate `{w}` is not in the construct table"),
            span,
        })
}

/// Reads one line of a module, with its two spaces of indent and without its line end.
#[allow(clippy::too_many_lines)]
fn parse_line(cur: &mut Cursor) -> Result<Line, Fail> {
    let line_start = cur.pos();
    cur.expect("  ")?;
    let mut results = Vec::new();
    if cur.peek() == Some(b'%') {
        results = values(cur)?;
        cur.expect(" = ")?;
    }
    let at = cur.here();
    let Some((word, word_span)) = cur.word() else {
        return Err(Fail {
            code: EQV0202,
            message: "expected an op".to_string(),
            span: at,
        });
    };
    let op = parse_op(cur, word, word_span, !results.is_empty())?;
    let expected = match &op {
        Op::Output { .. } => Some(0),
        Op::Inst { .. } => None,
        _ => Some(1),
    };
    if let Some(n) = expected
        && results.len() != n
    {
        return Err(Fail {
            code: EQV0202,
            message: format!(
                "`{}` has {n} result{}, the line names {}",
                op.name(),
                if n == 1 { "" } else { "s" },
                results.len()
            ),
            span: results.first().map_or(word_span, |r| r.span),
        });
    }
    let mut types = Vec::new();
    let types_at = cur.here();
    if cur.eat(" : ") {
        loop {
            let (width, span) = cur.ty()?;
            types.push(Ty { width, span });
            if !cur.eat(", ") {
                break;
            }
        }
    }
    if types.len() != results.len() {
        return Err(Fail {
            code: EQV0202,
            message: format!(
                "the line names {} result{} and {} type{}",
                results.len(),
                if results.len() == 1 { "" } else { "s" },
                types.len(),
                if types.len() == 1 { "" } else { "s" }
            ),
            span: types_at,
        });
    }
    let mut region = None;
    if cur.eat(" #") {
        let start = cur.pos() - 1;
        let id = cur.dec("a region number")?;
        region = Some(RegionRef {
            id,
            span: Span {
                start: off(start),
                end: off(cur.pos()),
            },
        });
    }
    let mut loc = None;
    if cur.eat(" loc ") {
        let start = cur.pos() - 4;
        let (file, _) = cur.string()?;
        cur.expect(" ")?;
        let lo = cur.dec("a location")?;
        cur.expect("..")?;
        let hi = cur.dec("a location")?;
        loc = Some(Loc {
            file,
            start: lo,
            end: hi,
            span: Span {
                start: off(start),
                end: off(cur.pos()),
            },
        });
    }
    cur.expect_end()?;
    Ok(Line {
        results,
        op,
        types,
        region,
        loc,
        span: Span {
            start: off(line_start),
            end: off(cur.pos()),
        },
    })
}

#[allow(clippy::too_many_lines)]
fn parse_op(cur: &mut Cursor, word: &str, word_span: Span, has_results: bool) -> Result<Op, Fail> {
    if let Some(op) = ListOp::ALL.iter().copied().find(|o| o.name() == word) {
        cur.expect(" ")?;
        return Ok(Op::List {
            op,
            args: values(cur)?,
        });
    }
    if let Some(op) = UnaryOp::ALL.iter().copied().find(|o| o.name() == word) {
        cur.expect(" ")?;
        return Ok(Op::Unary { op, arg: val(cur)? });
    }
    match word {
        "input" => {
            cur.expect(" ")?;
            Ok(Op::Input {
                name: cur.string()?.0,
            })
        }
        "output" => {
            cur.expect(" ")?;
            let name = cur.string()?.0;
            if has_results {
                let deps = if cur.eat(" %") {
                    cur.back(1);
                    values(cur)?
                } else {
                    Vec::new()
                };
                Ok(Op::OutputLib { name, deps })
            } else {
                cur.expect(" ")?;
                Ok(Op::Output {
                    name,
                    value: val(cur)?,
                })
            }
        }
        "const" => {
            cur.expect(" ")?;
            Ok(Op::Const {
                hex: cur.hex()?.to_string(),
            })
        }
        "dontcare" => Ok(Op::Dontcare),
        "icmp" => {
            cur.expect(" ")?;
            let pred = pred(cur)?;
            cur.expect(" ")?;
            let a = val(cur)?;
            cur.expect(", ")?;
            Ok(Op::Icmp {
                pred,
                a,
                b: val(cur)?,
            })
        }
        "slice" => {
            cur.expect(" ")?;
            let arg = val(cur)?;
            cur.expect(", ")?;
            Ok(Op::Slice {
                arg,
                lo: cur.dec("a slice offset")?,
            })
        }
        "replicate" => {
            cur.expect(" ")?;
            let arg = val(cur)?;
            cur.expect(", ")?;
            Ok(Op::Replicate {
                arg,
                count: cur.dec("a replicate count")?,
            })
        }
        "mux" => {
            cur.expect(" ")?;
            let sel = val(cur)?;
            cur.expect(", ")?;
            let t = val(cur)?;
            cur.expect(", ")?;
            Ok(Op::Mux {
                sel,
                t,
                f: val(cur)?,
            })
        }
        "onehot_mux" => {
            cur.expect(" ")?;
            Ok(Op::OnehotMux { args: values(cur)? })
        }
        "tristate" => {
            cur.expect(" ")?;
            let en = val(cur)?;
            cur.expect(", ")?;
            Ok(Op::Tristate {
                en,
                data: val(cur)?,
            })
        }
        "reg" => parse_reg(cur),
        "latch" => {
            cur.expect(" ")?;
            let name = cur.string()?.0;
            cur.expect(" ")?;
            let en = val(cur)?;
            cur.expect(", ")?;
            Ok(Op::Latch {
                name,
                en,
                d: val(cur)?,
            })
        }
        "clock_gate" => {
            cur.expect(" ")?;
            let name = cur.string()?.0;
            cur.expect(" ")?;
            let clk = val(cur)?;
            cur.expect(", ")?;
            let en = val(cur)?;
            cur.expect(", ")?;
            Ok(Op::ClockGate {
                name,
                clk,
                en,
                te: val(cur)?,
            })
        }
        "inst" => {
            cur.expect(" ")?;
            let (callee, callee_span) = cur.string()?;
            cur.expect(" ")?;
            let name = cur.string()?.0;
            cur.expect(" (")?;
            let args = if cur.peek() == Some(b')') {
                Vec::new()
            } else {
                values(cur)?
            };
            cur.expect(")")?;
            Ok(Op::Inst {
                callee,
                callee_span,
                name,
                args,
            })
        }
        _ => Err(Fail {
            code: EQV0203,
            message: format!("the op `{word}` is not in the construct table"),
            span: word_span,
        }),
    }
}

fn parse_reg(cur: &mut Cursor) -> Result<Op, Fail> {
    cur.expect(" ")?;
    let name = cur.string()?.0;
    cur.expect(" ")?;
    let clk = val(cur)?;
    cur.expect(", ")?;
    let d = val(cur)?;
    let en = if cur.eat(" en ") {
        Some(val(cur)?)
    } else {
        None
    };
    let rst = if cur.eat(" rst ") {
        let at = cur.here();
        let kind = match cur.word() {
            Some(("sync", _)) => ResetKind::Sync,
            Some(("async", _)) => ResetKind::Async,
            _ => {
                return Err(Fail {
                    code: EQV0202,
                    message: "expected `sync` or `async` after `rst`".to_string(),
                    span: at,
                });
            }
        };
        cur.expect(" ")?;
        let signal = val(cur)?;
        cur.expect(", ")?;
        Some(Reset {
            kind,
            signal,
            value: val(cur)?,
        })
    } else {
        None
    };
    Ok(Op::Reg {
        name,
        clk,
        d,
        en,
        rst,
    })
}
