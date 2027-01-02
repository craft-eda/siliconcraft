//! The Liberty `when` condition of an arc as an SDF path condition.
//!
//! The input is a Liberty Boolean expression (Reference Manual R-2020.09, p. 320 and the
//! function syntax): names, `0` and `1`, `!` before and `'` after an operand, `^`, `&` or `*` or
//! a space for AND, `|` or `+` for OR, with the precedence, high to low, `'` and `!`, `^`, AND,
//! OR (the order `craft-liberty` reads). The output is a `conditional_port_expr` of IEEE Std
//! 1497-2001 A.1.5 (p. 73): `!` for a negation, `&&` and `||` and `^` between operands, every
//! operand that is itself a binary expression in parentheses, the constants `1'b1` and `1'b0`.
//! A simulator matches the text to the condition of a specify path of its cell model (IEEE Std
//! 1800-2023 Clause 32, p. 925), and 1497 5.4.7 (p. 30) leaves the comparison to the annotator,
//! so a library that wants an exact match gives `sdf_cond`, which is written as it stands.

/// A parsed expression.
#[derive(Debug, PartialEq, Eq)]
enum Expr {
    Const(bool),
    Var(String),
    Not(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Xor(Box<Expr>, Box<Expr>),
}

#[derive(Debug, PartialEq, Eq, Clone)]
enum Tok {
    Word(String),
    Open,
    Close,
    Not,
    Post,
    Xor,
    And,
    Or,
}

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'[' | b']' | b'.' | b'$')
}

fn lex(text: &str) -> Result<Vec<Tok>, String> {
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
            _ if word_byte(c) => {
                let start = i;
                while i < b.len() && word_byte(b[i]) {
                    i += 1;
                }
                out.push(Tok::Word(text[start..i].to_owned()));
                continue;
            }
            _ => {
                let ch = text[i..].chars().next().unwrap_or('?');
                return Err(format!("unexpected character `{ch}`"));
            }
        };
        out.push(tok);
        i += 1;
    }
    Ok(out)
}

/// The deepest nesting accepted, so that the recursion stays within the stack.
const DEPTH: u32 = 200;

struct Parser {
    toks: Vec<Tok>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }

    fn or(&mut self, depth: u32) -> Result<Expr, String> {
        let mut parts = vec![self.and(depth)?];
        while self.peek() == Some(&Tok::Or) {
            self.at += 1;
            parts.push(self.and(depth)?);
        }
        Ok(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Expr::Or(parts)
        })
    }

    fn and(&mut self, depth: u32) -> Result<Expr, String> {
        let mut parts = vec![self.xor(depth)?];
        loop {
            match self.peek() {
                Some(Tok::And) => self.at += 1,
                // Juxtaposition is an AND.
                Some(Tok::Word(_) | Tok::Open | Tok::Not) => {}
                _ => break,
            }
            parts.push(self.xor(depth)?);
        }
        Ok(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Expr::And(parts)
        })
    }

    fn xor(&mut self, depth: u32) -> Result<Expr, String> {
        let mut left = self.unary(depth)?;
        while self.peek() == Some(&Tok::Xor) {
            self.at += 1;
            let right = self.unary(depth)?;
            left = Expr::Xor(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self, depth: u32) -> Result<Expr, String> {
        if depth > DEPTH {
            return Err("the expression is nested too deeply".to_owned());
        }
        let mut e = match self.peek().cloned() {
            Some(Tok::Not) => {
                self.at += 1;
                Expr::Not(Box::new(self.unary(depth + 1)?))
            }
            Some(Tok::Open) => {
                self.at += 1;
                let inner = self.or(depth + 1)?;
                if self.peek() != Some(&Tok::Close) {
                    return Err("unmatched `(`".to_owned());
                }
                self.at += 1;
                inner
            }
            Some(Tok::Word(w)) => {
                self.at += 1;
                match w.as_str() {
                    "0" => Expr::Const(false),
                    "1" => Expr::Const(true),
                    _ => Expr::Var(w),
                }
            }
            _ => return Err("missing operand".to_owned()),
        };
        while self.peek() == Some(&Tok::Post) {
            self.at += 1;
            e = Expr::Not(Box::new(e));
        }
        Ok(e)
    }
}

fn parse(text: &str) -> Result<Expr, String> {
    let mut p = Parser {
        toks: lex(text)?,
        at: 0,
    };
    let e = p.or(0)?;
    match p.peek() {
        None => Ok(e),
        Some(Tok::Close) => Err("unmatched `)`".to_owned()),
        Some(_) => Err("missing operator".to_owned()),
    }
}

fn emit(e: &Expr, pin: &dyn Fn(&str) -> String, top: bool, out: &mut String) {
    let binary = matches!(e, Expr::And(_) | Expr::Or(_) | Expr::Xor(..));
    if binary && !top {
        out.push('(');
    }
    match e {
        Expr::Const(true) => out.push_str("1'b1"),
        Expr::Const(false) => out.push_str("1'b0"),
        Expr::Var(v) => out.push_str(&pin(v)),
        Expr::Not(x) => {
            out.push('!');
            if matches!(**x, Expr::Var(_) | Expr::Const(_)) {
                emit(x, pin, true, out);
            } else {
                out.push('(');
                emit(x, pin, true, out);
                out.push(')');
            }
        }
        Expr::And(xs) | Expr::Or(xs) => {
            let op = if matches!(e, Expr::And(_)) {
                " && "
            } else {
                " || "
            };
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    out.push_str(op);
                }
                emit(x, pin, false, out);
            }
        }
        Expr::Xor(a, b) => {
            emit(a, pin, false, out);
            out.push_str(" ^ ");
            emit(b, pin, false, out);
        }
    }
    if binary && !top {
        out.push(')');
    }
}

/// The SDF path condition of the Liberty condition `when`; `pin` writes a pin name as the
/// netlist writer does.
///
/// # Errors
/// The reason, when `when` is not a Liberty Boolean expression.
pub(crate) fn when_to_sdf(when: &str, pin: &dyn Fn(&str) -> String) -> Result<String, String> {
    let e = parse(when)?;
    let mut out = String::new();
    emit(&e, pin, true, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(w: &str) -> Result<String, String> {
        when_to_sdf(w, &|n| n.to_owned())
    }

    #[test]
    fn liberty_forms_become_sdf_conditions() {
        assert_eq!(conv("SE").unwrap(), "SE");
        assert_eq!(conv("!SE").unwrap(), "!SE");
        assert_eq!(conv("SE'").unwrap(), "!SE");
        assert_eq!(conv("A & !B").unwrap(), "A && !B");
        assert_eq!(conv("A B").unwrap(), "A && B");
        assert_eq!(conv("A*B*C").unwrap(), "A && B && C");
        assert_eq!(conv("A | B & C").unwrap(), "A || (B && C)");
        assert_eq!(conv("(A | B) & C").unwrap(), "(A || B) && C");
        assert_eq!(conv("A ^ B").unwrap(), "A ^ B");
        assert_eq!(conv("!(A & B)").unwrap(), "!(A && B)");
        assert_eq!(conv("A + B").unwrap(), "A || B");
        assert_eq!(conv("1").unwrap(), "1'b1");
    }

    #[test]
    fn names_go_through_the_pin_function() {
        let up = when_to_sdf("a & !b", &|n| n.to_uppercase()).unwrap();
        assert_eq!(up, "A && !B");
    }

    #[test]
    fn bad_expressions_are_errors() {
        assert!(conv("A &").is_err());
        assert!(conv("(A").is_err());
        assert!(conv("A)").is_err());
        assert!(conv("A == 1").is_err());
        assert!(conv("").is_err());
    }
}
