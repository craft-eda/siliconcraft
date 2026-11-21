//! The hierarchy mapping end to end: a golden design mapped from the recorded slang AST of
//! `sc-equiv-rtl`, compared with a hand-built implementation through the miter and the bounded
//! search.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::path::PathBuf;
use std::time::Duration;

use sc_equiv::aig::Aig;
use sc_equiv::model::ir::{
    Bit4, Bits4, DeclName, Dir, Model, Module, ModuleId, Node, Op, Port, Sig, SigId,
};
use sc_equiv::model::miter::{MiterSpec, build};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::rtl::json::read;
use sc_equiv::search::SearchBudget;
use sc_equiv::search::bmc::{BmcResult, bmc};

type J = serde_json::Value;

fn augment(v: &mut J) {
    match v {
        J::Object(o) => {
            match o.get("kind").and_then(J::as_str) {
                Some("PredefinedIntegerType") => {
                    o.insert("isSigned".into(), J::Bool(true));
                }
                Some("PackedStructType" | "PackedUnionType") => {
                    o.insert("isSigned".into(), J::Bool(false));
                }
                Some("Conversion") => {
                    o.insert("conversionKind".into(), J::from("Propagated"));
                }
                _ => {}
            }
            o.values_mut().for_each(augment);
        }
        J::Array(a) => a.iter_mut().for_each(augment),
        _ => {}
    }
}

fn gold(name: &str) -> Model {
    let p = PathBuf::from(crate::manifest_dir())
        .join("../sc-equiv-rtl/tests/ast")
        .join(format!("{name}.json"));
    let mut v: J = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    augment(&mut v);
    let (ast, _) = read(&serde_json::to_vec(&v).unwrap()).unwrap();
    sc_equiv::rtl::map::map(&ast, name, None, &Rules::exact()).unwrap_or_else(|d| panic!("{d:?}"))
}

struct B(Module);

impl B {
    fn new() -> B {
        B(Module {
            name: "top".to_owned(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        })
    }
    fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.0.sigs.len() - 1).unwrap())
    }
    fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
        self.0.ports.push(Port {
            name: DeclName::parse(name).unwrap(),
            dir,
            sig,
        });
    }
    fn node(&mut self, op: Op, args: &[SigId], width: u32) -> SigId {
        let out = self.sig(width);
        self.0.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
    }
    fn konst(&mut self, bit: Bit4) -> SigId {
        self.node(Op::Const(Bits4::repeat(bit, 1)), &[], 1)
    }
    fn model(self) -> Model {
        Model {
            modules: vec![self.0],
            top: ModuleId(0),
            side_conditions: Vec::new(),
            wires: std::collections::BTreeMap::new(),
        }
    }
}

/// An implementation of `hier_undriven`: `y[0] = a`, and `y[1]` is `high` (tied) or undriven.
fn imp_undriven(high: Option<bool>) -> Model {
    let mut b = B::new();
    let a = b.sig(1);
    b.port("a", Dir::In, a);
    let hi = if let Some(v) = high {
        b.konst(if v { Bit4::One } else { Bit4::Zero })
    } else {
        let en = b.konst(Bit4::Zero);
        let d = b.konst(Bit4::Zero);
        b.node(Op::Tristate { en, d }, &[], 1)
    };
    let y = b.node(Op::Concat, &[hi, a], 2);
    b.port("y", Dir::Out, y);
    b.model()
}

fn miter(g: &Model, i: &Model) -> Aig {
    let spec = MiterSpec {
        clock: ClockSpec::None,
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
    };
    build(g, i, &spec, &Rules::exact())
        .unwrap_or_else(|d| panic!("{d:?}"))
        .model
}

/// Whether any bad of the miter is reached within 3 steps.
fn differs(aig: &Aig) -> bool {
    let budget = SearchBudget {
        conflicts: None,
        work: u64::MAX,
        backstop: Duration::from_secs(30),
        rounds: 4,
    };
    (0..aig.bads().len()).any(|t| match bmc(aig, u32::try_from(t).unwrap(), 3, &budget) {
        BmcResult::Trace(_) => true,
        BmcResult::NoneUpTo(_) => false,
        BmcResult::Stopped(s) => panic!("stopped: {s:?}"),
    })
}

#[test]
fn undriven_net_bit_differs_from_a_tied_bit() {
    let g = gold("hier_undriven");
    // The gold port is `y[1:0]` and the impl port `y`: they pair by their key.
    assert!(differs(&miter(&g, &imp_undriven(Some(true)))));
    assert!(differs(&miter(&g, &imp_undriven(Some(false)))));
}

#[test]
fn undriven_net_bit_matches_an_undriven_impl_bit() {
    let g = gold("hier_undriven");
    assert!(!differs(&miter(&g, &imp_undriven(None))));
}
