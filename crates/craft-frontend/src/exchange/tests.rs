#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

use craft_api::diag::{Code, Diagnostic, Location, Severity};
use craft_worker::{Budgets, Exchange as _, Outcome, Response};
use proptest::prelude::*;

use super::build::{ExBuilder, span};
use super::bundle::{BundleInput, Compat, CompilationUnit, SLANG_LIMITS, SlangOptions, bundle};
use super::model::*;
use super::read::{read, read_limited, write};
use crate::codes;
use crate::sandbox::Sandbox;
use crate::slang::{SlangExchange, SlangInput};

fn err(bytes: &[u8]) -> Diagnostic {
    match read(bytes) {
        Err(d) => d,
        Ok(_) => panic!("the exchange was accepted"),
    }
}

/// Writes a mutated exchange; `write` does not check, so the value can break any rule.
fn mutated(f: impl FnOnce(&mut Exchange)) -> Vec<u8> {
    let mut ex = base();
    f(&mut ex);
    write(&ex)
}

/// Type indices of `base()`.
const I8: u32 = 0;
const I4: u32 = 1;

/// A valid exchange of one module, `top`: inputs `a` (i8, var 0) and `c` (i4, var 1), output
/// `y` (i8, var 2). Expressions: 0 and 1 read `a`, 2 adds them, 3 reads `c`, 4 shifts 2 by 3,
/// 5 reads `y`; the assignment is `y = 4`. Every expression has one parent.
fn base() -> Exchange {
    let mut b = ExBuilder::new();
    let i8t = b.bits(8, true, false);
    let i4t = b.bits(4, true, false);
    let mut m = b.module("top");
    let a = m.input("a", i8t);
    let c = m.input("c", i4t);
    let y = m.output("y", i8t);
    let ra = m.refv(a);
    let rb = m.refv(a);
    let sum = m.binary(BinOp::Add, ra, rb);
    let rc = m.refv(c);
    // The shift amount is self-determined: it may be narrower or wider than `a`.
    let sh = m.binary(BinOp::Shl, sum, rc);
    let ry = m.refv(y);
    m.assign(ry, sh);
    m.done();
    b.finish(&[0])
}

// ---- round trips ---------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Step {
    Const(u8, u8),
    Unary(u8, usize),
    Binary(u8, usize, usize),
    Cond(usize, usize, usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        (0u8..4, any::<u8>()).prop_map(|(w, v)| Step::Const(w, v)),
        (0u8..10, any::<usize>()).prop_map(|(o, a)| Step::Unary(o, a)),
        (0u8..28, any::<usize>(), any::<usize>()).prop_map(|(o, a, b)| Step::Binary(o, a, b)),
        (any::<usize>(), any::<usize>(), any::<usize>()).prop_map(|(c, a, b)| Step::Cond(c, a, b)),
    ]
}

const UNARY: [UnaryOp; 10] = [
    UnaryOp::Plus,
    UnaryOp::Neg,
    UnaryOp::Not,
    UnaryOp::AndR,
    UnaryOp::OrR,
    UnaryOp::XorR,
    UnaryOp::NandR,
    UnaryOp::NorR,
    UnaryOp::XnorR,
    UnaryOp::Lnot,
];

const BINARY: [BinOp; 28] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::Mod,
    BinOp::Pow,
    BinOp::And,
    BinOp::Or,
    BinOp::Xor,
    BinOp::Xnor,
    BinOp::Eq,
    BinOp::Ne,
    BinOp::Ceq,
    BinOp::Cne,
    BinOp::Weq,
    BinOp::Wne,
    BinOp::Lt,
    BinOp::Le,
    BinOp::Gt,
    BinOp::Ge,
    BinOp::Land,
    BinOp::Lor,
    BinOp::Limp,
    BinOp::Leqv,
    BinOp::Shl,
    BinOp::Shr,
    BinOp::Ashl,
    BinOp::Ashr,
];

/// Values of a module under construction, as (expression, width). Each value is used by at
/// most one parent, so a taken value leaves the pool.
struct Pool {
    vals: Vec<(u32, u32)>,
}

impl Pool {
    /// Takes a value by position, or a fresh read of `a` when the pool is empty.
    fn take(&mut self, m: &mut super::build::ModBuilder<'_>, a: u32, i: usize) -> (u32, u32) {
        if self.vals.is_empty() {
            return (m.refv(a), 8);
        }
        let n = self.vals.len();
        self.vals.swap_remove(i % n)
    }

    /// Takes a value of width `w`, or makes a constant of type `ty`.
    fn take_width(
        &mut self,
        m: &mut super::build::ModBuilder<'_>,
        (w, ty): (u32, u32),
        i: usize,
    ) -> u32 {
        let same: Vec<usize> = (0..self.vals.len())
            .filter(|k| self.vals[*k].1 == w)
            .collect();
        if same.is_empty() {
            return m.konst(ty, "1");
        }
        self.vals.swap_remove(same[i % same.len()]).0
    }
}

fn build_module(b: &mut ExBuilder, name: &str, steps: &[Step]) -> u32 {
    let widths = [1u32, 4, 8, 16];
    let ty: Vec<u32> = widths.iter().map(|w| b.bits(*w, false, false)).collect();
    let mut m = b.module(name);
    let a = m.input("a", ty[2]);
    let y = m.output("y", ty[2]);
    let mut pool = Pool { vals: Vec::new() };
    for s in steps {
        match *s {
            Step::Const(w, v) => {
                let w = usize::from(w);
                let mask = (1u32 << widths[w].min(8)) - 1;
                let e = m.konst(ty[w], &format!("{:x}", u32::from(v) & mask));
                pool.vals.push((e, widths[w]));
            }
            Step::Unary(o, i) => {
                let (e, w) = pool.take(&mut m, a, i);
                let op = UNARY[usize::from(o)];
                let r = m.unary(op, e);
                let keeps = matches!(op, UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not);
                pool.vals.push((r, if keeps { w } else { 1 }));
            }
            Step::Binary(o, i, j) => {
                let (lhs, wa) = pool.take(&mut m, a, i);
                let op = BINARY[usize::from(o)];
                let wt = widths.iter().position(|x| *x == wa).unwrap_or(0);
                let exempt = matches!(
                    op,
                    BinOp::Pow | BinOp::Shl | BinOp::Shr | BinOp::Ashl | BinOp::Ashr
                );
                let rhs = if exempt {
                    pool.take(&mut m, a, j).0
                } else {
                    pool.take_width(&mut m, (wa, ty[wt]), j)
                };
                let r = m.binary(op, lhs, rhs);
                let one = matches!(
                    op,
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
                        | BinOp::Leqv
                );
                pool.vals.push((r, if one { 1 } else { wa }));
            }
            Step::Cond(c, i, j) => {
                let (cnd, _) = pool.take(&mut m, a, c);
                let (lhs, wa) = pool.take(&mut m, a, i);
                let wt = widths.iter().position(|x| *x == wa).unwrap_or(0);
                let rhs = pool.take_width(&mut m, (wa, ty[wt]), j);
                pool.vals.push((m.cond(cnd, lhs, rhs), wa));
            }
        }
    }
    let ry = m.refv(y);
    let (last, _) = pool.take_width_or(&mut m, a);
    m.assign(ry, last);
    m.done()
}

impl Pool {
    /// A value of width 8 from the pool, or a fresh read of `a`.
    fn take_width_or(&mut self, m: &mut super::build::ModBuilder<'_>, a: u32) -> (u32, u32) {
        match self.vals.iter().position(|v| v.1 == 8) {
            Some(k) => self.vals.swap_remove(k),
            None => (m.refv(a), 8),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn builder_output_round_trips(
        modules in proptest::collection::vec(proptest::collection::vec(step(), 0..40), 1..4),
    ) {
        let mut b = ExBuilder::new();
        let tops: Vec<u32> = modules
            .iter()
            .enumerate()
            .map(|(i, steps)| build_module(&mut b, &format!("m{i}"), steps))
            .collect();
        let ex = b.finish(&tops);
        prop_assert_eq!(read(&write(&ex)), Ok(ex));
    }
}

/// Tables of one module that is built as trees: every `e` and `s` call adds a node.
#[derive(Default)]
struct Tables {
    exprs: Vec<Expr>,
    stmts: Vec<Stmt>,
}

const T8: u32 = 0;
const T1: u32 = 1;
const T16: u32 = 4;
const T4: u32 = 5;

impl Tables {
    fn e(&mut self, e: Expr) -> u32 {
        self.exprs.push(e);
        u32::try_from(self.exprs.len() - 1).unwrap_or(0)
    }
    fn s(&mut self, s: Stmt) -> u32 {
        self.stmts.push(s);
        u32::try_from(self.stmts.len() - 1).unwrap_or(0)
    }
    /// A fresh read of variable `var`.
    fn r(&mut self, var: u32, ty: u32) -> u32 {
        self.e(Expr::Ref {
            var,
            ty,
            span: span(),
        })
    }
    /// A fresh read of variable 0, a width 8 value.
    fn r0(&mut self) -> u32 {
        self.r(0, T8)
    }
    fn leaf(&mut self) -> u32 {
        self.s(Stmt::Empty { span: span() })
    }
    fn assign(&mut self) -> u32 {
        let (lhs, rhs) = (self.r0(), self.r0());
        self.e(Expr::Assign {
            lhs,
            rhs,
            nonblocking: true,
            op: Some(BinOp::Add),
            ty: T8,
            span: span(),
        })
    }
}

/// One module that holds every kind of expression and statement.
fn every_kind() -> Exchange {
    let sp = span();
    let mut t = Tables::default();
    let c0 = t.e(Expr::Const {
        value: "ff".into(),
        x: "0".into(),
        z: "0".into(),
        ty: T8,
        span: sp,
    });
    let _ = c0;
    let a = t.r0();
    t.e(Expr::Unary {
        op: UnaryOp::AndR,
        a,
        ty: T1,
        span: sp,
    });
    let (a, b) = (t.r0(), t.r0());
    t.e(Expr::Binary {
        op: BinOp::Add,
        a,
        b,
        ty: T8,
        span: sp,
    });
    let (c, a, b) = (t.r0(), t.r0(), t.r0());
    t.e(Expr::Cond {
        c,
        a,
        b,
        ty: T8,
        span: sp,
    });
    let (a, lo, hi) = (t.r0(), t.r0(), t.r0());
    t.e(Expr::Inside {
        a,
        items: vec![InsideItem {
            lo: Some(lo),
            hi: Some(hi),
        }],
        ty: T1,
        span: sp,
    });
    let items = vec![t.r0(), t.r0()];
    t.e(Expr::Concat {
        items,
        ty: T16,
        span: sp,
    });
    let a = t.r0();
    t.e(Expr::Repl {
        count: 2,
        a,
        ty: T16,
        span: sp,
    });
    let a = t.r0();
    t.e(Expr::Reorder {
        a,
        block: 3,
        ty: T8,
        span: sp,
    });
    let a = t.r0();
    t.e(Expr::Conv {
        kind: ConvKind::Resize,
        a,
        ty: T1,
        span: sp,
    });
    let (base, index) = (t.r0(), t.r0());
    t.e(Expr::Index {
        base,
        index,
        left: 7,
        right: 0,
        elem: 1,
        ty: T1,
        span: sp,
    });
    let base = t.r0();
    t.e(Expr::Range {
        base,
        msb: 7,
        lsb: -1,
        left: 7,
        right: 0,
        elem: 1,
        ty: 6,
        span: sp,
    });
    for dir in [PartDir::Up, PartDir::Down] {
        let (base, start) = (t.r0(), t.r0());
        t.e(Expr::Part {
            base,
            start,
            width: 4,
            dir,
            left: 7,
            right: 0,
            elem: 1,
            ty: T4,
            span: sp,
        });
    }
    let base = t.r0();
    t.e(Expr::Member {
        base,
        lo: 4,
        width: 4,
        ty: T4,
        span: sp,
    });
    let base = t.r(1, 3);
    t.e(Expr::Field {
        base,
        index: 0,
        ty: T8,
        span: sp,
    });
    let args = vec![t.r0()];
    t.e(Expr::Call {
        sub: 0,
        args,
        ty: T8,
        span: sp,
    });
    let args = vec![t.r0()];
    t.e(Expr::Sys {
        name: "$countones".into(),
        args,
        ty: T8,
        span: sp,
    });
    let items = vec![t.r0()];
    t.e(Expr::Pattern {
        items,
        ty: T8,
        span: sp,
    });
    t.assign();
    t.e(Expr::Unsupported {
        use_: 0,
        ty: T8,
        span: sp,
    });

    t.leaf();
    t.s(Stmt::Break { span: sp });
    t.s(Stmt::Continue { span: sp });
    let e = t.assign();
    t.s(Stmt::Expr { e, span: sp });
    let init = Some(t.r0());
    t.s(Stmt::Local {
        var: 0,
        init,
        span: sp,
    });
    let items = vec![t.leaf(), t.leaf()];
    t.s(Stmt::Block { items, span: sp });
    let (cond, then_, else_) = (t.r0(), t.leaf(), Some(t.leaf()));
    t.s(Stmt::If {
        cond,
        then_,
        else_,
        check: Check::Unique,
        span: sp,
    });
    let (sel, m, body, default) = (t.r0(), t.r0(), t.leaf(), Some(t.leaf()));
    let items = vec![CaseItem {
        matches: vec![m],
        ranges: vec![],
        body,
    }];
    t.s(Stmt::Case {
        kind: CaseKind::Casez,
        check: Check::Priority,
        sel,
        items,
        default,
        span: sp,
    });
    let init = vec![t.leaf()];
    let (cond, step, body) = (Some(t.r0()), vec![t.assign()], t.leaf());
    t.s(Stmt::For {
        init,
        cond,
        step,
        body,
        span: sp,
    });
    let (count, body) = (t.r0(), t.leaf());
    t.s(Stmt::Repeat {
        count,
        body,
        span: sp,
    });
    let (cond, body) = (t.r0(), t.leaf());
    t.s(Stmt::While {
        cond,
        body,
        span: sp,
    });
    let (body, cond) = (t.leaf(), t.r0());
    t.s(Stmt::DoWhile {
        body,
        cond,
        span: sp,
    });
    let (array, body) = (t.r(2, 2), t.leaf());
    t.s(Stmt::Foreach {
        array,
        vars: vec![Some(0), None],
        body,
        span: sp,
    });
    let e = Some(t.r0());
    let ret = t.s(Stmt::Return { e, span: sp });
    t.s(Stmt::Return { e: None, span: sp });
    t.s(Stmt::Unsupported { use_: 0, span: sp });
    let items = vec![t.leaf()];
    let body = t.s(Stmt::Block { items, span: sp });
    let (ev1, ev2) = (t.r0(), t.r0());
    let (lhs, rhs) = (t.r0(), t.r0());
    let var_init = t.r0();

    let ty8 = |four_state| Type::Bits {
        width: 8,
        signed: false,
        four_state,
        packed: vec![],
    };
    let module = Module {
        def: "all".into(),
        params: vec![ParamValue {
            name: "W".into(),
            value: "8".into(),
        }],
        span: sp,
        ports: vec![Port {
            name: "a".into(),
            dir: PortDir::InOut,
            var: 0,
        }],
        vars: vec![
            Var {
                name: "a".into(),
                kind: VarKind::Local,
                ty: T8,
                init: None,
                keep: false,
                span: sp,
            },
            Var {
                name: "s".into(),
                kind: VarKind::Variable,
                ty: 3,
                init: Some(var_init),
                keep: false,
                span: sp,
            },
            Var {
                name: "m".into(),
                kind: VarKind::Tri,
                ty: 2,
                init: None,
                keep: false,
                span: sp,
            },
        ],
        exprs: t.exprs,
        stmts: t.stmts,
        assigns: vec![Assign { lhs, rhs, span: sp }],
        procs: vec![Proc {
            kind: ProcKind::AlwaysFf,
            timing: Timing::Events {
                events: vec![
                    Event {
                        edge: Edge::Neg,
                        expr: ev1,
                    },
                    Event {
                        edge: Edge::Any,
                        expr: ev2,
                    },
                ],
            },
            body,
            span: sp,
        }],
        insts: vec![],
        subs: vec![Sub {
            name: "f".into(),
            ret: Some(0),
            args: vec![SubArg {
                dir: PortDir::Out,
                var: 0,
            }],
            body: ret,
            statics: vec![],
            span: sp,
        }],
    };
    Exchange {
        format: FORMAT.into(),
        version: VERSION,
        slang: "slang-test".into(),
        files: vec![SrcFile {
            path: "t.sv".into(),
        }],
        diags: vec![SlangDiag {
            severity: DiagSeverity::Note,
            name: "n".into(),
            msg: "m".into(),
            span: Some(sp),
        }],
        constructs: vec![ConstructUse {
            context: "module".into(),
            name: "initial".into(),
            span: sp,
        }],
        types: vec![
            ty8(true),
            Type::Bits {
                width: 1,
                signed: false,
                four_state: false,
                packed: vec![],
            },
            Type::Array {
                elem: 0,
                left: -1,
                right: 2,
            },
            Type::Struct {
                fields: vec![Field {
                    name: "f".into(),
                    ty: 0,
                    init: Some(FieldInit {
                        value: "a5".into(),
                        x: "0".into(),
                        z: "0".into(),
                    }),
                }],
            },
            Type::Bits {
                width: 16,
                signed: false,
                four_state: false,
                packed: vec![],
            },
            Type::Bits {
                width: 4,
                signed: false,
                four_state: false,
                packed: vec![],
            },
            Type::Bits {
                width: 9,
                signed: true,
                four_state: false,
                packed: vec![],
            },
        ],
        modules: vec![module],
        top: vec![0],
    }
}

#[test]
fn every_kind_round_trips_with_its_tag() {
    let ex = every_kind();
    let bytes = write(&ex);
    let back = read(&bytes);
    assert_eq!(back.as_ref().err().map(|d| d.message.clone()), None);
    assert_eq!(back, Ok(ex));
    let s = String::from_utf8(bytes).unwrap_or_default();
    for tag in [
        "const",
        "ref",
        "unary",
        "binary",
        "cond",
        "inside",
        "concat",
        "repl",
        "conv",
        "index",
        "range",
        "part",
        "member",
        "field",
        "call",
        "sys",
        "pattern",
        "assign",
        "unsupported",
        "empty",
        "block",
        "expr",
        "local",
        "if",
        "case",
        "for",
        "repeat",
        "while",
        "do_while",
        "foreach",
        "break",
        "continue",
        "return",
        "bits",
        "array",
        "struct",
        "events",
    ] {
        assert!(s.contains(&format!("\"k\":\"{tag}\"")), "{tag}");
    }
    assert!(s.contains("\"nonblocking\":true,\"op\":\"add\""));
    assert!(s.contains("\"msb\":7,\"lsb\":-1"));
    assert!(s.contains("\"dir\":\"up\"") && s.contains("\"dir\":\"down\""));
    assert!(s.contains("\"left\":-1"));
}

// ---- pinned bytes --------------------------------------------------------------------

const PINNED: &str = concat!(
    r#"{"format":"sc-slang-exchange","version":1,"slang":"slang-12.0","files":[{"path":"a.sv"}],"#,
    r#""diags":[{"severity":"warning","name":"unused","msg":"x","span":{"file":0,"start":1,"end":2}},"#,
    r#"{"severity":"note","name":"n","msg":"","span":null}],"#,
    r#""constructs":[{"context":"module","name":"initial","span":{"file":0,"start":3,"end":4}}],"#,
    r#""types":[{"k":"bits","width":8,"signed":false,"four_state":false,"packed":[]}],"modules":["#,
    r#"{"def":"l\u0001af","params":[{"name":"W","value":"8"}],"span":{"file":0,"start":0,"end":9},"#,
    r#""ports":[{"name":"a","dir":"in","var":0},{"name":"y","dir":"out","var":1}],"#,
    r#""vars":[{"name":"a","kind":"wire","ty":0,"init":null,"span":{"file":0,"start":0,"end":1}},"#,
    r#"{"name":"y","kind":"wire","ty":0,"init":null,"span":{"file":0,"start":0,"end":1}}],"#,
    r#""exprs":[{"k":"ref","var":0,"ty":0,"span":{"file":0,"start":0,"end":1}},"#,
    r#"{"k":"ref","var":1,"ty":0,"span":{"file":0,"start":0,"end":1}}],"stmts":[],"#,
    r#""assigns":[{"lhs":1,"rhs":0,"span":{"file":0,"start":0,"end":1}}],"procs":[],"insts":[],"subs":[]},"#,
    r#"{"def":"é\"\\/","params":[],"span":{"file":0,"start":0,"end":9},"ports":[],"vars":[],"exprs":[],"#,
    r#""stmts":[],"assigns":[],"procs":[],"#,
    r#""insts":[{"name":"u","module":0,"library_cell":null,"conn_names":[],"conns":[null,null],"span":{"file":0,"start":0,"end":1}},"#,
    r#"{"name":"g","module":null,"library_cell":"c\"ell","conn_names":["A"],"conns":[null],"span":{"file":0,"start":0,"end":1}}],"subs":[]}],"#,
    r#""top":[1]}"#
);

#[test]
fn canonical_bytes_pinned() {
    let ex =
        read(PINNED.as_bytes()).unwrap_or_else(|d| panic!("{}: {}", d.code().as_str(), d.message));
    assert_eq!(ex.modules[0].def, "l\u{1}af");
    assert_eq!(ex.modules[1].def, "é\"\\/");
    assert_eq!(ex.diags[1].span, None);
    assert_eq!(write(&ex), PINNED.as_bytes());
}

// ---- hostile input -------------------------------------------------------------------

/// Reads `bytes`, which must fail with `code` and a message that contains `detail`.
fn rule(bytes: &[u8], code: &Code, detail: &str) {
    let d = err(bytes);
    assert_eq!(d.code(), *code, "{}", d.message);
    assert_eq!(d.severity(), Severity::Error);
    assert!(
        d.message.contains(detail),
        "`{detail}` not in `{}`",
        d.message
    );
}

/// Appends an expression to module 0 and returns its index.
fn push(e: &mut Exchange, x: Expr) -> u32 {
    let m = &mut e.modules[0];
    m.exprs.push(x);
    u32::try_from(m.exprs.len() - 1).unwrap_or(0)
}

fn rd(e: &mut Exchange, var: u32, ty: u32) -> u32 {
    push(
        e,
        Expr::Ref {
            var,
            ty,
            span: span(),
        },
    )
}

#[test]
fn hostile_exchanges() {
    let good = write(&base());
    let s = String::from_utf8(good.clone()).unwrap_or_default();

    // The valid base is accepted.
    assert!(read(&good).is_ok());

    // Truncated.
    let d = err(&good[..good.len() - 5]);
    assert_eq!(d.code(), codes::EXCHANGE_INVALID);
    assert!(d.message.contains("EOF while parsing"), "{}", d.message);
    assert_eq!(d.payload["line"], 1);
    assert_eq!(d.payload["column"], good.len() - 5);
    // Unknown field.
    let extra = s.replacen("\"top\":", "\"extra\":0,\"top\":", 1);
    rule(
        extra.as_bytes(),
        &codes::EXCHANGE_INVALID,
        "unknown field `extra`",
    );
    // A duplicate key.
    let dup = s.replacen(
        "\"slang\":\"slang-test\",",
        "\"slang\":\"a\",\"slang\":\"b\",",
        1,
    );
    rule(
        dup.as_bytes(),
        &codes::EXCHANGE_INVALID,
        "duplicate field `slang`",
    );
    // A missing required member.
    let miss = s.replacen("\"slang\":\"slang-test\",", "", 1);
    rule(
        miss.as_bytes(),
        &codes::EXCHANGE_INVALID,
        "missing field `slang`",
    );
    // No header at all.
    rule(b"{}", &codes::EXCHANGE_INVALID, "missing field `format`");

    // Another version: the header decides, whatever the rest looks like.
    let v2 = s.replacen("\"version\":1", "\"version\":2", 1);
    rule(v2.as_bytes(), &codes::EXCHANGE_VERSION, "version 2");
    let v2x = v2.replacen("\"top\":", "\"extra\":0,\"top\":", 1);
    rule(v2x.as_bytes(), &codes::EXCHANGE_VERSION, "version 2");
    rule(
        br#"{"format":"sc-slang-exchange","version":2,"files":"no","new":[1,{"a":null}]}"#,
        &codes::EXCHANGE_VERSION,
        "version 2",
    );
    rule(
        br#"{"format":"sc-slang-exchange","version":"one"}"#,
        &codes::EXCHANGE_VERSION,
        "version \"one\"",
    );
    let fmt = s.replacen("sc-slang-exchange", "other", 1);
    rule(fmt.as_bytes(), &codes::EXCHANGE_VERSION, "\"other\"");

    // An extra space after a colon.
    let sp = s.replacen("\"version\":1", "\"version\": 1", 1);
    let at = s.find("\"version\":").unwrap_or(0) + "\"version\":".len();
    let d = err(sp.as_bytes());
    assert_eq!(d.code(), codes::EXCHANGE_NOT_CANONICAL);
    assert_eq!(d.payload["offset"], at);
    assert!(d.message.contains(&format!("offset {at}")), "{}", d.message);
    // A non-canonical escape of a plain letter.
    let esc = s.replacen("slang-test", "sl\\u0061ng-test", 1);
    let at = s.find("slang-test").unwrap_or(0) + 2;
    let d = err(esc.as_bytes());
    assert_eq!(d.code(), codes::EXCHANGE_NOT_CANONICAL);
    assert_eq!(d.payload["offset"], at);
    assert!(d.message.contains(&format!("offset {at}")), "{}", d.message);
    // An escaped slash and an upper-case hex escape are not canonical either.
    let slash = s.replacen("slang-test", "a\\/b", 1);
    assert_eq!(err(slash.as_bytes()).code(), codes::EXCHANGE_NOT_CANONICAL);
    // A missing optional member is not canonical.
    let omit = s.replacen("\"init\":null,", "", 1);
    rule(omit.as_bytes(), &codes::EXCHANGE_NOT_CANONICAL, "offset");
    // Trailing bytes.
    let d = err(&[good.clone(), b"\n".to_vec()].concat());
    assert_eq!(d.code(), codes::EXCHANGE_NOT_CANONICAL);
    assert_eq!(d.payload["offset"], good.len());

    // `top` out of range.
    rule(
        &mutated(|e| e.top = vec![5]),
        &codes::INDEX_RANGE,
        "module 5",
    );
    // A file, type and variable out of range.
    rule(
        &mutated(|e| e.modules[0].span.file = 3),
        &codes::INDEX_RANGE,
        "file 3",
    );
    rule(
        &mutated(|e| e.modules[0].vars[0].ty = 9),
        &codes::INDEX_RANGE,
        "type 9",
    );
    rule(
        &mutated(|e| e.modules[0].ports[0].var = 7),
        &codes::INDEX_RANGE,
        "var 7",
    );
    // An operand equal to its own index, and a forward operand.
    let own = mutated(|e| {
        if let Expr::Binary { a, .. } = &mut e.modules[0].exprs[2] {
            *a = 2;
        }
    });
    rule(&own, &codes::INDEX_FORWARD, "expr 2, which is not below 2");
    let fwd = mutated(|e| {
        if let Expr::Binary { a, .. } = &mut e.modules[0].exprs[2] {
            *a = 3;
        }
    });
    rule(&fwd, &codes::INDEX_FORWARD, "expr 3, which is not below 2");
    // A forward statement child.
    let stmt = mutated(|e| {
        e.modules[0].stmts.push(Stmt::Block {
            items: vec![1],
            span: span(),
        });
        e.modules[0].stmts.push(Stmt::Empty { span: span() });
    });
    rule(&stmt, &codes::INDEX_FORWARD, "stmt 1, which is not below 0");
    // The start of a part-select: its own index, and out of range.
    let part = |start: u32| {
        mutated(|e| {
            let base = rd(e, 0, I8);
            let own = u32::try_from(e.modules[0].exprs.len()).unwrap_or(0);
            let start = if start == 0 { own } else { start };
            push(
                e,
                Expr::Part {
                    base,
                    start,
                    width: 4,
                    dir: PartDir::Up,
                    left: 7,
                    right: 0,
                    elem: 1,
                    ty: I4,
                    span: span(),
                },
            );
        })
    };
    rule(
        &part(0),
        &codes::INDEX_FORWARD,
        "expr 7, which is not below 7",
    );
    rule(&part(99), &codes::INDEX_RANGE, "expr 99");
    // An array whose element is not earlier.
    rule(
        &mutated(|e| {
            e.types.push(Type::Array {
                elem: 2,
                left: 0,
                right: 1,
            });
        }),
        &codes::INDEX_FORWARD,
        "type 2, which is not below 2",
    );

    // A shared expression: the shift reads an expression the add already owns.
    let shared = mutated(|e| {
        if let Expr::Binary { b, .. } = &mut e.modules[0].exprs[4] {
            *b = 0;
        }
    });
    rule(
        &shared,
        &codes::SHARED_NODE,
        "expr 0, which already has a parent",
    );
    // A statement used by a block and a procedure.
    let both = mutated(|e| {
        let m = &mut e.modules[0];
        m.stmts.push(Stmt::Empty { span: span() });
        m.stmts.push(Stmt::Block {
            items: vec![0],
            span: span(),
        });
        m.procs.push(Proc {
            kind: ProcKind::Always,
            timing: Timing::None,
            body: 0,
            span: span(),
        });
    });
    rule(
        &both,
        &codes::SHARED_NODE,
        "stmt 0, which already has a parent",
    );
    // Two procedures with one body.
    let two = mutated(|e| {
        let m = &mut e.modules[0];
        m.stmts.push(Stmt::Empty { span: span() });
        for _ in 0..2 {
            m.procs.push(Proc {
                kind: ProcKind::Always,
                timing: Timing::None,
                body: 0,
                span: span(),
            });
        }
    });
    rule(&two, &codes::SHARED_NODE, "proc 1");

    // Add of i8 and i4.
    let narrow = mutated(|e| {
        let (a, b) = (rd(e, 0, I8), rd(e, 1, I4));
        push(
            e,
            Expr::Binary {
                op: BinOp::Add,
                a,
                b,
                ty: I8,
                span: span(),
            },
        );
    });
    rule(&narrow, &codes::WIDTH_RULE, "operand widths 8 and 4");
    // A compare has width 1.
    let cmp = mutated(|e| {
        if let Expr::Binary { op, .. } = &mut e.modules[0].exprs[2] {
            *op = BinOp::Eq;
        }
    });
    rule(
        &cmp,
        &codes::WIDTH_RULE,
        "compare has result width 8, not 1",
    );
    // The arms of a conditional.
    let cond = mutated(|e| {
        let (c, a, b) = (rd(e, 1, I4), rd(e, 0, I8), rd(e, 1, I4));
        push(
            e,
            Expr::Cond {
                c,
                a,
                b,
                ty: I8,
                span: span(),
            },
        );
    });
    rule(
        &cond,
        &codes::WIDTH_RULE,
        "arm widths 8 and 4 differ from result width 8",
    );
    // Unary arithmetic keeps the width; reductions and logical operators give width 1.
    let not = mutated(|e| {
        let a = rd(e, 0, I8);
        push(
            e,
            Expr::Unary {
                op: UnaryOp::Not,
                a,
                ty: I4,
                span: span(),
            },
        );
    });
    rule(
        &not,
        &codes::WIDTH_RULE,
        "result width 4 differs from operand width 8",
    );
    let red = mutated(|e| {
        let a = rd(e, 0, I8);
        push(
            e,
            Expr::Unary {
                op: UnaryOp::AndR,
                a,
                ty: I8,
                span: span(),
            },
        );
    });
    rule(
        &red,
        &codes::WIDTH_RULE,
        "reduction or logical not has result width 8, not 1",
    );
    let land = mutated(|e| {
        let (a, b) = (rd(e, 0, I8), rd(e, 0, I8));
        push(
            e,
            Expr::Binary {
                op: BinOp::Land,
                a,
                b,
                ty: I8,
                span: span(),
            },
        );
    });
    rule(
        &land,
        &codes::WIDTH_RULE,
        "logical operator has result width 8, not 1",
    );
    let inside = mutated(|e| {
        let a = rd(e, 0, I8);
        push(
            e,
            Expr::Inside {
                a,
                items: vec![],
                ty: I8,
                span: span(),
            },
        );
    });
    rule(
        &inside,
        &codes::WIDTH_RULE,
        "`inside` has result width 8, not 1",
    );
    // A constant that does not fit, or is not canonical hex.
    let konst = |value: &str, x: &str, z: &str| {
        let (value, x, z) = (value.to_owned(), x.to_owned(), z.to_owned());
        mutated(move |e| {
            push(
                e,
                Expr::Const {
                    value,
                    x,
                    z,
                    ty: I8,
                    span: span(),
                },
            );
        })
    };
    rule(
        &konst("100", "0", "0"),
        &codes::WIDTH_RULE,
        "needs 9 bits but the type has width 8",
    );
    rule(
        &konst("01", "0", "0"),
        &codes::WIDTH_RULE,
        "not lower-case hex without leading zeros",
    );
    rule(
        &konst("FF", "0", "0"),
        &codes::WIDTH_RULE,
        "not lower-case hex without leading zeros",
    );
    rule(
        &konst("0", "3", "2"),
        &codes::WIDTH_RULE,
        "masks `x` and `z` overlap",
    );
    rule(
        &konst("1", "1", "0"),
        &codes::WIDTH_RULE,
        "value bits set under",
    );
    // A bad type width, in the range of its own code.
    for (w, text) in [(0, "width 0 is outside"), ((1 << 24) + 1, "width 16777217")] {
        rule(
            &mutated(|e| {
                e.types.push(Type::Bits {
                    width: w,
                    signed: false,
                    four_state: false,
                    packed: vec![],
                });
            }),
            &codes::TYPE_WIDTH,
            text,
        );
    }

    // Selects: field.
    let field_r = |index: u32, base_var: u32, base_ty: u32, res: u32| {
        mutated(|e| {
            e.types.push(Type::Struct {
                fields: vec![Field {
                    name: "f".into(),
                    ty: I8,
                    init: None,
                }],
            });
            e.modules[0].vars.push(Var {
                name: "s".into(),
                kind: VarKind::Variable,
                ty: 2,
                init: None,
                keep: false,
                span: span(),
            });
            let (var, ty) = if base_var == 3 {
                (3, 2)
            } else {
                (base_var, base_ty)
            };
            let base = rd(e, var, ty);
            push(
                e,
                Expr::Field {
                    base,
                    index,
                    ty: res,
                    span: span(),
                },
            );
        })
    };
    let field = |i: u32, v: u32, ty: u32| field_r(i, v, ty, I8);
    assert!(read(&field(0, 3, 0)).is_ok());
    rule(
        &field(1, 3, 0),
        &codes::FIELD_SELECT,
        "field 1 is out of range for a struct of 1 fields",
    );
    rule(
        &field(0, 0, I8),
        &codes::FIELD_SELECT,
        "the base is not an unpacked struct",
    );
    // A field result must have the declared field type.
    rule(
        &field_r(0, 3, 0, I4),
        &codes::FIELD_SELECT,
        "the result type 1 is not the type 0 of field 0",
    );
    // Element selects: packed and array.
    let sel = |elem: u32, ty: u32| {
        mutated(|e| {
            e.types.push(Type::Bits {
                width: 1,
                signed: false,
                four_state: false,
                packed: vec![],
            });
            let (base, index) = (rd(e, 0, I8), rd(e, 0, I8));
            push(
                e,
                Expr::Index {
                    base,
                    index,
                    left: 7,
                    right: 0,
                    elem,
                    ty,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&sel(1, 2)).is_ok());
    assert!(read(&sel(4, I4)).is_ok());
    rule(
        &sel(1, I4),
        &codes::INDEX_SELECT,
        "element width 1 has result width 4",
    );
    let arr = |ty: u32, base_var: u32| {
        mutated(|e| {
            // Types 2: array of i8; 3: i4 array element mismatch target.
            e.types.push(Type::Array {
                elem: I8,
                left: 0,
                right: 3,
            });
            e.modules[0].vars.push(Var {
                name: "m".into(),
                kind: VarKind::Variable,
                ty: 2,
                init: None,
                keep: false,
                span: span(),
            });
            let base = rd(e, base_var, if base_var == 3 { 2 } else { I8 });
            let index = rd(e, 0, I8);
            push(
                e,
                Expr::Index {
                    base,
                    index,
                    left: 0,
                    right: 3,
                    elem: 8,
                    ty,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&arr(I8, 3)).is_ok());
    rule(
        &arr(I4, 3),
        &codes::INDEX_SELECT,
        "the result type 1 is not the element type 0 of the base array",
    );
    // A slice `m[1:2]` of an unpacked array: the result is an array of the element type of
    // the base with the bounds of the slice.
    let slice = |res: Type, msb: i64, lsb: i64| {
        mutated(|e| {
            e.types.push(Type::Array {
                elem: I8,
                left: 0,
                right: 3,
            });
            e.types.push(res);
            e.modules[0].vars.push(Var {
                name: "m".into(),
                kind: VarKind::Variable,
                ty: 2,
                init: None,
                keep: false,
                span: span(),
            });
            let base = rd(e, 3, 2);
            push(
                e,
                Expr::Range {
                    base,
                    msb,
                    lsb,
                    left: 0,
                    right: 3,
                    elem: 8,
                    ty: 3,
                    span: span(),
                },
            );
        })
    };
    let two = |elem: u32, left: i32, right: i32| Type::Array { elem, left, right };
    assert!(read(&slice(two(I8, 1, 2), 1, 2)).is_ok());
    assert!(read(&slice(two(I8, 2, 2), 2, 2)).is_ok());
    rule(
        &slice(two(I4, 1, 2), 1, 2),
        &codes::SLICE_SELECT,
        "the result has element type 1, the base has element type 0",
    );
    rule(
        &slice(two(I8, 1, 3), 1, 2),
        &codes::SLICE_SELECT,
        "the result has bounds [1:3], the slice is [1:2]",
    );
    rule(
        &slice(two(I8, 2, 1), 1, 2),
        &codes::SLICE_SELECT,
        "the result has bounds [2:1], the slice is [1:2]",
    );
    // A result that is not an array at all.
    rule(
        &slice(
            Type::Bits {
                width: 8,
                signed: false,
                four_state: false,
                packed: vec![],
            },
            1,
            2,
        ),
        &codes::SLICE_SELECT,
        "the result type is not an unpacked array",
    );
    // A slice against the direction of the base dimension [0:3] is refused.
    rule(
        &slice(two(I8, 2, 1), 2, 1),
        &codes::SLICE_SELECT,
        "the slice [2:1] goes against the base dimension [0:3]",
    );
    let nonbase = mutated(|e| {
        e.types.push(Type::Struct {
            fields: vec![Field {
                name: "x".into(),
                ty: I8,
                init: None,
            }],
        });
        e.modules[0].vars.push(Var {
            name: "s".into(),
            kind: VarKind::Variable,
            ty: 2,
            init: None,
            keep: false,
            span: span(),
        });
        let (base, index) = (rd(e, 3, 2), rd(e, 0, I8));
        push(
            e,
            Expr::Index {
                base,
                index,
                left: 0,
                right: 0,
                elem: 8,
                ty: I8,
                span: span(),
            },
        );
    });
    rule(
        &nonbase,
        &codes::INDEX_SELECT,
        "the base is not a packed vector or an unpacked array",
    );
    // Conversions: a size cast may change the width, a keeping one may not.
    let cast = |kind: ConvKind, ty: u32| {
        mutated(|e| {
            let a = rd(e, 0, I8);
            push(
                e,
                Expr::Conv {
                    kind,
                    a,
                    ty,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&cast(ConvKind::Resize, I4)).is_ok());
    assert!(read(&cast(ConvKind::Keep, I8)).is_ok());
    rule(
        &cast(ConvKind::Resize, I8),
        &codes::WIDTH_RULE,
        "a size conversion has operand width 8 and result width 8; a conversion that keeps the width is written as `keep`",
    );
    // A reorder keeps the width and cuts blocks of at least one bit (IEEE 1800-2023 11.4.14.2).
    let reorder = |block: u32, ty: u32| {
        mutated(|e| {
            let a = rd(e, 0, I8);
            push(
                e,
                Expr::Reorder {
                    a,
                    block,
                    ty,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&reorder(1, I8)).is_ok());
    assert!(read(&reorder(3, I8)).is_ok());
    rule(
        &reorder(0, I8),
        &codes::REORDER_BLOCK,
        "a reorder has a block of 0 bits",
    );
    rule(
        &reorder(4, I4),
        &codes::WIDTH_RULE,
        "a reorder has operand width 8 and result width 4",
    );
    // A local variable's initialiser is in its `local` statement, not in the variable.
    let local = |kind: VarKind, init: Option<u32>| {
        mutated(|e| {
            let i = rd(e, 0, I8);
            e.modules[0].vars.push(Var {
                name: "l".into(),
                kind,
                ty: I8,
                init: init.map(|_| i),
                keep: false,
                span: span(),
            });
        })
    };
    assert!(read(&local(VarKind::Variable, Some(0))).is_ok());
    assert!(read(&local(VarKind::Local, None)).is_ok());
    rule(
        &local(VarKind::Local, Some(0)),
        &codes::LOCAL_INIT,
        "var 3 is a local variable with an initialiser",
    );
    // Two variables that are not local have one name; locals may repeat a name.
    let named = |kind: VarKind, name: &str| {
        let name = name.to_owned();
        mutated(move |e| {
            e.modules[0].vars.push(Var {
                name: name.clone(),
                kind,
                ty: I8,
                init: None,
                keep: false,
                span: span(),
            });
            e.modules[0].vars.push(Var {
                name,
                kind,
                ty: I8,
                init: None,
                keep: false,
                span: span(),
            });
        })
    };
    assert!(read(&named(VarKind::Local, "x")).is_ok());
    rule(
        &named(VarKind::Variable, "x"),
        &codes::DUP_VAR_NAME,
        "has the name `x`, which another variable has",
    );
    rule(
        &named(VarKind::Wire, "x"),
        &codes::DUP_VAR_NAME,
        "has the name `x`, which another variable has",
    );
    rule(
        &cast(ConvKind::Keep, I4),
        &codes::WIDTH_RULE,
        "width-preserving conversion has operand width 8 and result width 4",
    );
    // Member.
    let member = |lo: u32, width: u32, ty: u32| {
        mutated(|e| {
            let base = rd(e, 0, I8);
            push(
                e,
                Expr::Member {
                    base,
                    lo,
                    width,
                    ty,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&member(4, 4, I4)).is_ok());
    rule(
        &member(6, 4, I4),
        &codes::MEMBER_SELECT,
        "member of 4 bits at 6 does not fit a base of width 8",
    );
    rule(&member(u32::MAX, 2, I4), &codes::MEMBER_SELECT, "overflow");
    rule(&member(0, 0, I4), &codes::MEMBER_SELECT, "member of 0 bits");
    rule(
        &member(0, 4, I8),
        &codes::MEMBER_SELECT,
        "result of width 8",
    );
    // Range and part.
    let range = |msb: i64, lsb: i64, ty: u32| {
        mutated(|e| {
            let base = rd(e, 0, I8);
            push(
                e,
                Expr::Range {
                    base,
                    msb,
                    lsb,
                    left: 7,
                    right: 0,
                    elem: 1,
                    ty,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&range(7, 4, I4)).is_ok());
    assert!(read(&range(4, 7, I4)).is_ok());
    rule(
        &range(7, 0, I4),
        &codes::RANGE_SELECT,
        "range [7:0] of element width 1 does not match the result width 4",
    );
    rule(
        &range(i64::MIN, i64::MAX, I4),
        &codes::RANGE_SELECT,
        "does not match",
    );
    let part = |width: u32, ty: u32| {
        mutated(|e| {
            let (base, start) = (rd(e, 0, I8), rd(e, 0, I8));
            let part = Expr::Part {
                base,
                start,
                width,
                dir: PartDir::Down,
                left: 7,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            };
            push(e, part);
        })
    };
    assert!(read(&part(4, I4)).is_ok());
    rule(
        &part(0, I4),
        &codes::RANGE_SELECT,
        "the width of a part-select is 0",
    );
    rule(
        &part(4, I8),
        &codes::RANGE_SELECT,
        "part-select of width 4 and element width 1 does not match the result width 8",
    );
    // Concatenation and replication.
    let concat = |ty: u32| {
        mutated(|e| {
            let items = vec![rd(e, 0, I8), rd(e, 1, I4)];
            push(
                e,
                Expr::Concat {
                    items,
                    ty,
                    span: span(),
                },
            );
        })
    };
    assert!(
        read(&{
            let mut ex = base();
            ex.types.push(Type::Bits {
                width: 12,
                signed: false,
                four_state: false,
                packed: vec![],
            });
            let items = vec![rd(&mut ex, 0, I8), rd(&mut ex, 1, I4)];
            push(
                &mut ex,
                Expr::Concat {
                    items,
                    ty: 2,
                    span: span(),
                },
            );
            write(&ex)
        })
        .is_ok()
    );
    rule(
        &concat(I8),
        &codes::CONCAT_WIDTH,
        "items do not add up to the result width 8",
    );
    let repl = |count: u32| {
        mutated(|e| {
            let a = rd(e, 1, I4);
            push(
                e,
                Expr::Repl {
                    count,
                    a,
                    ty: I8,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&repl(2)).is_ok());
    rule(
        &repl(3),
        &codes::CONCAT_WIDTH,
        "count 3 of width 4 does not give the result width 8",
    );
    // Calls.
    let call = |args: fn(&mut Exchange) -> Vec<u32>| {
        mutated(|e| {
            e.modules[0].stmts.push(Stmt::Empty { span: span() });
            e.modules[0].subs.push(Sub {
                name: "f".into(),
                ret: None,
                args: vec![SubArg {
                    dir: PortDir::In,
                    var: 0,
                }],
                body: 0,
                statics: vec![],
                span: span(),
            });
            let args = args(e);
            push(
                e,
                Expr::Call {
                    sub: 0,
                    args,
                    ty: I8,
                    span: span(),
                },
            );
        })
    };
    assert!(read(&call(|e| vec![rd(e, 0, I8)])).is_ok());
    rule(
        &call(|_| vec![]),
        &codes::CALL_ARGS,
        "0 arguments for subroutine 0 (`f`), which has 1",
    );
    rule(
        &call(|e| vec![rd(e, 1, I4)]),
        &codes::CALL_ARGS,
        "argument 0 has width 4, but the formal has width 8",
    );
    // System functions: the name and the argument count.
    let sys = |name: &'static str, n: usize| {
        mutated(|e| {
            let args = (0..n).map(|_| rd(e, 1, I4)).collect();
            push(
                e,
                Expr::Sys {
                    name: name.into(),
                    args,
                    ty: I4,
                    span: span(),
                },
            );
        })
    };
    for name in ["$signed", "$unsigned", "$countones", "$onehot", "$onehot0"] {
        assert!(read(&sys(name, 1)).is_ok(), "{name}");
    }
    rule(
        &sys("$signed", 2),
        &codes::CALL_ARGS,
        "`$signed` takes 1 argument, not 2",
    );
    rule(
        &sys("$countones", 0),
        &codes::CALL_ARGS,
        "`$countones` takes 1 argument, not 0",
    );
    rule(
        &sys("$random", 1),
        &codes::SYS_NAME,
        "`$random` is not a system function of the exchange",
    );
    // A span that starts after its end.
    let bad = mutated(|e| {
        e.modules[0].span = Span {
            file: 0,
            start: 5,
            end: 2,
        }
    });
    rule(&bad, &codes::SPAN_ORDER, "span start 5 is after its end 2");

    // Instances: itself, and a later module.
    let mut two = ExBuilder::new();
    let t = two.bits(1, false, false);
    let mut m0 = two.module("leaf");
    m0.input("a", t);
    m0.done();
    let mut m1 = two.module("top");
    m1.inst("u", 0, &[None]);
    m1.done();
    let two = two.finish(&[1]);
    assert!(read(&write(&two)).is_ok());
    let selfinst = {
        let mut e = two.clone();
        e.modules[0].insts.push(Inst {
            name: "s".into(),
            module: Some(0),
            library_cell: None,
            conn_names: vec![],
            conns: vec![],
            span: span(),
        });
        write(&e)
    };
    rule(
        &selfinst,
        &codes::INDEX_FORWARD,
        "module 0, which is not below 0",
    );
    let later = {
        let mut e = two.clone();
        e.modules[0].insts.push(Inst {
            name: "s".into(),
            module: Some(1),
            library_cell: None,
            conn_names: vec![],
            conns: vec![],
            span: span(),
        });
        write(&e)
    };
    rule(
        &later,
        &codes::INDEX_FORWARD,
        "module 1, which is not below 0",
    );
    // The connections must match the callee's ports.
    let conns = {
        let mut e = two.clone();
        e.modules[1].insts[0].conns = vec![None, None];
        write(&e)
    };
    rule(
        &conns,
        &codes::INST_CONNS,
        "2 connections for module 0 (`leaf`), which has 1 ports",
    );
    // A module that no top reaches.
    let lost = {
        let mut e = two.clone();
        e.modules[1].insts.clear();
        write(&e)
    };
    rule(&lost, &codes::MODULE_UNREACHABLE, "module 0 (`leaf`)");
    let none = {
        let mut e = two;
        e.top.clear();
        write(&e)
    };
    rule(&none, &codes::MODULE_UNREACHABLE, "module 0");
}

#[test]
fn library_cell_instances_are_checked() {
    let mut b = ExBuilder::new();
    let t = b.bits(1, false, false);
    let mut leaf = b.module("leaf");
    leaf.input("a", t);
    leaf.done();
    let mut m = b.module("top");
    let a = m.input("a", t);
    let y = m.output("y", t);
    let ra = m.refv(a);
    let ry = m.refv(y);
    m.inst("u", 0, &[Some(ra)]);
    let rb = m.refv(a);
    m.inst_library(
        "g",
        "sky130_fd_sc_hd__dlclkp_1",
        &[("CLK", Some(rb)), ("GCLK", Some(ry))],
    );
    m.done();
    let ok = b.finish(&[1]);
    let _ = ra;
    assert!(read(&write(&ok)).is_ok());
    let lib = |f: fn(&mut Inst)| {
        let mut e = ok.clone();
        f(&mut e.modules[1].insts[1]);
        write(&e)
    };
    rule(
        &lib(|i| i.module = Some(0)),
        &codes::INST_CALLEE,
        "inst 1 of module 1: an instance names both a module and a library cell",
    );
    rule(
        &lib(|i| i.library_cell = None),
        &codes::INST_CALLEE,
        "an instance names neither a module nor a library cell",
    );
    rule(
        &lib(|i| drop(i.conn_names.pop())),
        &codes::INST_CONN_NAMES,
        "1 connection names for 2 connections of a library cell",
    );
    // A module has no connection names.
    let mut e = ok.clone();
    e.modules[1].insts[0].conn_names = vec!["a".into()];
    rule(
        &write(&e),
        &codes::INST_CONN_NAMES,
        "an instance of a module has connection names",
    );
    // A library cell with the name of a module of the exchange.
    let mut e = ok.clone();
    e.modules[1].insts[1].library_cell = Some("leaf".to_owned());
    rule(
        &write(&e),
        &codes::LIB_CELL_DEFINED,
        "library cell `leaf` is the name of a module of the exchange",
    );
    // A positional connection to a library cell has no pin name: the worker reports it.
    rule(
        &lib(|i| i.conn_names[1] = String::new()),
        &codes::POSITIONAL_CONN,
        "connection 1 of library cell `sky130_fd_sc_hd__dlclkp_1` has no pin name",
    );
}

#[test]
fn empty_aggregates_are_rejected_before_anything_is_built() {
    // An array of two billion empty structs would have as many leaves as elements and no
    // bits to bound them.
    let mut e = base();
    e.types.push(Type::Struct { fields: vec![] });
    let empty = u32::try_from(e.types.len() - 1).unwrap();
    e.types.push(Type::Array {
        elem: empty,
        left: 0,
        right: i32::MAX - 1,
    });
    rule(
        &write(&e),
        &codes::EMPTY_AGGREGATE,
        "an unpacked struct without fields has no storage",
    );
}

#[test]
fn struct_member_initial_values_are_checked_against_the_member() {
    // The member is 8 bits wide (type 0).
    let with = |value: &str, x: &str, z: &str| {
        let mut e = base();
        e.types.push(Type::Struct {
            fields: vec![Field {
                name: "f".into(),
                ty: I8,
                init: Some(FieldInit {
                    value: value.to_owned(),
                    x: x.to_owned(),
                    z: z.to_owned(),
                }),
            }],
        });
        write(&e)
    };
    // A value that fits is read back as written.
    let ok = with("a5", "0", "0");
    assert_eq!(write(&read(&ok).unwrap()), ok);
    let ok = with("a0", "5", "0");
    assert_eq!(write(&read(&ok).unwrap()), ok);
    for (bytes, detail) in [
        (
            with("1ff", "0", "0"),
            "the initial value of field `f`: constant `value` needs 9 bits but the type has width 8",
        ),
        (
            with("0", "100", "0"),
            "the initial value of field `f`: constant `x` needs 9 bits but the type has width 8",
        ),
        (
            with("01", "0", "0"),
            "the initial value of field `f`: constant `value` is not lower-case hex without leading zeros",
        ),
        (
            with("0", "f", "8"),
            "the initial value of field `f`: constant masks `x` and `z` overlap",
        ),
        (
            with("1", "1", "0"),
            "the initial value of field `f`: constant has value bits set under the `x` or `z` mask",
        ),
    ] {
        rule(&bytes, &codes::FIELD_INIT, detail);
    }
}

#[test]
fn shared_statement_chains_are_rejected_in_linear_time() {
    // `block { [i-1, i-1] }` is a flat table of n entries that would expand to 2^n leaves.
    for n in [64usize, 100_000] {
        let mut ex = base();
        let m = &mut ex.modules[0];
        m.stmts.push(Stmt::Empty { span: span() });
        for i in 1..n {
            let p = u32::try_from(i - 1).unwrap_or(0);
            m.stmts.push(Stmt::Block {
                items: vec![p, p],
                span: span(),
            });
        }
        let bytes = write(&ex);
        rule(
            &bytes,
            &codes::SHARED_NODE,
            "stmt 0, which already has a parent",
        );
    }
}

#[test]
fn shift_amount_wider_than_a_is_accepted() {
    let mut b = ExBuilder::new();
    let n4 = b.bits(4, false, false);
    let n16 = b.bits(16, false, false);
    let mut m = b.module("top");
    let a = m.input("a", n4);
    let s = m.input("s", n16);
    for op in [BinOp::Shl, BinOp::Shr, BinOp::Ashl, BinOp::Ashr, BinOp::Pow] {
        let (ra, rs) = (m.refv(a), m.refv(s));
        m.binary(op, ra, rs);
    }
    m.done();
    let ex = b.finish(&[0]);
    assert!(read(&write(&ex)).is_ok());
}

#[test]
fn the_first_failing_rule_wins() {
    // A range error and a width error: the range pass runs first.
    let bytes = mutated(|e| {
        e.top = vec![5];
        e.modules[0].exprs.push(Expr::Const {
            value: "100".into(),
            x: "0".into(),
            z: "0".into(),
            ty: 0,
            span: span(),
        });
    });
    assert_eq!(err(&bytes).code(), codes::INDEX_RANGE);
    // A forward index and an unreachable module: the order pass runs first.
    let bytes = mutated(|e| {
        e.top = vec![];
        if let Expr::Binary { a, .. } = &mut e.modules[0].exprs[2] {
            *a = 2;
        }
    });
    assert_eq!(err(&bytes).code(), codes::INDEX_FORWARD);
    // A shared node and a width error: the tree pass runs before the width rules.
    let bytes = mutated(|e| {
        if let Expr::Binary { b, .. } = &mut e.modules[0].exprs[4] {
            *b = 0;
        }
        e.types.push(Type::Bits {
            width: 0,
            signed: false,
            four_state: false,
            packed: vec![],
        });
    });
    assert_eq!(err(&bytes).code(), codes::SHARED_NODE);
    // The constant masks are width rules (pass 5), after the tree rule.
    let bytes = mutated(|e| {
        e.modules[0].exprs.push(Expr::Const {
            value: "0".into(),
            x: "3".into(),
            z: "2".into(),
            ty: 0,
            span: span(),
        });
        e.modules[0].span = Span {
            file: 0,
            start: 3,
            end: 1,
        };
    });
    assert_eq!(err(&bytes).code(), codes::SPAN_ORDER);
}

#[test]
fn too_large_is_rtl0107() {
    assert_eq!(MAX_EXCHANGE_BYTES, 1 << 32);
    let good = write(&base());
    let len = u64::try_from(good.len()).unwrap();
    assert!(read_limited(&good, len).is_ok());
    let Err(d) = read_limited(&good, len - 1) else {
        panic!("accepted")
    };
    assert_eq!(d.code(), codes::EXCHANGE_TOO_LARGE);
    assert!(
        d.message.contains(&format!("{} bytes", good.len())),
        "{}",
        d.message
    );
    assert!(
        d.message.contains(&format!("limit of {}", good.len() - 1)),
        "{}",
        d.message
    );
    assert_eq!(d.payload["size"], good.len());
}

#[test]
fn deep_expression_chain() {
    let mut ex = base();
    let m = &mut ex.modules[0];
    m.exprs.clear();
    m.assigns.clear();
    m.exprs.push(Expr::Ref {
        var: 0,
        ty: 0,
        span: span(),
    });
    for i in 1..100_000u32 {
        m.exprs.push(Expr::Unary {
            op: UnaryOp::Neg,
            a: i - 1,
            ty: 0,
            span: span(),
        });
    }
    let bytes = write(&ex);
    let back = read(&bytes).unwrap_or_else(|d| panic!("{}: {}", d.code().as_str(), d.message));
    assert_eq!(back.modules[0].exprs.len(), 100_000);
    // One forward operand at the far end is still found.
    if let Expr::Unary { a, .. } = &mut ex.modules[0].exprs[99_999] {
        *a = 99_999;
    }
    let d = err(&write(&ex));
    assert_eq!(d.code(), codes::INDEX_FORWARD);
    assert!(d.message.contains("expr 99999"), "{}", d.message);
}

// ---- never panic ---------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
        crate::fuzz::exchange(&data);
    }

    #[test]
    fn mutated_examples_never_panic(
        which in 0usize..3,
        edits in proptest::collection::vec((any::<usize>(), 0u8..4, any::<u8>()), 1..6),
    ) {
        let mut data = match which {
            0 => PINNED.as_bytes().to_vec(),
            1 => write(&base()),
            _ => write(&every_kind()),
        };
        for (pos, op, byte) in edits {
            if data.is_empty() {
                break;
            }
            let p = pos % data.len();
            match op {
                0 => data[p] = byte,
                1 => data.insert(p, byte),
                2 => { data.remove(p); }
                _ => data.truncate(p),
            }
        }
        crate::fuzz::exchange(&data);
    }
}

#[test]
fn fuzz_entry_accepts_valid_and_hostile_bytes() {
    crate::fuzz::exchange(PINNED.as_bytes());
    crate::fuzz::exchange(b"");
    crate::fuzz::exchange(b"{");
    crate::fuzz::exchange(&[0xff, 0xfe]);
}

// ---- the bundle and the worker -------------------------------------------------------

#[test]
fn bundle_is_canonical() {
    let top = ["a".to_string()];
    let input = BundleInput {
        sources: &[("a.sv", "module a; endmodule")],
        headers: &[],
        include_dirs: &[],
        defines: &[("X", None), ("Y", Some("1\"2"))],
        unit: CompilationUnit::Single,
        top: &top,
        params: &[],
        limits: &SLANG_LIMITS,
        options: &SlangOptions::default(),
    };
    let want = concat!(
        r#"{"format":"sc-slang-request","version":2,"unit":"single","#,
        r#""sources":[{"path":"a.sv","text":"module a; endmodule"}],"headers":[],"include_dirs":[],"#,
        r#""defines":[{"name":"X","value":null},{"name":"Y","value":"1\"2"}],"top":["a"],"params":[],"#,
        r#""limits":{"max_hierarchy_depth":128,"max_checker_instance_depth":64,"#,
        r#""max_generate_steps":131072,"max_constexpr_depth":128,"max_constexpr_steps":1000000,"#,
        r#""max_constant_size":8388608,"max_defparam_steps":128,"max_defparam_blocks":4294967295,"#,
        r#""max_instance_array":65535,"max_enum_values":65535,"#,
        r#""max_recursive_class_specialization":8,"error_limit":64},"#,
        r#""options":{"compat":"default","allow_use_before_declare":false,"translate_off":true,"synthesis_define":true},"#,
        r#""settings":{"language_version":"1800-2023","ignore_unknown_modules":true,"#,
        r#""translate_off_formats":["pragma,synthesis_off,synthesis_on","pragma,translate_off,translate_on","#,
        r#""synopsys,synthesis_off,synthesis_on","synopsys,translate_off,translate_on","#,
        r#""synthesis,translate_off,translate_on","xilinx,translate_off,translate_on"],"#,
        r#""synthesis_macro":"SYNTHESIS=1","default_timescale":"1ns/1ns","analysis":false}}"#
    );
    assert_eq!(String::from_utf8(bundle(&input)).unwrap_or_default(), want);
    assert_eq!(bundle(&input), bundle(&input));
    let per_file = BundleInput {
        unit: CompilationUnit::PerFile,
        ..input
    };
    assert!(
        String::from_utf8(bundle(&per_file))
            .unwrap_or_default()
            .contains("\"unit\":\"per_file\"")
    );
    let on = SlangOptions {
        compat: Compat::Vcs,
        allow_use_before_declare: true,
        translate_off: false,
        synthesis_define: false,
    };
    let text = String::from_utf8(bundle(&BundleInput {
        options: &on,
        ..input
    }))
    .unwrap_or_default();
    assert!(
        text.contains(
            r#""options":{"compat":"vcs","allow_use_before_declare":true,"translate_off":false,"synthesis_define":false},"settings":{"#
        ),
        "{text}"
    );
}

/// A response of a worker that ran under Landlock.
fn landlock_response() -> Response {
    let mut r = Response::default();
    r.files
        .insert("sandbox.txt".to_owned(), b"landlock\n".to_vec());
    r
}

fn response_with(ex: &Exchange) -> Response {
    let mut r = landlock_response();
    r.files.insert("exchange.json".to_owned(), write(ex));
    r
}

#[test]
fn request_places_the_bundle() {
    let input = SlangInput {
        bundle: b"{}".to_vec(),
    };
    let req = SlangExchange::default()
        .request(&input, Budgets { conflicts: 7 })
        .unwrap_or_else(|d| panic!("{}", d.message));
    assert_eq!(SlangExchange::default().worker(), "slang");
    assert_eq!(
        req.args,
        [
            "--request",
            "bundle.json",
            "--out",
            "exchange.json",
            "--sandbox-report",
            "sandbox.txt"
        ]
    );
    assert_eq!(req.files, vec![("bundle.json".to_owned(), b"{}".to_vec())]);
    assert_eq!(
        req.outputs,
        vec!["exchange.json".to_owned(), "sandbox.txt".to_owned()]
    );
    assert_eq!(req.stdin, Vec::<u8>::new());
    // A test of the seccomp path asks the worker for it.
    let req = SlangExchange {
        sandbox: Sandbox::Seccomp,
    }
    .request(&input, Budgets { conflicts: 0 })
    .unwrap_or_else(|d| panic!("{}", d.message));
    assert_eq!(
        req.args[4..],
        ["--sandbox-report", "sandbox.txt", "--sandbox", "seccomp"]
    );
}

#[test]
fn a_run_under_seccomp_is_the_note_rtl0436_before_the_exchange_diags() {
    let mut ex = base();
    ex.diags.push(SlangDiag {
        severity: DiagSeverity::Warning,
        name: "unused-def".into(),
        msg: "m".into(),
        span: None,
    });
    let input = SlangInput { bundle: Vec::new() };
    for (sandbox, why) in [
        (Sandbox::Auto, "because Landlock is unavailable"),
        (Sandbox::Seccomp, "because the job asked for seccomp"),
    ] {
        let mut resp = response_with(&ex);
        resp.files
            .insert("sandbox.txt".to_owned(), b"seccomp\n".to_vec());
        let out = match (SlangExchange { sandbox }).response(&input, resp) {
            Ok(Outcome::Done(o)) => o,
            other => panic!("{other:?}"),
        };
        let codes: Vec<&str> = out.diags.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(codes, ["RTL0436", "RTL0402"]);
        assert_eq!(out.diags[0].severity(), Severity::Note);
        assert_eq!(
            out.diags[0].message,
            format!("the slang worker denied itself file access with seccomp, {why}")
        );
        assert_eq!(
            out.diags[0].payload,
            serde_json::json!({"worker": "slang", "sandbox": "seccomp"})
        );
    }
    // Landlock and the sandbox of macOS are silent.
    for word in ["landlock\n", "macos\n"] {
        let mut resp = response_with(&ex);
        resp.files
            .insert("sandbox.txt".to_owned(), word.as_bytes().to_vec());
        let out = match SlangExchange::default().response(&input, resp) {
            Ok(Outcome::Done(o)) => o,
            other => panic!("{other:?}"),
        };
        let codes: Vec<&str> = out.diags.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(codes, ["RTL0402"], "{word}");
    }
}

#[test]
fn an_unknown_sandbox_report_is_rtl0437() {
    let input = SlangInput { bundle: Vec::new() };
    let cases: [(Sandbox, &[u8], &str); 4] = [
        (
            Sandbox::Auto,
            b"",
            "the slang worker reported no known file sandbox: it wrote ``",
        ),
        (
            Sandbox::Auto,
            b"none\n",
            "the slang worker reported no known file sandbox: it wrote `none`",
        ),
        (
            Sandbox::Auto,
            b"landlock",
            "the slang worker reported no known file sandbox: it wrote `landlock`",
        ),
        (
            Sandbox::Seccomp,
            b"landlock\n",
            "the slang worker reported another file sandbox than the seccomp the job asked for: it wrote `landlock`",
        ),
    ];
    for (sandbox, report, msg) in cases {
        let mut resp = response_with(&base());
        resp.files.insert("sandbox.txt".to_owned(), report.to_vec());
        let d = (SlangExchange { sandbox })
            .response(&input, resp)
            .err()
            .unwrap_or_else(|| panic!("accepted {report:?}"));
        assert_eq!(d.code().as_str(), "RTL0437");
        assert_eq!(d.message, msg);
    }
}

#[test]
fn response_maps_diags() {
    let mut ex = base();
    for (severity, name) in [
        (DiagSeverity::Error, "expected-semi"),
        (DiagSeverity::Warning, "unused-def"),
        (DiagSeverity::Note, "note-prev"),
    ] {
        ex.diags.push(SlangDiag {
            severity,
            name: name.into(),
            msg: format!("message of {name}"),
            span: Some(Span {
                file: 0,
                start: 4,
                end: 9,
            }),
        });
    }
    ex.diags.push(SlangDiag {
        severity: DiagSeverity::Error,
        name: "nospan".into(),
        msg: "m".into(),
        span: None,
    });
    let input = SlangInput { bundle: Vec::new() };
    let out = match SlangExchange::default().response(&input, response_with(&ex)) {
        Ok(Outcome::Done(o)) => o,
        other => panic!("{other:?}"),
    };
    assert_eq!(out.exchange, ex);
    let got: Vec<(&str, Severity)> = out
        .diags
        .iter()
        .map(|d| (d.code().as_str(), d.severity()))
        .collect();
    assert_eq!(
        got,
        [
            ("RTL0401", Severity::Error),
            ("RTL0402", Severity::Warning),
            ("RTL0403", Severity::Note),
            ("RTL0401", Severity::Error),
        ]
    );
    let d = &out.diags[1];
    assert_eq!(d.message, "message of unused-def");
    assert_eq!(d.payload, serde_json::json!({"slang": "unused-def"}));
    assert_eq!(
        d.locations,
        vec![Location::Span {
            file: "test.sv".into(),
            start: 4,
            end: 9
        }]
    );
    assert_eq!(out.diags[3].locations, Vec::<Location>::new());
}

#[test]
fn response_exit_code_is_rtl0110() {
    let input = SlangInput { bundle: Vec::new() };
    let resp = Response {
        exit: 3,
        stderr: b"boom".to_vec(),
        ..Response::default()
    };
    let d = SlangExchange::default()
        .response(&input, resp)
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert_eq!(d.code(), codes::SLANG_FAILED);
    assert!(
        d.message.contains("exit code 3") && d.message.contains("boom"),
        "{}",
        d.message
    );
    assert_eq!(d.payload, serde_json::json!({"exit": 3, "stderr": "boom"}));
    // The tail of a long stderr is kept.
    let long = [vec![b'x'; 5000], b"END".to_vec()].concat();
    let resp = Response {
        exit: 1,
        stderr: long,
        ..Response::default()
    };
    let d = SlangExchange::default()
        .response(&input, resp)
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert!(
        d.message.ends_with("END") && d.message.len() < 2300,
        "{}",
        d.message.len()
    );
    // Exit 0 without the file: the runner reports `WRK0104` first, so the exchange reads an
    // empty file.
    let d = SlangExchange::default()
        .response(&input, landlock_response())
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert_eq!(d.code(), codes::EXCHANGE_INVALID);
}

#[test]
fn response_passes_exchange_errors_through() {
    let input = SlangInput { bundle: Vec::new() };
    let mut resp = landlock_response();
    resp.files.insert("exchange.json".to_owned(), b"{".to_vec());
    let d = SlangExchange::default()
        .response(&input, resp)
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert_eq!(d.code(), codes::EXCHANGE_INVALID);
}

/// A valid exchange with one `always_comb` whose body is `for (;;) break;` followed by
/// `y = l` of a declared local `l`, and a case statement.
fn statements_base() -> Exchange {
    use super::model::{CaseItem, CaseKind, Check, InsideItem, Stmt};
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("top");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    let l = m.var("l", VarKind::Local, t4);
    let brk = m.stmt(Stmt::Break { span: span() });
    let lp = m.stmt(Stmt::For {
        init: vec![],
        cond: None,
        step: vec![],
        body: brk,
        span: span(),
    });
    let (rl, ry) = (m.refv(l), m.refv(y));
    let set = m.stmt_assign(ry, rl, false);
    let (lo, hi, ra) = (m.konst(t4, "1"), m.konst(t4, "2"), m.refv(a));
    let member = m.expr(Expr::Inside {
        a: ra,
        items: vec![InsideItem {
            lo: Some(lo),
            hi: Some(hi),
        }],
        ty: t1,
        span: span(),
    });
    let sel = m.refv(a);
    let empty = m.stmt(Stmt::Empty { span: span() });
    let case = m.stmt(Stmt::Case {
        kind: CaseKind::Case,
        check: Check::None,
        sel,
        items: vec![CaseItem {
            matches: vec![member],
            ranges: vec![],
            body: empty,
        }],
        default: None,
        span: span(),
    });
    let body = m.stmt_block(&[lp, set, case]);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

#[test]
fn statement_rules_are_checked() {
    use super::model::{CaseKind, Stmt};
    let ok = statements_base();
    assert!(read(&write(&ok)).is_ok());
    let find = |e: &Exchange, f: fn(&Stmt) -> bool| e.modules[0].stmts.iter().position(f).unwrap();
    // A `break` outside a loop.
    let mut e = ok.clone();
    let lp = find(&e, |s| matches!(s, Stmt::For { .. }));
    let brk = find(&e, |s| matches!(s, Stmt::Break { .. }));
    e.modules[0].stmts[lp] = Stmt::Block {
        items: vec![u32::try_from(brk).unwrap()],
        span: span(),
    };
    rule(
        &write(&e),
        &codes::JUMP_OUTSIDE,
        "`break` is not inside a loop of its body",
    );
    // A `return` in a procedure.
    let mut e = ok.clone();
    e.modules[0].stmts[brk] = Stmt::Return {
        e: None,
        span: span(),
    };
    rule(
        &write(&e),
        &codes::JUMP_OUTSIDE,
        "`return` is not inside a subroutine",
    );
    // An `inside` expression as an item of `case inside`.
    let mut e = ok.clone();
    let case = find(&e, |s| matches!(s, Stmt::Case { .. }));
    if let Stmt::Case { kind, .. } = &mut e.modules[0].stmts[case] {
        *kind = CaseKind::Inside;
    }
    rule(
        &write(&e),
        &codes::CASE_INSIDE_ITEM,
        "an item of a `case inside` is an `inside` expression",
    );
    // A value range on an item of a plain `case`.
    let mut e = ok.clone();
    let case = find(&e, |s| matches!(s, Stmt::Case { .. }));
    if let Stmt::Case { items, .. } = &mut e.modules[0].stmts[case] {
        items[0].matches.clear();
        items[0].ranges.push(InsideItem { lo: None, hi: None });
    }
    rule(
        &write(&e),
        &codes::CASE_RANGE_KIND,
        "has value ranges and the case is not `inside`",
    );
    // The same item is well formed in a `case inside`: `$` bounds are null.
    if let Stmt::Case { kind, .. } = &mut e.modules[0].stmts[case] {
        *kind = CaseKind::Inside;
    }
    assert!(read(&write(&e)).is_ok());
    // A local variable with no declaration.
    let mut e = ok.clone();
    let decl = find(&e, |s| matches!(s, Stmt::Local { .. }));
    e.modules[0].stmts[decl] = Stmt::Empty { span: span() };
    rule(
        &write(&e),
        &codes::LOCAL_UNDECLARED,
        "the local variable `l` is used with no `local` statement in scope",
    );
}
