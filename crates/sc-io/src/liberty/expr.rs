//! Liberty function expressions.

use sc_api::diag::{Code, Diagnostic};

use crate::Span;

/// A bad function expression.
pub const LIB0008: Code = Code::new("LIB0008");

/// A Boolean expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    /// `0` or `1`.
    Const(bool),
    /// A pin or state variable.
    Var(String),
    /// Negation.
    Not(Box<Expr>),
    /// Conjunction.
    And(Box<Expr>, Box<Expr>),
    /// Disjunction.
    Or(Box<Expr>, Box<Expr>),
    /// Exclusive or.
    Xor(Box<Expr>, Box<Expr>),
}

/// The deepest expression tree `parse` builds. Deeper input is an error, so later passes
/// and `Drop` stay within the stack.
pub const MAX_EXPR_DEPTH: u32 = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Open,
    Not,
    Xor,
    And,
    Or,
}

impl Op {
    fn prec(self) -> u8 {
        match self {
            Op::Open => 0,
            Op::Or => 1,
            Op::And => 2,
            Op::Xor => 3,
            Op::Not => 4,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tok<'a> {
    Word(&'a str),
    Open,
    Close,
    Not,
    Post,
    Xor,
    And,
    Or,
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'[' | b']' | b'.' | b'$')
}

/// Splits `text` into tokens; `Err` carries the offending character.
fn lex(text: &str) -> Result<Vec<Tok<'_>>, char> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let tok = match c {
            _ if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'(' => Tok::Open,
            b')' => Tok::Close,
            b'!' => Tok::Not,
            b'\'' => Tok::Post,
            b'^' => Tok::Xor,
            b'&' | b'*' => Tok::And,
            b'|' | b'+' => Tok::Or,
            _ if is_word_byte(c) => {
                let start = i;
                while i < b.len() && is_word_byte(b[i]) {
                    i += 1;
                }
                out.push(Tok::Word(&text[start..i]));
                continue;
            }
            _ => return Err(text[i..].chars().next().unwrap_or('?')),
        };
        out.push(tok);
        i += 1;
    }
    Ok(out)
}

struct Builder {
    ops: Vec<Op>,
    vals: Vec<(Expr, u32)>,
}

impl Builder {
    fn push(&mut self, e: Expr, depth: u32) -> Result<(), &'static str> {
        if depth > MAX_EXPR_DEPTH {
            return Err("expression is nested too deeply");
        }
        self.vals.push((e, depth));
        Ok(())
    }

    /// Applies the operator `op` to the top of the value stack.
    fn apply(&mut self, op: Op) -> Result<(), &'static str> {
        let (a, da) = self.vals.pop().ok_or("missing operand")?;
        if op == Op::Not {
            return self.push(Expr::Not(Box::new(a)), da + 1);
        }
        let (b, db) = self.vals.pop().ok_or("missing operand")?;
        let (a, b) = (Box::new(b), Box::new(a));
        let e = match op {
            Op::Xor => Expr::Xor(a, b),
            Op::And => Expr::And(a, b),
            Op::Or => Expr::Or(a, b),
            Op::Open | Op::Not => return Err("missing operand"),
        };
        self.push(e, da.max(db) + 1)
    }

    /// Pops and applies every operator that binds at least as tightly as `op`.
    fn reduce_for(&mut self, op: Op) -> Result<(), &'static str> {
        while let Some(&top) = self.ops.last() {
            if top == Op::Open || top.prec() < op.prec() {
                break;
            }
            self.ops.pop();
            self.apply(top)?;
        }
        Ok(())
    }
}

fn build(toks: &[Tok<'_>]) -> Result<Expr, &'static str> {
    let mut b = Builder {
        ops: Vec::new(),
        vals: Vec::new(),
    };
    // True after an operand or a closing parenthesis.
    let mut after_operand = false;
    for &t in toks {
        // Juxtaposition: an operand start right after an operand is an implicit AND.
        if after_operand && matches!(t, Tok::Word(_) | Tok::Open | Tok::Not) {
            b.reduce_for(Op::And)?;
            b.ops.push(Op::And);
            after_operand = false;
        }
        match t {
            Tok::Word(w) => {
                if after_operand {
                    return Err("missing operator");
                }
                let e = match w {
                    "0" => Expr::Const(false),
                    "1" => Expr::Const(true),
                    _ => Expr::Var(w.to_owned()),
                };
                b.push(e, 1)?;
                after_operand = true;
            }
            Tok::Open => {
                b.ops.push(Op::Open);
            }
            Tok::Not => b.ops.push(Op::Not),
            Tok::Close => {
                if !after_operand {
                    return Err("missing operand");
                }
                loop {
                    match b.ops.pop() {
                        Some(Op::Open) => break,
                        Some(op) => b.apply(op)?,
                        None => return Err("unmatched `)`"),
                    }
                }
            }
            Tok::Post => {
                if !after_operand {
                    return Err("`'` without an operand");
                }
                b.apply(Op::Not)?;
            }
            Tok::Xor | Tok::And | Tok::Or => {
                if !after_operand {
                    return Err("missing operand");
                }
                let op = match t {
                    Tok::Xor => Op::Xor,
                    Tok::And => Op::And,
                    _ => Op::Or,
                };
                b.reduce_for(op)?;
                b.ops.push(op);
                after_operand = false;
            }
        }
    }
    if !after_operand {
        return Err("missing operand");
    }
    while let Some(op) = b.ops.pop() {
        if op == Op::Open {
            return Err("unmatched `(`");
        }
        b.apply(op)?;
    }
    match (b.vals.pop(), b.vals.is_empty()) {
        (Some((e, _)), true) => Ok(e),
        _ => Err("missing operator"),
    }
}

/// Parses a function expression. Precedence, high to low: postfix `'`, prefix `!`, `^`,
/// `&` / `*` / juxtaposition, `|` / `+`.
///
/// # Errors
///
/// Returns `LIB0008` located at `span` in `file`.
pub fn parse(text: &str, span: Span, file: &str) -> Result<Expr, Diagnostic> {
    let fail = |why: String| {
        Diagnostic::error(LIB0008, format!("bad function expression `{text}`: {why}"))
            .at(span.loc(file))
    };
    let toks = lex(text).map_err(|c| fail(format!("unexpected character `{c}`")))?;
    build(&toks).map_err(|why| fail(why.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::unnecessary_box_returns)]
    fn v(s: &str) -> Box<Expr> {
        Box::new(Expr::Var(s.into()))
    }

    fn p(s: &str) -> Result<Expr, Diagnostic> {
        parse(s, Span { start: 0, end: 0 }, "t.lib")
    }

    #[test]
    fn expr_precedence() {
        let not = |e: Box<Expr>| Box::new(Expr::Not(e));
        assert_eq!(
            p("A | B & !C'").unwrap(),
            Expr::Or(v("A"), Box::new(Expr::And(v("B"), not(not(v("C"))))))
        );
        assert_eq!(
            p("A B + C").unwrap(),
            Expr::Or(Box::new(Expr::And(v("A"), v("B"))), v("C"))
        );
        assert_eq!(
            p("A ^ B & C").unwrap(),
            Expr::And(Box::new(Expr::Xor(v("A"), v("B"))), v("C"))
        );
        assert_eq!(p("(A").unwrap_err().code, LIB0008);
    }

    #[test]
    fn expr_more_forms() {
        assert_eq!(p("1").unwrap(), Expr::Const(true));
        assert_eq!(p("A*B").unwrap(), Expr::And(v("A"), v("B")));
        assert_eq!(
            p("!(A+B)").unwrap(),
            Expr::Not(Box::new(Expr::Or(v("A"), v("B"))))
        );
        assert_eq!(p("(A)(B)").unwrap(), Expr::And(v("A"), v("B")));
        assert_eq!(p("D[0] & D[1]").unwrap(), Expr::And(v("D[0]"), v("D[1]")));
        for bad in ["", "A |", "| A", "A)", "()", "A B )", "A # B", "'A"] {
            assert_eq!(p(bad).unwrap_err().code, LIB0008, "{bad:?}");
        }
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let s = format!("{}A{}", "(".repeat(100_000), ")".repeat(100_000));
        assert!(p(&s).is_ok());
        let s = format!("{}A", "!".repeat(100_000));
        assert_eq!(p(&s).unwrap_err().code, LIB0008);
        let s = vec!["A"; 100_000].join("|");
        assert_eq!(p(&s).unwrap_err().code, LIB0008);
    }
}
