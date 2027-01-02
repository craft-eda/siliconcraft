//! The slang exchange, version 1: the canonical JSON that the slang worker writes.
//!
//! The exchange holds the elaborated design in flat tables, with construct records for
//! anything outside the schema. [`read()`] takes the bytes of an untrusted worker, never
//! panics, and accepts only the canonical form. [`bundle`](bundle::bundle) builds the request
//! that the worker reads.
//!
//! - [`model`]: the types and their field order.
//! - [`read`](mod@read): parse, canonical check and [`check`](mod@check).
//! - [`check`](mod@check): index, width and reachability rules.
//! - [`mod@bundle`]: the request.

pub use craft_slang::bundle;
pub mod check;
pub mod model;
pub mod read;

pub use check::check;
pub use model::{Exchange, FORMAT, MAX_EXCHANGE_BYTES, VERSION};
pub use read::{read, write};

/// A builder of valid exchanges for tests of this and other crates.
#[cfg(any(test, feature = "testing"))]
pub mod build {
    use super::check::check;
    use super::model::{
        Assign, BinOp, Edge, Event, Exchange, Expr, FORMAT, Inst, Module, Port, PortDir, Proc,
        ProcKind, Span, SrcFile, Stmt, Sub, SubArg, Timing, Type, UnaryOp, VERSION, Var, VarKind,
    };

    /// The `(value, x, z)` hex text of the initial value of a struct member.
    pub type InitText<'a> = (&'a str, &'a str, &'a str);

    /// Builds an [`Exchange`] with one source file, `test.sv` (file 0).
    #[derive(Debug)]
    pub struct ExBuilder {
        ex: Exchange,
    }

    impl Default for ExBuilder {
        fn default() -> Self {
            Self::new()
        }
    }

    /// The span that builder nodes carry: bytes 0 to 0 of file 0.
    #[must_use]
    pub const fn span() -> Span {
        Span {
            file: 0,
            start: 0,
            end: 0,
        }
    }

    impl ExBuilder {
        /// An empty exchange with the file `test.sv`.
        #[must_use]
        pub fn new() -> Self {
            Self {
                ex: Exchange {
                    format: FORMAT.to_owned(),
                    version: VERSION,
                    slang: "slang-test".to_owned(),
                    files: vec![SrcFile {
                        path: "test.sv".to_owned(),
                    }],
                    diags: Vec::new(),
                    constructs: Vec::new(),
                    types: Vec::new(),
                    modules: Vec::new(),
                    top: Vec::new(),
                },
            }
        }

        /// The index of the packed type with these properties; it is added once.
        ///
        /// # Panics
        /// Panics when there are more than `u32::MAX` types.
        pub fn bits(&mut self, width: u32, signed: bool, four_state: bool) -> u32 {
            self.bits_declared(width, signed, four_state, &[])
        }

        /// As [`ExBuilder::bits`], with the declared packed dimensions, outermost first, each
        /// as the left and the right bound.
        ///
        /// # Panics
        /// Panics when there are more than `u32::MAX` types.
        pub fn bits_declared(
            &mut self,
            width: u32,
            signed: bool,
            four_state: bool,
            packed: &[[i32; 2]],
        ) -> u32 {
            let t = Type::Bits {
                width,
                signed,
                four_state,
                packed: packed.to_vec(),
            };
            let i = self
                .ex
                .types
                .iter()
                .position(|x| *x == t)
                .unwrap_or_else(|| {
                    self.ex.types.push(t);
                    self.ex.types.len() - 1
                });
            u32::try_from(i).unwrap_or_else(|_| panic!("too many types"))
        }

        /// An unpacked array type of `elem` with bounds `left` and `right`.
        ///
        /// # Panics
        /// Panics when there are more than `u32::MAX` types.
        pub fn array(&mut self, elem: u32, left: i32, right: i32) -> u32 {
            self.ex.types.push(Type::Array { elem, left, right });
            idx(self.ex.types.len() - 1)
        }

        /// An unpacked struct type with the fields `(name, type)` in order.
        ///
        /// # Panics
        /// Panics when there are more than `u32::MAX` types.
        pub fn struct_type(&mut self, fields: &[(&str, u32)]) -> u32 {
            self.ex.types.push(Type::Struct {
                fields: fields
                    .iter()
                    .map(|(n, t)| super::model::Field {
                        name: (*n).to_owned(),
                        ty: *t,
                        init: None,
                    })
                    .collect(),
            });
            idx(self.ex.types.len() - 1)
        }

        /// An unpacked struct type with the fields `(name, type, initial value)` in order. An
        /// initial value is `(value, x, z)` in hex, as in a `const` node.
        ///
        /// # Panics
        /// Panics when there are more than `u32::MAX` types.
        pub fn struct_type_init(&mut self, fields: &[(&str, u32, Option<InitText>)]) -> u32 {
            self.ex.types.push(Type::Struct {
                fields: fields
                    .iter()
                    .map(|(n, t, i)| super::model::Field {
                        name: (*n).to_owned(),
                        ty: *t,
                        init: i.map(|(v, x, z)| super::model::FieldInit {
                            value: v.to_owned(),
                            x: x.to_owned(),
                            z: z.to_owned(),
                        }),
                    })
                    .collect(),
            });
            idx(self.ex.types.len() - 1)
        }

        /// Adds a source file and returns its index.
        pub fn file(&mut self, path: &str) -> u32 {
            self.ex.files.push(SrcFile {
                path: path.to_owned(),
            });
            idx(self.ex.files.len() - 1)
        }

        /// Adds a construct record and returns its index.
        pub fn construct(&mut self, context: &str, name: &str, span: Span) -> u32 {
            self.ex.constructs.push(super::model::ConstructUse {
                context: context.to_owned(),
                name: name.to_owned(),
                span,
            });
            idx(self.ex.constructs.len() - 1)
        }

        /// Starts a module named `def`; [`ModBuilder::done`] adds it.
        pub fn module(&mut self, def: &str) -> ModBuilder<'_> {
            ModBuilder {
                ex: self,
                m: Module {
                    def: def.to_owned(),
                    params: Vec::new(),
                    span: span(),
                    ports: Vec::new(),
                    vars: Vec::new(),
                    exprs: Vec::new(),
                    stmts: Vec::new(),
                    assigns: Vec::new(),
                    procs: Vec::new(),
                    insts: Vec::new(),
                    subs: Vec::new(),
                },
                pending: Vec::new(),
            }
        }

        /// Sets the top modules and returns the exchange, checked.
        ///
        /// # Panics
        /// Panics when the exchange does not pass [`check`].
        #[must_use]
        pub fn finish(mut self, top: &[u32]) -> Exchange {
            self.ex.top = top.to_vec();
            if let Err(d) = check(&self.ex) {
                panic!(
                    "the built exchange is not valid: {}: {}",
                    d.code().as_str(),
                    d.message
                );
            }
            self.ex
        }
    }

    fn idx(len: usize) -> u32 {
        u32::try_from(len).unwrap_or_else(|_| panic!("table too large"))
    }

    /// Builds one module. Methods that add a node return its index in its table.
    #[derive(Debug)]
    pub struct ModBuilder<'a> {
        ex: &'a mut ExBuilder,
        m: Module,
        /// The local variables made since the last procedure or subroutine: the next one
        /// declares them with `local` statements at the top of its body, as the worker does.
        pending: Vec<u32>,
    }

    impl ModBuilder<'_> {
        fn push_expr(&mut self, e: Expr) -> u32 {
            self.m.exprs.push(e);
            idx(self.m.exprs.len() - 1)
        }

        fn push_stmt(&mut self, s: Stmt) -> u32 {
            self.m.stmts.push(s);
            idx(self.m.stmts.len() - 1)
        }

        /// The index of the packed type with these properties; it is added once.
        pub fn bits(&mut self, width: u32, signed: bool, four_state: bool) -> u32 {
            self.ex.bits(width, signed, four_state)
        }

        /// Adds any expression and returns its index.
        pub fn expr(&mut self, e: Expr) -> u32 {
            self.push_expr(e)
        }

        /// The type of expression `e`.
        ///
        /// # Panics
        /// Panics when `e` is not an expression of this module.
        #[must_use]
        pub fn ty_of(&self, e: u32) -> u32 {
            super::check::expr_ty(&self.m.exprs[e as usize])
        }

        /// Adds a variable of any kind. A variable of kind `local` is declared at the top of
        /// the next procedure or subroutine that is added, unless that one has it as argument
        /// or result.
        pub fn var(&mut self, name: &str, kind: VarKind, ty: u32) -> u32 {
            if kind == VarKind::Local {
                self.pending.push(idx(self.m.vars.len()));
            }
            self.m.vars.push(Var {
                name: name.to_owned(),
                kind,
                ty,
                init: None,
                keep: false,
                span: span(),
            });
            idx(self.m.vars.len() - 1)
        }

        /// Sets the `keep` flag of `var`: its declaration carries `(* keep *)`.
        ///
        /// # Panics
        /// Panics when `var` is not a variable of this module.
        pub fn set_keep(&mut self, var: u32) {
            self.m.vars[var as usize].keep = true;
        }

        /// Sets the initial value of `var` to the expression `init`.
        ///
        /// # Panics
        /// Panics when `var` is not a variable of this module.
        pub fn set_init(&mut self, var: u32, init: u32) {
            self.m.vars[var as usize].init = Some(init);
        }

        /// Adds an input port and its wire; returns the variable.
        pub fn input(&mut self, name: &str, ty: u32) -> u32 {
            self.port(name, PortDir::In, ty)
        }

        /// Adds an output port and its wire; returns the variable.
        pub fn output(&mut self, name: &str, ty: u32) -> u32 {
            self.port(name, PortDir::Out, ty)
        }

        /// Adds an inout port and its wire; returns the variable.
        pub fn inout(&mut self, name: &str, ty: u32) -> u32 {
            self.port(name, PortDir::InOut, ty)
        }

        fn port(&mut self, name: &str, dir: PortDir, ty: u32) -> u32 {
            let var = self.var(name, VarKind::Wire, ty);
            self.m.ports.push(Port {
                name: name.to_owned(),
                dir,
                var,
            });
            var
        }

        /// A constant of type `ty` from lower-case hex `value`.
        pub fn konst(&mut self, ty: u32, value: &str) -> u32 {
            self.xconst(ty, value, "0", "0")
        }

        /// A constant with x and z masks.
        pub fn xconst(&mut self, ty: u32, value: &str, x: &str, z: &str) -> u32 {
            self.push_expr(Expr::Const {
                value: value.to_owned(),
                x: x.to_owned(),
                z: z.to_owned(),
                ty,
                span: span(),
            })
        }

        /// A read of `var`.
        pub fn refv(&mut self, var: u32) -> u32 {
            let ty = self.m.vars[var as usize].ty;
            self.push_expr(Expr::Ref {
                var,
                ty,
                span: span(),
            })
        }

        /// A unary operation; reductions and `lnot` give a one-bit unsigned result.
        pub fn unary(&mut self, op: UnaryOp, a: u32) -> u32 {
            let ty = match op {
                UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not => self.ty_of(a),
                _ => self.ex.bits(1, false, false),
            };
            self.push_expr(Expr::Unary {
                op,
                a,
                ty,
                span: span(),
            })
        }

        /// A binary operation; compares and logical operators give a one-bit unsigned
        /// result, the others the type of `a`.
        pub fn binary(&mut self, op: BinOp, a: u32, b: u32) -> u32 {
            let ty = match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Ceq
                | BinOp::Cne
                | BinOp::Weq
                | BinOp::Wne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::Land
                | BinOp::Lor
                | BinOp::Limp
                | BinOp::Leqv => self.ex.bits(1, false, false),
                _ => self.ty_of(a),
            };
            self.push_expr(Expr::Binary {
                op,
                a,
                b,
                ty,
                span: span(),
            })
        }

        /// A conditional with the type of `a`.
        pub fn cond(&mut self, c: u32, a: u32, b: u32) -> u32 {
            let ty = self.ty_of(a);
            self.push_expr(Expr::Cond {
                c,
                a,
                b,
                ty,
                span: span(),
            })
        }

        /// A continuous assignment.
        pub fn assign(&mut self, lhs: u32, rhs: u32) -> u32 {
            self.m.assigns.push(Assign {
                lhs,
                rhs,
                span: span(),
            });
            idx(self.m.assigns.len() - 1)
        }

        /// An assignment statement; returns the statement.
        pub fn stmt_assign(&mut self, lhs: u32, rhs: u32, nonblocking: bool) -> u32 {
            let ty = self.ty_of(lhs);
            let e = self.push_expr(Expr::Assign {
                lhs,
                rhs,
                nonblocking,
                op: None,
                ty,
                span: span(),
            });
            self.push_stmt(Stmt::Expr { e, span: span() })
        }

        /// A `begin ... end` block.
        pub fn stmt_block(&mut self, items: &[u32]) -> u32 {
            self.push_stmt(Stmt::Block {
                items: items.to_vec(),
                span: span(),
            })
        }

        /// An `if` statement without a violation check.
        pub fn stmt_if(&mut self, cond: u32, then_: u32, else_: Option<u32>) -> u32 {
            self.push_stmt(Stmt::If {
                cond,
                then_,
                else_,
                check: super::model::Check::None,
                span: span(),
            })
        }

        /// `body` after a `local` statement for each pending local variable of `skip`'s
        /// complement.
        fn declared(&mut self, body: u32, skip: &[u32]) -> u32 {
            let vars: Vec<u32> = std::mem::take(&mut self.pending)
                .into_iter()
                .filter(|v| !skip.contains(v))
                .collect();
            if vars.is_empty() {
                return body;
            }
            let mut items: Vec<u32> = vars
                .into_iter()
                .map(|var| {
                    self.push_stmt(Stmt::Local {
                        var,
                        init: None,
                        span: span(),
                    })
                })
                .collect();
            items.push(body);
            self.push_stmt(Stmt::Block {
                items,
                span: span(),
            })
        }

        fn proc(&mut self, kind: ProcKind, timing: Timing, body: u32) -> u32 {
            let body = self.declared(body, &[]);
            self.m.procs.push(Proc {
                kind,
                timing,
                body,
                span: span(),
            });
            idx(self.m.procs.len() - 1)
        }

        /// An `always_comb` procedure.
        pub fn proc_comb(&mut self, body: u32) -> u32 {
            self.proc(ProcKind::AlwaysComb, Timing::Implicit, body)
        }

        /// An `always_ff` procedure on one clock event.
        pub fn proc_ff(&mut self, edge: Edge, clk: u32, body: u32) -> u32 {
            let events = vec![Event { edge, expr: clk }];
            self.proc(ProcKind::AlwaysFf, Timing::Events { events }, body)
        }

        /// An `always_latch` procedure.
        pub fn proc_latch(&mut self, body: u32) -> u32 {
            self.proc(ProcKind::AlwaysLatch, Timing::Implicit, body)
        }

        /// A procedure of any kind and timing control.
        pub fn proc_with(&mut self, kind: ProcKind, timing: Timing, body: u32) -> u32 {
            self.proc(kind, timing, body)
        }

        /// A procedure of `kind` on the events `(edge, expression)`.
        pub fn proc_events(&mut self, kind: ProcKind, events: &[(Edge, u32)], body: u32) -> u32 {
            let events = events
                .iter()
                .map(|(edge, expr)| Event {
                    edge: *edge,
                    expr: *expr,
                })
                .collect();
            self.proc(kind, Timing::Events { events }, body)
        }

        /// Adds any statement and returns its index.
        pub fn stmt(&mut self, s: Stmt) -> u32 {
            self.push_stmt(s)
        }

        /// A subroutine: the implicit return variable (if any), the arguments `(direction,
        /// variable)` and the body. Returns its index in `subs`.
        pub fn sub(
            &mut self,
            name: &str,
            ret: Option<u32>,
            args: &[(PortDir, u32)],
            body: u32,
        ) -> u32 {
            let skip: Vec<u32> = args.iter().map(|a| a.1).chain(ret).collect();
            let body = self.declared(body, &skip);
            self.m.subs.push(Sub {
                name: name.to_owned(),
                ret,
                args: args
                    .iter()
                    .map(|(dir, var)| SubArg {
                        dir: *dir,
                        var: *var,
                    })
                    .collect(),
                body,
                statics: Vec::new(),
                span: span(),
            });
            idx(self.m.subs.len() - 1)
        }

        /// An instance of the earlier module `module`.
        pub fn inst(&mut self, name: &str, module: u32, conns: &[Option<u32>]) -> u32 {
            self.m.insts.push(Inst {
                name: name.to_owned(),
                module: Some(module),
                library_cell: None,
                conn_names: Vec::new(),
                conns: conns.to_vec(),
                span: span(),
            });
            idx(self.m.insts.len() - 1)
        }

        /// An instance of the library cell `cell`, with the connections `(port, expression)`.
        pub fn inst_library(
            &mut self,
            name: &str,
            cell: &str,
            conns: &[(&str, Option<u32>)],
        ) -> u32 {
            self.m.insts.push(Inst {
                name: name.to_owned(),
                module: None,
                library_cell: Some(cell.to_owned()),
                conn_names: conns.iter().map(|c| c.0.to_owned()).collect(),
                conns: conns.iter().map(|c| c.1).collect(),
                span: span(),
            });
            idx(self.m.insts.len() - 1)
        }

        /// Adds the module to the exchange and returns its index.
        #[allow(clippy::must_use_candidate)]
        pub fn done(self) -> u32 {
            self.ex.ex.modules.push(self.m);
            idx(self.ex.ex.modules.len() - 1)
        }
    }
}

#[cfg(test)]
mod tests;
