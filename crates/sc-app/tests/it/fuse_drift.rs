//! The drift guard of fused sums: the same sum, written once as a small expression tree, is
//! built as Word IR and lowered by synthesis (`sc-synth` `csa_merge.rs` and `lower/macc.rs`) and built as a gold
//! model and planned by the fused blaster (`craft-model` `blast/fuse.rs`). Both sides must
//! find the same trees: the same number of them, each with the same width and the same
//! addends in the same order (sign, shift, kind). Synthesis and sign-off are trusted
//! separately, and sign-off proves equivalence on whatever structure the gold has, so a rule
//! that changes on one side only is not a wrong result but a slow sign-off; this test keeps the
//! two sides in step. Needs `SC_SKY130_HD`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "test code"
)]

use std::sync::{Arc, OnceLock};

use craft_db::{Addend, Db, Ext, LibSet, LoadedLib};
use craft_word::{Bits, OpKind, OpSpec, ValueId, VerifyOptions, WModuleId, WordIr, verify};
use fc_equiv::model::blast::fuse::{TermKind, TermShape, TreeShape, shapes};
use fc_equiv::model::ir::{Bits4, Module, Node, Op, Sig, SigId};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::{DontUse, LowerOpts, MatchLib, lower};

/// A sum, as both sides read it.
#[derive(Clone, Debug)]
enum E {
    /// Input `i`.
    In(usize),
    Const(u64),
    Add(Box<E>, Box<E>),
    Sub(Box<E>, Box<E>),
    Neg(Box<E>),
    Mul(Box<E>, Box<E>),
    /// A shift left by a constant.
    Shl(Box<E>, u64),
    Zext(Box<E>),
    Sext(Box<E>),
    /// The value of the inner sum at `n` bits, zero extended to the width of the sum.
    ZextN(u32, Box<E>),
    /// The value of the inner sum at `n` bits, sign extended to the width of the sum.
    SextN(u32, Box<E>),
}

use E::{Add, Const, In, Mul, Neg, Sext, SextN, Shl, Sub, Zext, ZextN};

#[allow(
    clippy::unnecessary_box_returns,
    reason = "short name for the expression builders"
)]
fn b(e: E) -> Box<E> {
    Box::new(e)
}

const W: u32 = 8;

/// The width of input `i`: 8 bits, 3 bits for the narrow ones (index 3 and 4), 1 bit for index 5.
fn in_width(i: usize) -> u32 {
    match i {
        5 => 1,
        3 | 4 => 3,
        _ => W,
    }
}

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(sky130(), &DontUse::none()).unwrap())
}

// ---- the synthesis side -----------------------------------------------------------------------

fn value(ir: &WordIr, op: craft_word::OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn word(ir: &mut WordIr, m: WModuleId, ins: &[ValueId], e: &E, w: u32) -> ValueId {
    let nary = |ir: &mut WordIr, kind: OpKind, args: &[ValueId]| {
        let op = ir
            .add_op(m, OpSpec::Nary { kind, args }, None, None)
            .unwrap();
        value(ir, op)
    };
    match e {
        In(i) => ins[*i],
        Const(v) => {
            let bits = Bits::from_u64(w, *v).unwrap();
            let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
            value(ir, op)
        }
        Add(x, y) | Sub(x, y) | Mul(x, y) => {
            let (vx, vy) = (word(ir, m, ins, x, w), word(ir, m, ins, y, w));
            let kind = match e {
                Add(..) => OpKind::Add,
                Sub(..) => OpKind::Sub,
                _ => OpKind::Mul,
            };
            nary(ir, kind, &[vx, vy])
        }
        Neg(x) => {
            let vx = word(ir, m, ins, x, w);
            nary(ir, OpKind::Neg, &[vx])
        }
        Shl(x, k) => {
            let vx = word(ir, m, ins, x, w);
            let bits = Bits::from_u64(w, *k).unwrap();
            let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
            let amount = value(ir, op);
            nary(ir, OpKind::Shl, &[vx, amount])
        }
        Zext(x) | Sext(x) | ZextN(_, x) | SextN(_, x) => {
            // The operand is an input narrower than the sum, or an inner sum of `n` bits.
            let inner = if let ZextN(n, _) | SextN(n, _) = e {
                *n
            } else {
                w
            };
            let vx = word(ir, m, ins, x, inner);
            let kind = if matches!(e, Zext(_) | ZextN(..)) {
                OpKind::Zext
            } else {
                OpKind::Sext
            };
            let op = ir
                .add_op(
                    m,
                    OpSpec::Ext {
                        kind,
                        a: vx,
                        width: w,
                    },
                    None,
                    None,
                )
                .unwrap();
            value(ir, op)
        }
    }
}

/// The trees synthesis lowers: width and addends in order.
fn synth_shapes(e: &E, used: usize) -> Vec<TreeShape> {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = (0..used)
        .map(|i| {
            let op = ir
                .add_op(
                    m,
                    OpSpec::Input {
                        name: &format!("i{i}"),
                        width: in_width(i),
                    },
                    None,
                    None,
                )
                .unwrap();
            value(&ir, op)
        })
        .collect();
    let y = word(&mut ir, m, &ins, e, W);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..4 {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    let table = db.snapshot().design.dp_regions.clone();
    let report = verify(&ir, &table, &VerifyOptions::structural(1000));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    let opts = LowerOpts {
        arith_regions: Some(4),
        ..LowerOpts::default()
    };
    let ir = sc_synth::csa_merge(&ir, &sc_synth::CsaCfg::default())
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0;
    let l = lower(&ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let mut out = Vec::new();
    for (k, a) in l.region_addends.iter().enumerate() {
        if a.is_empty() {
            continue;
        }
        out.push(TreeShape {
            width: l.regions[k].1.width,
            terms: a.iter().map(term_of).collect(),
        });
    }
    out
}

fn term_of(a: &Addend) -> TermShape {
    TermShape {
        neg: a.neg,
        shift: a.shift,
        kind: if a.product {
            TermKind::Product
        } else {
            match a.ext {
                Ext::None => TermKind::Plain,
                Ext::Zero => TermKind::Zext,
                Ext::Sign => TermKind::Sext,
            }
        },
    }
}

// ---- the sign-off side ------------------------------------------------------------------------

struct G {
    m: Module,
}

impl G {
    fn sig(&mut self, w: u32) -> SigId {
        self.m.sigs.push(Sig {
            width: w,
            name: None,
        });
        SigId(u32::try_from(self.m.sigs.len() - 1).unwrap())
    }
    fn node(&mut self, op: Op, args: &[SigId], w: u32) -> SigId {
        let out = self.sig(w);
        self.m.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
    }
    fn build(&mut self, ins: &[SigId], e: &E, w: u32) -> SigId {
        match e {
            In(i) => ins[*i],
            Const(v) => self.node(Op::Const(Bits4::from_u64(w, *v)), &[], w),
            Add(x, y) | Sub(x, y) | Mul(x, y) => {
                let (a, c) = (self.build(ins, x, w), self.build(ins, y, w));
                let op = match e {
                    Add(..) => Op::Add,
                    Sub(..) => Op::Sub,
                    _ => Op::Mul,
                };
                self.node(op, &[a, c], w)
            }
            Neg(x) => {
                let a = self.build(ins, x, w);
                self.node(Op::Neg, &[a], w)
            }
            Shl(x, k) => {
                let a = self.build(ins, x, w);
                let amount = self.node(Op::Const(Bits4::from_u64(32, *k)), &[], 32);
                self.node(Op::Shl, &[a, amount], w)
            }
            Zext(x) | Sext(x) | ZextN(_, x) | SextN(_, x) => {
                let inner = if let ZextN(n, _) | SextN(n, _) = e {
                    *n
                } else {
                    w
                };
                let a = self.build(ins, x, inner);
                self.node(
                    Op::Ext {
                        signed: matches!(e, Sext(_) | SextN(..)),
                        width: w,
                    },
                    &[a],
                    w,
                )
            }
        }
    }
}

fn gold_shapes(e: &E, used: usize) -> Vec<TreeShape> {
    let mut g = G {
        m: Module {
            name: "top".into(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        },
    };
    let ins: Vec<SigId> = (0..used).map(|i| g.sig(in_width(i))).collect();
    g.build(&ins, e, W);
    shapes(&g.m)
}

// ---- the sums ---------------------------------------------------------------------------------

fn sums() -> Vec<(&'static str, E, usize)> {
    let (a, bb, c) = (|| In(0), || In(1), || In(2));
    vec![
        ("a+b+c", Add(b(Add(b(a()), b(bb()))), b(c())), 3),
        ("c-a-b", Sub(b(Sub(b(c()), b(a()))), b(bb())), 3),
        ("-(a+b+c)", Neg(b(Add(b(Add(b(a()), b(bb()))), b(c())))), 3),
        (
            "a-(b-c)+c",
            Add(b(Sub(b(a()), b(Sub(b(bb()), b(c()))))), b(c())),
            3,
        ),
        (
            "(a<<2)+b-c",
            Sub(b(Add(b(Shl(b(a()), 2)), b(bb()))), b(c())),
            3,
        ),
        (
            "((a<<1)<<2)+b+c",
            Add(b(Add(b(Shl(b(Shl(b(a()), 1)), 2)), b(bb()))), b(c())),
            3,
        ),
        (
            "(a<<w)+b+c: dropped addend",
            Add(b(Add(b(Shl(b(a()), 8)), b(bb()))), b(c())),
            3,
        ),
        ("a*b+c", Add(b(Mul(b(a()), b(bb()))), b(c())), 3),
        ("c-a*b", Sub(b(c()), b(Mul(b(a()), b(bb())))), 3),
        ("-(a*b+c)", Neg(b(Add(b(Mul(b(a()), b(bb()))), b(c())))), 3),
        (
            "(a*b<<1)+c",
            Add(b(Shl(b(Mul(b(a()), b(bb()))), 1)), b(c())),
            3,
        ),
        (
            "a*K+b+c",
            Add(b(Add(b(Mul(b(a()), b(Const(0xb5)))), b(bb()))), b(c())),
            3,
        ),
        (
            "c+zext(d)+sext(e)",
            Add(b(Add(b(c()), b(Zext(b(In(3)))))), b(Sext(b(In(4))))),
            5,
        ),
        (
            "sext(d)*sext(e)+c",
            Add(b(Mul(b(Sext(b(In(3)))), b(Sext(b(In(4)))))), b(c())),
            5,
        ),
        (
            "a*b+sext(d)*sext(e)",
            Add(
                b(Mul(b(a()), b(bb()))),
                b(Mul(b(Sext(b(In(3)))), b(Sext(b(In(4)))))),
            ),
            5,
        ),
        // Exact extensions: the inner sum joins when its integer value fits its width.
        (
            "zext4(zext(d)+zext(e))+c",
            Add(
                b(ZextN(4, b(Add(b(Zext(b(In(3)))), b(Zext(b(In(4)))))))),
                b(c()),
            ),
            5,
        ),
        (
            "sext4(sext(d)+sext(e))+c",
            Add(
                b(SextN(4, b(Add(b(Sext(b(In(3)))), b(Sext(b(In(4)))))))),
                b(c()),
            ),
            5,
        ),
        (
            "(zext6(zext(d)*zext(e))<<1)+c+a",
            Add(
                b(Add(
                    b(Shl(
                        b(ZextN(6, b(Mul(b(Zext(b(In(3)))), b(Zext(b(In(4)))))))),
                        1,
                    )),
                    b(c()),
                )),
                b(a()),
            ),
            5,
        ),
        (
            "zext4(zext(d)+9)+c+a: reaches 16",
            Add(
                b(Add(
                    b(ZextN(4, b(Add(b(Zext(b(In(3)))), b(Const(9)))))),
                    b(c()),
                )),
                b(a()),
            ),
            5,
        ),
        (
            "zext4(zext(d)-zext(e))+c+a: below zero",
            Add(
                b(Add(
                    b(ZextN(4, b(Sub(b(Zext(b(In(3)))), b(Zext(b(In(4)))))))),
                    b(c()),
                )),
                b(a()),
            ),
            5,
        ),
        (
            "zext4(bit*5)+c+a: constant with a 0 top bit",
            Add(
                b(Add(
                    b(ZextN(4, b(Mul(b(Zext(b(In(5)))), b(Const(5)))))),
                    b(c()),
                )),
                b(a()),
            ),
            6,
        ),
        (
            "zext4(bit*13)+c+a: constant with the top bit set",
            Add(
                b(Add(
                    b(ZextN(4, b(Mul(b(Zext(b(In(5)))), b(Const(13)))))),
                    b(c()),
                )),
                b(a()),
            ),
            6,
        ),
        ("a+b: stays an adder", Add(b(a()), b(bb())), 2),
        ("a+a+b", Add(b(Add(b(a()), b(a()))), b(bb())), 2),
    ]
}

#[test]
fn synthesis_and_the_fused_gold_find_the_same_trees() {
    for (name, e, used) in sums() {
        let s = synth_shapes(&e, used);
        let g = gold_shapes(&e, used);
        assert_eq!(s, g, "{name}: synthesis {s:?}, gold {g:?}");
    }
}

#[test]
fn the_guard_sees_trees_at_all() {
    // The comparison is not empty on both sides for the sums that have trees.
    let all = sums();
    let (_, e, used) = &all[0];
    assert_eq!(synth_shapes(e, *used).len(), 1);
    assert_eq!(gold_shapes(e, *used).len(), 1);
    let (_, e, used) = all
        .iter()
        .find(|(n, ..)| *n == "a+b: stays an adder")
        .unwrap();
    assert_eq!(synth_shapes(e, *used), Vec::<TreeShape>::new());
    assert_eq!(gold_shapes(e, *used), Vec::<TreeShape>::new());
}
