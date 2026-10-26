//! The structural Verilog model. Names are the unescaped text; every span is a byte range in
//! the file passed to [`crate::verilog::read()`].

use crate::Spanned;

/// The modules of one file, in source order.
#[derive(Clone, Debug, PartialEq)]
pub struct Netlist {
    /// The modules.
    pub modules: Vec<Module>,
}

/// One `module`.
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    /// The module name.
    pub name: Spanned<String>,
    /// The port names in header order.
    pub ports: Vec<Spanned<String>>,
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
    pub names: Vec<Spanned<String>>,
}

/// A module instance.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// The module or cell name.
    pub master: Spanned<String>,
    /// The instance name.
    pub name: Spanned<String>,
    /// The connections.
    pub conns: Conns,
}

/// The connections of an instance.
#[derive(Clone, Debug, PartialEq)]
pub enum Conns {
    /// `.pin(expr)`; `None` for an explicit `.pin()`.
    Named(Vec<(Spanned<String>, Option<Expr>)>),
    /// `(a, b, c)`; `None` for an empty position.
    Ordered(Vec<Option<Expr>>),
}

/// A connection or `assign` operand.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// A net, a bit or a part of a net.
    Ref {
        /// The net name.
        name: Spanned<String>,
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
