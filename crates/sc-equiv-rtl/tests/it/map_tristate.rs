#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The tristate mapping on the recorded worker output (`tests/ast/tristate_*.json`, written by
//! `cargo xtask equiv record` from `tests/rtl/tristate_*.sv`).

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use std::collections::BTreeMap;

use sc_equiv_model::aig::{Aig, AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{Bit4, Bits4, Dir, Model, Module, Op};
use sc_equiv_model::miter::{MiterSpec, build};
use sc_equiv_model::rules::{Mutation, Rules};
use sc_equiv_model::seq::ClockSpec;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0134, EQV0138};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::expr::ExprCtx;
use sc_equiv_rtl::map::tristate::refuse_assignment_z;

type J = serde_json::Value;

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    std::fs::read(&p).unwrap()
}

fn map(name: &str) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::exact())
}

/// The compared bits that differ between the design `name`, mapped with `rules`, and a netlist that
/// drives each output bit to 0, in the first step with the inputs 0.
fn differs_from_driven_zeros(name: &str, rules: &Rules) -> Vec<String> {
    let (ast, _) = read(&bytes(name)).unwrap();
    let gold = sc_equiv_rtl::map::map(&ast, name, None, rules).unwrap();
    verify(&gold).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    let mut imp = top(&gold).clone();
    imp.nodes.clear();
    imp.insts.clear();
    for p in imp.ports.iter().filter(|p| p.dir == Dir::Out) {
        imp.nodes.push(sc_equiv_model::ir::Node {
            op: Op::Const(Bits4::repeat(Bit4::Zero, imp.sigs[p.sig.index()].width)),
            args: Vec::new(),
            out: p.sig,
        });
    }
    let used: Vec<_> = { imp.nodes.iter().map(|n| n.out) }
        .chain(imp.ports.iter().map(|p| p.sig))
        .collect();
    for (k, s) in imp.sigs.iter_mut().enumerate() {
        if !used.iter().any(|u| u.index() == k) {
            s.name = None;
        }
    }
    let imp = Model {
        modules: vec![imp],
        top: sc_equiv_model::ir::ModuleId(0),
        wires: BTreeMap::new(),
    };
    let mm = build(&gold, &imp, &none(), &Rules::exact()).unwrap();
    fired(&mm.model, &[])
}

fn ok(name: &str) -> Model {
    let m = map(name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    m
}

fn err(name: &str) -> Vec<Diagnostic> {
    map(name).expect_err(name)
}

fn top(m: &Model) -> &Module {
    &m.modules[m.top.index()]
}

fn none() -> MiterSpec {
    MiterSpec {
        clock: ClockSpec::None,
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

fn bads(a: &Aig) -> Vec<String> {
    a.bads().iter().map(|(n, _)| n.clone()).collect()
}

/// The names of the bads that fire in step 0 with exactly the inputs in `set` at 1.
fn fired(a: &Aig, set: &[&str]) -> Vec<String> {
    let init = a
        .latches()
        .iter()
        .map(|l| matches!(l.init, Init::One))
        .collect();
    let row = a.inputs().map(|(n, _)| set.contains(&n)).collect();
    let ev = eval(
        a,
        &Trace {
            init,
            steps: vec![row],
        },
    );
    a.bads()
        .iter()
        .enumerate()
        .filter(|(i, _)| ev.bad_at(*i, 0))
        .map(|(_, (n, _))| n.clone())
        .collect()
}

/// A context whose nets, ports and variables each have a signal, as the hierarchy mapping
/// declares them.
fn ctx_of(ast: &sc_equiv_rtl::ast::Ast) -> ExprCtx<'_> {
    let mut ctx = ExprCtx::new(ast, empty());
    for (i, n) in ast.nodes().iter().enumerate() {
        if matches!(n.kind.as_str(), "Net" | "Variable") {
            let s = ctx.new_sig(4).unwrap();
            ctx.symbols
                .insert(sc_equiv_rtl::ast::NodeId(u32::try_from(i).unwrap()), s);
        }
    }
    ctx
}

fn empty() -> Module {
    Module {
        name: "t".to_owned(),
        ports: Vec::new(),
        sigs: Vec::new(),
        nodes: Vec::new(),
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts: Vec::new(),
    }
}

fn tristates(m: &Model) -> usize {
    top(m)
        .nodes
        .iter()
        .filter(|n| matches!(n.op, Op::Tristate { .. }))
        .count()
}

fn resolves(m: &Model) -> Vec<usize> {
    top(m)
        .nodes
        .iter()
        .filter(|n| n.op == Op::Resolve)
        .map(|n| n.args.len())
        .collect()
}

#[test]
fn conditional_z_is_tristate() {
    let m = ok("tristate_basic");
    // The enable is the port `en`, the value the port `a`.
    let t = top(&m)
        .nodes
        .iter()
        .find_map(|n| match n.op {
            Op::Tristate { en, d } => Some((en, d, n.out)),
            _ => None,
        })
        .expect("a tristate driver");
    let port = |name: &str| {
        top(&m)
            .ports
            .iter()
            .find(|p| p.name.pieces[0].prefix == name)
            .unwrap()
            .sig
    };
    assert_eq!(t.0, port("en"));
    assert_eq!(t.1, port("a"));
    // The net is the join of its one piece, which is the driver.
    let join = top(&m).nodes.iter().find(|n| n.out == port("bus")).unwrap();
    assert_eq!(join.op, Op::Concat);
    assert_eq!(join.args, vec![t.2]);
    assert_eq!(tristates(&m), 1);
    assert!(resolves(&m).is_empty());
}

#[test]
fn two_continuous_drivers_resolve() {
    let m = ok("tristate_two");
    assert_eq!(tristates(&m), 2);
    assert_eq!(resolves(&m), vec![2]);
    // Both drivers off: not driven; one on: its value; both on: the model resolves them.
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    assert!(bads(&mm.model).contains(&"bus[0].en".to_owned()));
    assert!(fired(&mm.model, &["ea", "eb"]).is_empty());
}

#[test]
fn bits_concatenations_and_arms() {
    let m = ok("tristate_bits");
    // y[0], y[3:1], the two parts of c, n (merged enables) and f: six drivers.
    assert_eq!(tristates(&m), 6);
    assert!(resolves(&m).is_empty());
}

#[test]
fn output_logic_copy_has_net_enable() {
    let m = ok("tristate_basic");
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    let names = bads(&mm.model);
    for p in ["bus", "rd"] {
        for i in 0..4 {
            assert!(
                names.contains(&format!("{p}[{i}].en")),
                "{p}[{i}] {names:?}"
            );
        }
    }
    assert!(fired(&mm.model, &[]).is_empty());
}

#[test]
fn enable_polarity_swapped_differs() {
    let a = ok("tristate_basic");
    let b = ok("tristate_swapped");
    let mm = build(&a, &b, &none(), &Rules::exact()).unwrap();
    for set in [vec!["en"], vec![]] {
        let f = fired(&mm.model, &set);
        assert!(f.contains(&"bus[0].en".to_owned()), "{set:?}: {f:?}");
        assert!(f.contains(&"rd[0].en".to_owned()), "{set:?}: {f:?}");
    }
}

#[test]
fn z_through_port_connection() {
    let m = ok("tristate_port");
    // The driver is in the callee; the copy in the second callee keeps its drive, so the
    // parent's `rd` compares the enable.
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    let names = bads(&mm.model);
    assert!(names.contains(&"bus[0].en".to_owned()), "{names:?}");
    assert!(names.contains(&"rd[0].en".to_owned()), "{names:?}");
    assert!(fired(&mm.model, &["en"]).is_empty());
}

#[test]
fn procedural_z_to_variable_is_eqv0138() {
    // The statement kinds of a procedural block are read by the procedural mapping, so the
    // assignment is taken from the recorded file as the walk of a block would find it.
    let (ast, _) = read(&bytes("tristate_proc")).unwrap();
    let a = ast
        .nodes()
        .iter()
        .find(|n| n.kind == "Assignment")
        .expect("the assignment of the block");
    let mut ctx = ctx_of(&ast);
    let d = refuse_assignment_z(&mut ctx, a).unwrap_err();
    assert_eq!(*d[0].code(), EQV0138, "{}", d[0].message);
    assert!(
        d[0].message.contains("procedural assignment"),
        "{}",
        d[0].message
    );
}

#[test]
fn procedural_value_without_z_is_accepted() {
    let (ast, _) = read(&bytes("tristate_two")).unwrap();
    let a = ast.nodes().iter().find(|n| n.kind == "Assignment").unwrap();
    // `ea ? a : 'z` carries a z; a plain copy does not.
    let mut ctx = ctx_of(&ast);
    assert!(refuse_assignment_z(&mut ctx, a).is_err());
    let (ast, _) = read(&bytes("hier_ports")).unwrap();
    let mut ctx = ctx_of(&ast);
    for a in ast.nodes().iter().filter(|n| n.kind == "Assignment") {
        refuse_assignment_z(&mut ctx, a).unwrap();
    }
}

#[test]
fn wand_is_eqv0134() {
    let d = err("tristate_wand");
    assert_eq!(*d[0].code(), EQV0134);
    assert!(d[0].message.contains("`wand`"), "{}", d[0].message);
    // One position: the one the mapping appends, not a second one in the text.
    assert!(
        d[0].message.matches(".sv:").count() == 1 && !d[0].message.contains("line "),
        "{}",
        d[0].message
    );
}

#[test]
fn tri0_is_eqv0134() {
    let d = err("tristate_tri0");
    assert_eq!(*d[0].code(), EQV0134);
    assert!(d[0].message.contains("`tri0`"), "{}", d[0].message);
}

/// The strength of the only driver of a net decides nothing (28.12), of a three-state one too.
#[test]
fn the_strength_of_a_single_three_state_driver_keeps_its_drive() {
    let m = ok("tristate_strength");
    let drivers = |m: &Model| {
        let nodes = &top(m).nodes;
        let count = nodes.iter().filter(|n| matches!(n.op, Op::Tristate { .. }));
        count.count()
    };
    assert_eq!(drivers(&m), 1);
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    assert_eq!(
        bads(&mm.model).len(),
        8,
        "an enable and a value for each bit"
    );
}

#[test]
fn plain_and_tristate_driver_is_eqv0333_from_the_model() {
    let m = ok("tristate_plain");
    assert_eq!(resolves(&m), vec![2]);
    let e = build(&m, &m, &none(), &Rules::exact()).unwrap_err();
    assert!(e.iter().all(|d| d.code().as_str() == "EQV0333"), "{e:?}");
}

#[test]
fn data_from_an_undriven_net_through_a_port_maps_and_compares() {
    // The corpus case `tristate_var_plain` (f0.toml): `q` copies the undriven wire `b` through
    // an instance and is the data of a driver. An undriven net reads x and is not a z source.
    let m = ok("tristate_var_plain");
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    let names = bads(&mm.model);
    assert!(names.contains(&"bus[0].en".to_owned()), "{names:?}");
    for set in [vec![], vec!["ea"], vec!["eb"], vec!["ea", "eb"]] {
        assert!(fired(&mm.model, &set).is_empty(), "{set:?}");
    }
}

#[test]
fn undriven_bits_read_x_in_logic() {
    // `wire [7:0] w; assign w[3:0] = a; assign y = w + 1;` maps: the upper bits of `w` are x, so
    // are the bits of `y` that depend on them, and `y` has no drive of its own.
    let m = ok("tristate_undriven");
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    let names = bads(&mm.model);
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with("y[") && n.ends_with(".en")),
        "{names:?}"
    );
    assert!(names.contains(&"w[0].en".to_owned()), "{names:?}");
    let top = top(&m);
    let y = top
        .ports
        .iter()
        .find(|p| p.name.pieces[0].prefix == "y")
        .unwrap()
        .sig;
    let mut aig = AigBuilder::new();
    let mut ins = BTreeMap::new();
    for p in top.ports.iter().filter(|p| p.dir == Dir::In) {
        let w = top.sigs[p.sig.index()].width;
        ins.insert(
            p.sig,
            (0..w)
                .map(|i| XLit::defined(aig.input(format!("{}[{i}]", p.name))))
                .collect::<Vec<_>>(),
        );
    }
    let out = blast::comb(top, Encoding::Dual, &Rules::exact(), &mut aig, &ins, false).unwrap();
    let bits = &out.sigs[&y];
    // An x operand bit makes the whole sum x (IEEE 1800-2023 11.4.3).
    let ff = sc_equiv_model::aig::Lit::FALSE;
    assert!(bits.iter().all(|b| b.x != ff));
    // The undriven bits of `w` are x for sure, the driven ones are not.
    let w = top
        .ports
        .iter()
        .find(|p| p.name.pieces[0].prefix == "w")
        .unwrap()
        .sig;
    let wb = &out.sigs[&w];
    assert!(
        wb[4..]
            .iter()
            .all(|b| b.x == sc_equiv_model::aig::Lit::TRUE)
    );
    assert!(wb[..4].iter().all(|b| b.x == ff));
}

#[test]
fn undriven_output_still_compares_the_enable() {
    let m = ok("tristate_undriven");
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    assert!(bads(&mm.model).contains(&"w[7].en".to_owned()));
    assert!(fired(&mm.model, &[]).is_empty());
}

#[test]
fn a_deep_plain_conditional_chain_still_maps() {
    // 500 nested `?:` with no z in them: the driver walk passes them to the expression mapping.
    fn chain(v: &mut J, depth: usize) {
        match v {
            J::Object(o) => {
                if o.get("kind") == Some(&J::from("ContinuousAssign")) {
                    let a = o.get_mut("assignment").unwrap();
                    if a["right"]["kind"] == "ConditionalOp" {
                        let mut base = a["right"].clone();
                        let plain = base["left"].clone();
                        base["right"] = plain;
                        let mut cur = base.clone();
                        for _ in 1..depth {
                            let mut next = base.clone();
                            next["left"] = cur;
                            cur = next;
                        }
                        a["right"] = cur;
                        return;
                    }
                }
                o.values_mut().for_each(|x| chain(x, depth));
            }
            J::Array(a) => a.iter_mut().for_each(|x| chain(x, depth)),
            _ => {}
        }
    }
    let run = |depth: usize| {
        let mut v: J = serde_json::from_slice(&bytes("tristate_basic")).unwrap();
        chain(&mut v, depth);
        let (ast, _) = read(&serde_json::to_vec(&v).unwrap()).unwrap();
        sc_equiv_rtl::map::map(&ast, "tristate_basic", None, &Rules::exact())
    };
    let m = run(500).unwrap();
    assert_eq!(tristates(&m), 0);
    let d = run(530).unwrap_err();
    assert_eq!(d[0].code().as_str(), "EQV0125", "{}", d[0].message);
}

#[test]
fn a_local_variable_is_not_a_constant_for_the_procedural_check() {
    // `tristate_local`: the right side names a variable of the block that is not a signal of the
    // body; the check says "no z" and does not refuse with EQV0101.
    let (ast, _) = read(&bytes("tristate_local")).unwrap();
    let mut ctx = ExprCtx::new(&ast, empty());
    for a in ast.nodes().iter().filter(|n| n.kind == "Assignment") {
        refuse_assignment_z(&mut ctx, a).unwrap();
    }
}

#[test]
fn undriven_gold_against_a_driven_impl_differs_in_the_enable() {
    // Gold leaves w[7:4] undriven (drive 0); the impl drives them to 0. The enable bad of
    // the port fires for the upper bits and not for the driven ones.
    let gold = ok("tristate_undriven");
    let imp = ok("tristate_undriven_zero");
    let mm = build(&gold, &imp, &none(), &Rules::exact()).unwrap();
    let f = fired(&mm.model, &[]);
    for i in 4..8 {
        assert!(f.contains(&format!("w[{i}].en")), "{f:?}");
    }
    assert!(!f.contains(&"w[0].en".to_owned()), "{f:?}");
}

/// The codes that the model gives for a miter of `name` with itself.
fn refusals(name: &str) -> Vec<String> {
    let m = ok(name);
    let e = build(&m, &m, &none(), &Rules::exact()).expect_err(name);
    e.iter().map(|d| d.code().as_str().to_owned()).collect()
}

/// A z does not pass a conversion to a two-state type (6.11.2), also through a concatenation as a
/// target, the port of an instance and a two-state member of a four-state struct (7.2.1). A clock
/// that leaves an instance and enters a two-state port is no such net.
#[test]
fn a_three_state_net_in_a_two_state_variable_is_refused() {
    for (name, at) in [
        ("tristate_two_state", "tristate_two_state.sv:11:"),
        (
            "tristate_two_state_concat",
            "tristate_two_state_concat.sv:7:",
        ),
        (
            "tristate_two_state_member",
            "tristate_two_state_member.sv:14:",
        ),
    ] {
        let d = err(name);
        assert_eq!(*d[0].code(), EQV0134, "{name}: {d:?}");
        assert!(d[0].message.contains(at), "{name}: {}", d[0].message);
    }
    ok("tristate_two_state_clock");
}

/// A conditional reads both arms, so a net that can be z is refused there however few bits the
/// condition changes, and the drive of an undriven net ends.
#[test]
fn the_drive_of_a_net_does_not_pass_a_conditional() {
    let codes = refusals("tristate_partial");
    assert!(codes.iter().all(|c| c == "EQV0311"), "{codes:?}");
    let m = ok("undriven_partial");
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    assert!(!bads(&mm.model).iter().any(|b| b.ends_with(".en")));
}

/// A bit of a net that nothing drives is x in a two-state variable and the variable drives its value
/// (IEEE 1800-2023 6.11.2): through a block, for some bits of a net, through an unconnected port of an
/// instance and in a concatenation as a target. The four-state copies keep the missing drive.
#[test]
fn a_two_state_variable_has_no_missing_drive() {
    let exact = Rules::exact();
    let got = differs_from_driven_zeros("undriven_two_state", &exact);
    assert_eq!(got, ["y_four.en", "y_copy.en"]);
    let m = ok("undriven_two_state");
    let v = crate::map_array::run_flat(&m, &[("a", "1")]);
    let of = |n: &str| v[n].as_str();
    assert_eq!(
        [of("y_var"), of("y_part"), of("y_port")],
        ["xx", "x1", "xx"]
    );
    assert_eq!([of("y_two"), of("y_four"), of("y_copy")], ["x", "x", "x"]);
}

#[test]
fn mutation_conversion_keeps_drive_is_caught() {
    let rules = Rules::mutated(Mutation::ConversionKeepsDrive);
    let got = differs_from_driven_zeros("undriven_two_state", &rules);
    assert!(got.contains(&"y_var[0].en".to_owned()), "{got:?}");
}

/// An input port that nothing is connected to: a variable has the default of its type (IEEE
/// 1800-2023 23.3.3.2), a net floats, and a net of a two-state type is x with a drive.
#[test]
fn an_unconnected_input_port_is_a_net_or_the_default_of_its_type() {
    let got = differs_from_driven_zeros("undriven_var_port", &Rules::exact());
    assert_eq!(got, ["yn[0].en", "yn[1].en"]);
    let m = ok("undriven_var_port");
    let v = crate::map_array::run_flat(&m, &[]);
    let of = |n: &str| v[n].as_str();
    assert_eq!(
        [of("yb"), of("yv"), of("yl"), of("yn")],
        ["xx", "00", "xx", "xx"]
    );
}

/// One of an unpacked struct has the initial values of its members (IEEE 1800-2023 7.2.2), also
/// in an array.
#[test]
fn an_unconnected_input_port_has_the_initial_values_of_its_members() {
    let v = crate::map_array::run_flat(&ok("undriven_var_struct"), &[]);
    assert_eq!([v["ys"].as_str(), v["ym"].as_str()], ["100", "01x"]);
}
