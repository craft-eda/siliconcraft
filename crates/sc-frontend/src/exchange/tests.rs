#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

use proptest::prelude::*;
use sc_api::diag::{Diagnostic, Location, Severity};
use sc_worker::{Budgets, Exchange as _, Outcome, Response};

use super::build::{ExBuilder, span};
use super::bundle::{BundleInput, CompilationUnit, SLANG_LIMITS, bundle};
use super::model::*;
use super::read::{read, read_limited, write};
use crate::codes;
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

/// A valid exchange: one module with two i8 inputs, an add and a shift.
fn base() -> Exchange {
    let mut b = ExBuilder::new();
    let i8t = b.bits(8, true, false);
    let i4t = b.bits(4, true, false);
    let mut m = b.module("top");
    let a = m.input("a", i8t);
    let c = m.input("c", i4t);
    let y = m.output("y", i8t);
    let ra = m.refv(a);
    let rc = m.refv(c);
    let ry = m.refv(y);
    let sum = m.binary(BinOp::Add, ra, ra);
    // The shift amount is self-determined: it may be narrower or wider than `a`.
    let sh = m.binary(BinOp::Shl, sum, rc);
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
        (0u8..27, any::<usize>(), any::<usize>()).prop_map(|(o, a, b)| Step::Binary(o, a, b)),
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

const BINARY: [BinOp; 27] = [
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
];

fn build_module(b: &mut ExBuilder, name: &str, steps: &[Step]) -> u32 {
    let widths = [1u32, 4, 8, 16];
    let ty: Vec<u32> = widths.iter().map(|w| b.bits(*w, false, false)).collect();
    let mut m = b.module(name);
    let a = m.input("a", ty[2]);
    let y = m.output("y", ty[2]);
    // (expr, width) of every value so far
    let mut vals: Vec<(u32, u32)> = vec![(m.refv(a), 8)];
    for s in steps {
        let pick = |vals: &[(u32, u32)], i: usize| vals[i % vals.len()];
        match *s {
            Step::Const(w, v) => {
                let w = usize::from(w);
                let e = m.konst(
                    ty[w],
                    &format!("{:x}", u32::from(v) & ((1 << widths[w].min(8)) - 1)),
                );
                vals.push((e, widths[w]));
            }
            Step::Unary(o, i) => {
                let (e, w) = pick(&vals, i);
                let op = UNARY[usize::from(o)];
                let r = m.unary(op, e);
                let rw = if matches!(op, UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not) {
                    w
                } else {
                    1
                };
                vals.push((r, rw));
            }
            Step::Binary(o, i, j) => {
                let (a, wa) = pick(&vals, i);
                let op = BINARY[usize::from(o)];
                // Operands of equal width, except the exempt right operand of pow and shifts.
                let same: Vec<(u32, u32)> = vals.iter().copied().filter(|v| v.1 == wa).collect();
                let (b2, _) = if matches!(op, BinOp::Pow | BinOp::Shl | BinOp::Shr | BinOp::Ashl) {
                    pick(&vals, j)
                } else {
                    pick(&same, j)
                };
                let r = m.binary(op, a, b2);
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
                vals.push((r, if one { 1 } else { wa }));
            }
            Step::Cond(c, i, j) => {
                let (c, _) = pick(&vals, c);
                let (a, wa) = pick(&vals, i);
                let same: Vec<(u32, u32)> = vals.iter().copied().filter(|v| v.1 == wa).collect();
                let (b2, _) = pick(&same, j);
                vals.push((m.cond(c, a, b2), wa));
            }
        }
    }
    let ry = m.refv(y);
    let last = vals
        .iter()
        .rev()
        .find(|v| v.1 == 8)
        .map_or(vals[0].0, |v| v.0);
    m.assign(ry, last);
    m.done()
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

/// One module that holds every kind of expression and statement.
fn every_kind() -> Exchange {
    let sp = span();
    let ty0 = 0;
    let e = |k: Expr| k;
    let exprs = vec![
        e(Expr::Const {
            value: "ff".into(),
            x: "0".into(),
            z: "0".into(),
            ty: ty0,
            span: sp,
        }),
        e(Expr::Ref {
            var: 0,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Unary {
            op: UnaryOp::AndR,
            a: 1,
            ty: 1,
            span: sp,
        }),
        e(Expr::Binary {
            op: BinOp::Add,
            a: 0,
            b: 1,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Cond {
            c: 2,
            a: 0,
            b: 1,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Inside {
            a: 1,
            items: vec![InsideItem { lo: 0, hi: 0 }],
            ty: 1,
            span: sp,
        }),
        e(Expr::Concat {
            items: vec![0, 1],
            ty: ty0,
            span: sp,
        }),
        e(Expr::Repl {
            count: 2,
            a: 1,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Conv {
            a: 1,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Index {
            base: 1,
            index: 0,
            left: 7,
            right: 0,
            elem: 1,
            ty: 1,
            span: sp,
        }),
        e(Expr::Range {
            base: 1,
            mode: RangeMode::Fixed,
            lsb_or_left: 7,
            right_or_width: 0,
            left: 7,
            right: 0,
            elem: 1,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Range {
            base: 1,
            mode: RangeMode::Up,
            lsb_or_left: 0,
            right_or_width: 4,
            left: 7,
            right: 0,
            elem: 1,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Member {
            base: 1,
            lo: 0,
            width: 4,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Field {
            base: 1,
            index: 0,
            ty: ty0,
            span: sp,
        }),
        e(Expr::Call {
            sub: 0,
            args: vec![1],
            ty: ty0,
            span: sp,
        }),
        e(Expr::Sys {
            name: "$countones".into(),
            args: vec![1],
            ty: ty0,
            span: sp,
        }),
        e(Expr::Pattern {
            items: vec![0],
            ty: ty0,
            span: sp,
        }),
        e(Expr::Assign {
            lhs: 1,
            rhs: 0,
            nonblocking: true,
            op: Some(BinOp::Add),
            ty: ty0,
            span: sp,
        }),
        e(Expr::Unsupported {
            use_: 0,
            ty: ty0,
            span: sp,
        }),
    ];
    let stmts = vec![
        Stmt::Empty { span: sp },
        Stmt::Break { span: sp },
        Stmt::Continue { span: sp },
        Stmt::Expr { e: 17, span: sp },
        Stmt::Local {
            var: 0,
            init: Some(0),
            span: sp,
        },
        Stmt::Block {
            items: vec![0, 1],
            span: sp,
        },
        Stmt::If {
            cond: 2,
            then_: 0,
            else_: Some(1),
            check: Check::Unique,
            span: sp,
        },
        Stmt::Case {
            kind: CaseKind::Casez,
            check: Check::Priority,
            sel: 1,
            items: vec![CaseItem {
                matches: vec![0],
                body: 2,
            }],
            default: Some(3),
            span: sp,
        },
        Stmt::For {
            init: vec![0],
            cond: Some(2),
            step: vec![17],
            body: 1,
            span: sp,
        },
        Stmt::Repeat {
            count: 0,
            body: 0,
            span: sp,
        },
        Stmt::While {
            cond: 2,
            body: 0,
            span: sp,
        },
        Stmt::DoWhile {
            body: 0,
            cond: 2,
            span: sp,
        },
        Stmt::Foreach {
            array: 1,
            vars: vec![Some(0), None],
            body: 0,
            span: sp,
        },
        Stmt::Return {
            e: Some(0),
            span: sp,
        },
        Stmt::Return { e: None, span: sp },
        Stmt::Unsupported { use_: 0, span: sp },
    ];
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
        vars: vec![Var {
            name: "a".into(),
            kind: VarKind::Local,
            ty: ty0,
            init: Some(0),
            span: sp,
        }],
        exprs,
        stmts,
        assigns: vec![Assign {
            lhs: 1,
            rhs: 0,
            span: sp,
        }],
        procs: vec![Proc {
            kind: ProcKind::AlwaysFf,
            timing: Timing::Events {
                events: vec![
                    Event {
                        edge: Edge::Neg,
                        expr: 1,
                    },
                    Event {
                        edge: Edge::Any,
                        expr: 1,
                    },
                ],
            },
            body: 5,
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
            body: 13,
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
            Type::Bits {
                width: 8,
                signed: false,
                four_state: true,
            },
            Type::Bits {
                width: 1,
                signed: false,
                four_state: false,
            },
            Type::Array {
                elem: 0,
                left: -1,
                right: 2,
            },
            Type::Struct {
                fields: vec![Field {
                    name: "f".into(),
                    ty: 1,
                }],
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
    assert_eq!(read(&bytes), Ok(ex));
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
    assert!(s.contains("\"left\":-1"));
}

// ---- pinned bytes --------------------------------------------------------------------

const PINNED: &str = concat!(
    r#"{"format":"sc-slang-exchange","version":1,"slang":"slang-12.0","files":[{"path":"a.sv"}],"#,
    r#""diags":[{"severity":"warning","name":"unused","msg":"x","span":{"file":0,"start":1,"end":2}},"#,
    r#"{"severity":"note","name":"n","msg":"","span":null}],"#,
    r#""constructs":[{"context":"module","name":"initial","span":{"file":0,"start":3,"end":4}}],"#,
    r#""types":[{"k":"bits","width":8,"signed":false,"four_state":false}],"modules":["#,
    r#"{"def":"l\u0001af","params":[{"name":"W","value":"8"}],"span":{"file":0,"start":0,"end":9},"#,
    r#""ports":[{"name":"a","dir":"in","var":0},{"name":"y","dir":"out","var":1}],"#,
    r#""vars":[{"name":"a","kind":"wire","ty":0,"init":null,"span":{"file":0,"start":0,"end":1}},"#,
    r#"{"name":"y","kind":"wire","ty":0,"init":null,"span":{"file":0,"start":0,"end":1}}],"#,
    r#""exprs":[{"k":"ref","var":0,"ty":0,"span":{"file":0,"start":0,"end":1}},"#,
    r#"{"k":"ref","var":1,"ty":0,"span":{"file":0,"start":0,"end":1}}],"stmts":[],"#,
    r#""assigns":[{"lhs":1,"rhs":0,"span":{"file":0,"start":0,"end":1}}],"procs":[],"insts":[],"subs":[]},"#,
    r#"{"def":"é\"\\/","params":[],"span":{"file":0,"start":0,"end":9},"ports":[],"vars":[],"exprs":[],"#,
    r#""stmts":[],"assigns":[],"procs":[],"#,
    r#""insts":[{"name":"u","module":0,"conns":[null,null],"span":{"file":0,"start":0,"end":1}}],"subs":[]}],"#,
    r#""top":[1]}"#
);

#[test]
fn canonical_bytes_pinned() {
    let ex =
        read(PINNED.as_bytes()).unwrap_or_else(|d| panic!("{}: {}", d.code.as_str(), d.message));
    assert_eq!(ex.modules[0].def, "l\u{1}af");
    assert_eq!(ex.modules[1].def, "é\"\\/");
    assert_eq!(ex.diags[1].span, None);
    assert_eq!(write(&ex), PINNED.as_bytes());
}

// ---- hostile input -------------------------------------------------------------------

fn rule(bytes: &[u8], code: &sc_api::diag::Code, detail: &str) {
    let d = err(bytes);
    assert_eq!(d.code, *code, "{}", d.message);
    assert_eq!(d.severity, Severity::Error);
    assert!(
        d.message.contains(detail),
        "`{detail}` not in `{}`",
        d.message
    );
}

#[test]
fn hostile_exchanges() {
    let good = write(&base());
    let s = String::from_utf8(good.clone()).unwrap_or_default();

    // The valid base is accepted.
    assert!(read(&good).is_ok());

    // Truncated.
    let d = err(&good[..good.len() - 5]);
    assert_eq!(d.code, codes::EXCHANGE_INVALID);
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
    // Another version.
    let v2 = s.replacen("\"version\":1", "\"version\":2", 1);
    rule(v2.as_bytes(), &codes::EXCHANGE_VERSION, "version 2");
    let fmt = s.replacen("sc-slang-exchange", "other", 1);
    rule(fmt.as_bytes(), &codes::EXCHANGE_VERSION, "`other`");
    // An extra space after a colon.
    let sp = s.replacen("\"version\":1", "\"version\": 1", 1);
    let at = s.find("\"version\":").unwrap_or(0) + "\"version\":".len();
    let d = err(sp.as_bytes());
    assert_eq!(d.code, codes::EXCHANGE_NOT_CANONICAL);
    assert_eq!(d.payload["offset"], at);
    assert!(d.message.contains(&format!("offset {at}")), "{}", d.message);
    // A missing optional member is not canonical either.
    let miss = s.replacen("\"init\":null,", "", 1);
    assert_eq!(err(miss.as_bytes()).code, codes::EXCHANGE_NOT_CANONICAL);
    // Trailing bytes.
    let d = err(&[good.clone(), b"\n".to_vec()].concat());
    assert_eq!(d.code, codes::EXCHANGE_NOT_CANONICAL);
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
    // An operand equal to its own index.
    let own = mutated(|e| {
        if let Expr::Binary { a, .. } = &mut e.modules[0].exprs[3] {
            *a = 3;
        }
    });
    rule(&own, &codes::INDEX_FORWARD, "expr 3, which is not below 3");
    // Add of i8 and i4.
    let narrow = mutated(|e| {
        if let Expr::Binary { b, .. } = &mut e.modules[0].exprs[3] {
            *b = 1;
        }
    });
    rule(&narrow, &codes::WIDTH_RULE, "operand widths 8 and 4");
    // A constant that does not fit.
    let wide = mutated(|e| {
        e.modules[0].exprs.push(Expr::Const {
            value: "100".into(),
            x: "0".into(),
            z: "0".into(),
            ty: 0,
            span: span(),
        });
    });
    rule(
        &wide,
        &codes::WIDTH_RULE,
        "needs 9 bits but the type has width 8",
    );
    let lead = mutated(|e| {
        e.modules[0].exprs.push(Expr::Const {
            value: "01".into(),
            x: "0".into(),
            z: "0".into(),
            ty: 0,
            span: span(),
        });
    });
    rule(
        &lead,
        &codes::WIDTH_RULE,
        "not lower-case hex without leading zeros",
    );
    // Overlapping masks, and value bits under a mask.
    let both = mutated(|e| {
        e.modules[0].exprs.push(Expr::Const {
            value: "0".into(),
            x: "3".into(),
            z: "2".into(),
            ty: 0,
            span: span(),
        });
    });
    rule(&both, &codes::WIDTH_RULE, "masks `x` and `z` overlap");
    let under = mutated(|e| {
        e.modules[0].exprs.push(Expr::Const {
            value: "1".into(),
            x: "1".into(),
            z: "0".into(),
            ty: 0,
            span: span(),
        });
    });
    rule(&under, &codes::WIDTH_RULE, "value bits set under");
    // A bad type width.
    rule(
        &mutated(|e| {
            e.types.push(Type::Bits {
                width: 0,
                signed: false,
                four_state: false,
            });
        }),
        &codes::WIDTH_RULE,
        "width 0",
    );
    rule(
        &mutated(|e| {
            e.types.push(Type::Bits {
                width: (1 << 24) + 1,
                signed: false,
                four_state: false,
            });
        }),
        &codes::WIDTH_RULE,
        "width 16777217",
    );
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
    // Compare results have width 1.
    let cmp = mutated(|e| {
        if let Expr::Binary { op, .. } = &mut e.modules[0].exprs[3] {
            *op = BinOp::Eq;
        }
    });
    rule(
        &cmp,
        &codes::WIDTH_RULE,
        "compare has result width 8, not 1",
    );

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
            module: 0,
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
            module: 1,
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
fn shift_amount_wider_than_a_is_accepted() {
    let mut b = ExBuilder::new();
    let n4 = b.bits(4, false, false);
    let n16 = b.bits(16, false, false);
    let mut m = b.module("top");
    let a = m.input("a", n4);
    let s = m.input("s", n16);
    let ra = m.refv(a);
    let rs = m.refv(s);
    for op in [BinOp::Shl, BinOp::Shr, BinOp::Ashl, BinOp::Ashr, BinOp::Pow] {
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
    assert_eq!(err(&bytes).code, codes::INDEX_RANGE);
    // A forward index and an unreachable module: the order pass runs first.
    let bytes = mutated(|e| {
        e.top = vec![];
        if let Expr::Binary { a, .. } = &mut e.modules[0].exprs[3] {
            *a = 3;
        }
    });
    assert_eq!(err(&bytes).code, codes::INDEX_FORWARD);
}

#[test]
fn too_large_is_rtl0107() {
    let good = write(&base());
    assert!(read_limited(&good, good.len()).is_ok());
    let Err(d) = read_limited(&good, good.len() - 1) else {
        panic!("accepted")
    };
    assert_eq!(d.code, codes::EXCHANGE_TOO_LARGE);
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
        m.exprs.push(Expr::Binary {
            op: BinOp::Add,
            a: i - 1,
            b: 0,
            ty: 0,
            span: span(),
        });
    }
    let bytes = write(&ex);
    let back = read(&bytes).unwrap_or_else(|d| panic!("{}: {}", d.code.as_str(), d.message));
    assert_eq!(back.modules[0].exprs.len(), 100_000);
    // One forward operand at the far end is still found.
    if let Expr::Binary { a, .. } = &mut ex.modules[0].exprs[99_999] {
        *a = 99_999;
    }
    let d = err(&write(&ex));
    assert_eq!(d.code, codes::INDEX_FORWARD);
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
    };
    let want = concat!(
        r#"{"format":"sc-slang-request","version":1,"unit":"single","#,
        r#""sources":[{"path":"a.sv","text":"module a; endmodule"}],"headers":[],"include_dirs":[],"#,
        r#""defines":[{"name":"X","value":null},{"name":"Y","value":"1\"2"}],"top":["a"],"params":[],"#,
        r#""limits":{"max_hierarchy_depth":128,"max_generate_steps":131072,"max_constexpr_depth":128,"#,
        r#""max_constexpr_steps":1000000,"max_instance_array":65535}}"#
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
}

fn response_with(ex: &Exchange) -> Response {
    let mut r = Response::default();
    r.files.insert("exchange.json".to_owned(), write(ex));
    r
}

#[test]
fn request_places_the_bundle() {
    let input = SlangInput {
        bundle: b"{}".to_vec(),
    };
    let req = SlangExchange
        .request(&input, Budgets { conflicts: 7 })
        .unwrap_or_else(|d| panic!("{}", d.message));
    assert_eq!(SlangExchange.worker(), "slang");
    assert_eq!(
        req.args,
        ["--request", "bundle.json", "--out", "exchange.json"]
    );
    assert_eq!(req.files, vec![("bundle.json".to_owned(), b"{}".to_vec())]);
    assert_eq!(req.outputs, vec!["exchange.json".to_owned()]);
    assert_eq!(req.stdin, Vec::<u8>::new());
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
    let out = match SlangExchange.response(&input, response_with(&ex)) {
        Ok(Outcome::Done(o)) => o,
        other => panic!("{other:?}"),
    };
    assert_eq!(out.exchange, ex);
    let got: Vec<(&str, Severity)> = out
        .diags
        .iter()
        .map(|d| (d.code.as_str(), d.severity))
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
    let d = SlangExchange
        .response(&input, resp)
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert_eq!(d.code, codes::SLANG_FAILED);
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
    let d = SlangExchange
        .response(&input, resp)
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert!(
        d.message.ends_with("END") && d.message.len() < 2300,
        "{}",
        d.message.len()
    );
    // Exit 0 without the file is a failure too.
    let d = SlangExchange
        .response(&input, Response::default())
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert_eq!(d.code, codes::SLANG_FAILED);
    assert!(d.message.contains("no exchange file"), "{}", d.message);
}

#[test]
fn response_passes_exchange_errors_through() {
    let input = SlangInput { bundle: Vec::new() };
    let mut resp = Response::default();
    resp.files.insert("exchange.json".to_owned(), b"{".to_vec());
    let d = SlangExchange
        .response(&input, resp)
        .err()
        .unwrap_or_else(|| panic!("accepted"));
    assert_eq!(d.code, codes::EXCHANGE_INVALID);
}
