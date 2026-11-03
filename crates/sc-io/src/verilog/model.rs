//! The structural Verilog model. It borrows the file passed to [`crate::verilog::read()`]:
//! a name is the span of its token, and every span is a byte range in that file.

use crate::{Span, Spanned};

/// A simple or escaped identifier: the span of its token in the source. The span of an
/// escaped identifier includes the backslash; its text does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name {
    /// Where the token is.
    pub span: Span,
}

impl Name {
    /// The text of the name in `src`, the file it was read from: the token without the
    /// backslash of an escaped identifier. The scanner accepts only valid UTF-8 names, so the
    /// text is empty only for a span outside `src`.
    #[must_use]
    pub fn text(self, src: &[u8]) -> &str {
        let b = src
            .get(self.span.start as usize..self.span.end as usize)
            .unwrap_or_default();
        let b = b.strip_prefix(b"\\").unwrap_or(b);
        std::str::from_utf8(b).unwrap_or_default()
    }
}

/// The modules of one file, in source order.
#[derive(Clone, Debug, PartialEq)]
pub struct Netlist<'a> {
    /// The modules.
    pub modules: Vec<Module<'a>>,
}

/// One `module`.
#[derive(Clone, Debug, PartialEq)]
pub struct Module<'a> {
    /// The source bytes the names point into.
    pub src: &'a [u8],
    /// The module name.
    pub name: Name,
    /// The port names in header order.
    pub ports: Vec<Name>,
    /// The port and net declarations in source order.
    pub decls: Vec<Decl>,
    /// The instances in source order.
    pub insts: Vec<Instance>,
    /// The `assign` statements and net declaration assignments in source order.
    pub assigns: Vec<Assign>,
    /// True when `` `default_nettype none `` was in effect at the `module` keyword.
    pub nettype_none: bool,
    /// The file name the module was read from.
    pub file: String,
}

impl<'a> Module<'a> {
    /// The text of `n`, a name of this module.
    #[must_use]
    pub fn text(&self, n: Name) -> &'a str {
        n.text(self.src)
    }
}

/// What a declaration declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclKind {
    /// An input port.
    Input,
    /// An output port.
    Output,
    /// A bidirectional port.
    Inout,
    /// A net (`wire` or `tri`).
    Wire,
    /// A net tied to 0.
    Supply0,
    /// A net tied to 1.
    Supply1,
}

/// A declaration of one or more names with one kind and range.
#[derive(Clone, Debug, PartialEq)]
pub struct Decl {
    /// What is declared.
    pub kind: DeclKind,
    /// The `[msb:lsb]` bounds, or `None` for a scalar.
    pub range: Option<(i32, i32)>,
    /// The declared names.
    pub names: Vec<Name>,
}

/// A module instance.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// The module or cell name.
    pub master: Name,
    /// The instance name.
    pub name: Name,
    /// The connections.
    pub conns: Conns,
}

/// The connections of an instance.
#[derive(Clone, Debug, PartialEq)]
pub enum Conns {
    /// `.pin(expr)`; `None` for an explicit `.pin()`.
    Named(Vec<(Name, Option<Expr>)>),
    /// `(a, b, c)`; `None` for an empty position.
    Ordered(Vec<Option<Expr>>),
}

/// A connection or `assign` operand.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// A net, a bit or a part of a net.
    Ref {
        /// The net name.
        name: Name,
        /// The select, if any.
        sel: Option<Sel>,
    },
    /// A sized constant, most significant bit first.
    Const(Spanned<Vec<Bit>>),
    /// `{a, b}`, most significant element first.
    Concat(Vec<Expr>),
    /// `{n{a, b}}`.
    Repl(u32, Vec<Expr>),
}

/// A select on a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sel {
    /// `[i]`.
    Bit(i32),
    /// `[msb:lsb]`.
    Part(i32, i32),
}

/// One bit of a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bit {
    /// 0.
    Zero,
    /// 1.
    One,
    /// Unknown.
    X,
    /// High impedance.
    Z,
}

/// `lhs = rhs`.
#[derive(Clone, Debug, PartialEq)]
pub struct Assign {
    /// The driven side.
    pub lhs: Expr,
    /// The driving side.
    pub rhs: Expr,
}
