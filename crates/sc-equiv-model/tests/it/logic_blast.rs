//! Refusals, verify of the n-way select, and determinism of the logic blaster.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers"
)]

use std::collections::BTreeMap;

use sc_equiv_model::aig::{AigBuilder, Lit};
use sc_equiv_model::blast::{self, Encoding, Refusal, XLit};
use sc_equiv_model::codes::{CODES, EQV0301, EQV0307, EQV0311, EQV0312, EQV0313};
use sc_equiv_model::ir::{
    Bit4, Bits4, Dir, Model, Module, ModuleId, Node, Op, Port, SelectForm, Sig, SigId,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;

/// A module of signals with the given widths and nodes `(op, args, out)`.
fn module(widths: &[u32], nodes: Vec<(Op, Vec<u32>, u32)>) -> Module {
    Module {
        name: "m".to_owned(),
        ports: Vec::<Port>::new(),
        sigs: widths
            .iter()
            .map(|w| Sig {
                width: *w,
                name: None,
            })
            .collect(),
        nodes: nodes
            .into_iter()
            .map(|(op, args, out)| Node {
                op,
                args: args.into_iter().map(SigId).collect(),
                out: SigId(out),
            })
            .collect(),
        regs: vec![],
        latches: vec![],
        clock_gates: vec![],
        insts: vec![],
    }
}

fn consts(s: &[&str]) -> Vec<Op> {
    s.iter()
        .map(|t| {
            Op::Const(Bits4::new(
                t.chars()
                    .rev()
                    .map(|c| match c {
                        '0' => Bit4::Zero,
                        '1' => Bit4::One,
                        'x' => Bit4::X,
                        _ => Bit4::Z,
                    })
                    .collect(),
            ))
        })
        .collect()
}

fn blast_module(m: &Module, enc: Encoding) -> Result<BTreeMap<SigId, Vec<XLit>>, Refusal> {
    let mut aig = AigBuilder::new();
    blast::comb(m, enc, &Rules::exact(), &mut aig, &BTreeMap::new(), false).map(|b| b.sigs)
}

#[test]
fn shifts_are_blasted_by_the_logic_blaster() {
    let c = consts(&["101", "01"]);
    let m = module(
        &[3, 2, 3],
        vec![
            (c[0].clone(), vec![], 0),
            (c[1].clone(), vec![], 1),
            (Op::Shl, vec![0, 1], 2),
        ],
    );
    let r = blast_module(&m, Encoding::Dual).unwrap();
    // 3'b101 << 1 = 3'b010, all defined.
    let out = &r[&SigId(2)];
    assert_eq!(
        out.iter().map(|b| (b.v, b.x)).collect::<Vec<_>>(),
        vec![
            (Lit::FALSE, Lit::FALSE),
            (Lit::TRUE, Lit::FALSE),
            (Lit::FALSE, Lit::FALSE)
        ]
    );
}

fn select_model(w: &[u32], args: Vec<u32>, out: u32) -> Model {
    let mut m = module(
        w,
        vec![(
            Op::Select {
                form: SelectForm::Case,
                wild: vec![],
            },
            args,
            out,
        )],
    );
    for i in 0..w.len() - 1 {
        m.ports.push(Port {
            name: format!("p{i}").parse().unwrap(),
            dir: Dir::In,
            sig: SigId(u32::try_from(i).unwrap()),
        });
    }
    Model {
        modules: vec![m],
        top: ModuleId(0),
        wires: std::collections::BTreeMap::new(),
    }
}

#[test]
fn select_shapes_are_checked_by_verify() {
    // Selector 2, one item (label 2, value 1), default 1, result 1.
    assert_eq!(
        verify(&select_model(&[2, 2, 1, 1, 1], vec![0, 1, 2, 3], 4)),
        Ok(())
    );
    let d = verify(&select_model(&[2, 3, 1, 1, 1], vec![0, 1, 2, 3], 4)).unwrap_err();
    assert_eq!(d.len(), 1);
    assert!(
        d[0].message.contains("label 0 of width 3"),
        "{}",
        d[0].message
    );
    let d = verify(&select_model(&[2, 2, 1, 1], vec![0, 1, 2], 3)).unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &EQV0307);
}

#[test]
fn blasting_is_deterministic() {
    let c = consts(&["10x"]);
    let m = module(
        &[3, 3, 1, 3],
        vec![
            (c[0].clone(), vec![], 0),
            (Op::Not, vec![0], 1),
            (Op::RedXor, vec![1], 2),
            (Op::Shr, vec![1, 0], 3),
        ],
    );
    for enc in [Encoding::Dual, Encoding::Two] {
        let run = || {
            let mut aig = AigBuilder::new();
            let b =
                blast::comb(&m, enc, &Rules::exact(), &mut aig, &BTreeMap::new(), false).unwrap();
            let a = aig.finish().unwrap();
            (format!("{:?}", b.sigs), a.num_ands())
        };
        assert_eq!(run(), run());
    }
}

#[test]
fn two_valued_blasting_never_leaves_an_x_rail() {
    let c = consts(&["1x0"]);
    let m = module(
        &[3, 3],
        vec![(c[0].clone(), vec![], 0), (Op::Not, vec![0], 1)],
    );
    let r = blast_module(&m, Encoding::Two).unwrap();
    assert!(r.values().flatten().all(|b| b.x == Lit::FALSE));
    let r = blast_module(&m, Encoding::Dual).unwrap();
    assert_eq!(r[&SigId(1)][1].x, Lit::TRUE);
    assert_eq!(r[&SigId(1)][0].x, Lit::FALSE);
}

#[test]
fn verify_rejects_a_case_built_as_a_mux_and_a_select_in_the_mux_forms() {
    let mux = |form| {
        let mut m = module(&[1, 1, 1, 1], vec![(Op::Mux { form }, vec![0, 1, 2], 3)]);
        for i in 0..3u32 {
            m.ports.push(Port {
                name: format!("p{i}").parse().unwrap(),
                dir: Dir::In,
                sig: SigId(i),
            });
        }
        Model {
            modules: vec![m],
            top: ModuleId(0),
            wires: std::collections::BTreeMap::new(),
        }
    };
    for ok in [SelectForm::Cond, SelectForm::If, SelectForm::Unique] {
        assert_eq!(verify(&mux(ok)), Ok(()));
    }
    let d = verify(&mux(SelectForm::Case)).unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &EQV0312);
    assert!(
        d[0].message.ends_with(
            "node 0 (Mux) is a two-way mux in the Case form; a case is one Select, never a \
             chain of muxes"
        ),
        "{}",
        d[0].message
    );
    for form in [SelectForm::Cond, SelectForm::If] {
        let mut m = select_model(&[2, 2, 1, 1, 1], vec![0, 1, 2, 3], 4);
        m.modules[0].nodes[0].op = Op::Select { form, wild: vec![] };
        let d = verify(&m).unwrap_err();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code(), &EQV0312);
        assert!(
            d[0].message
                .contains(&format!("a Select in the {form:?} form"))
        );
    }
    for form in [SelectForm::Case, SelectForm::Unique, SelectForm::Priority] {
        let mut m = select_model(&[2, 2, 1, 1, 1], vec![0, 1, 2, 3], 4);
        m.modules[0].nodes[0].op = Op::Select { form, wild: vec![] };
        assert_eq!(verify(&m), Ok(()));
    }
}

fn input_bits(aig: &mut AigBuilder, sigs: &[(u32, usize)]) -> BTreeMap<SigId, Vec<XLit>> {
    sigs.iter()
        .map(|(s, w)| {
            (
                SigId(*s),
                (0..*w)
                    .map(|k| XLit::defined(aig.input(format!("s{s}b{k}"))))
                    .collect(),
            )
        })
        .collect()
}

fn select_with(wild: Vec<Vec<bool>>) -> Op {
    Op::Select {
        form: SelectForm::Case,
        wild,
    }
}

/// Blasts `m` in the dual encoding with 1-bit inputs `sigs`.
fn dual(m: &Module, sigs: &[(u32, usize)], design_has_z: bool) -> Result<(), Refusal> {
    let mut aig = AigBuilder::new();
    let inputs = input_bits(&mut aig, sigs);
    blast::comb(
        m,
        Encoding::Dual,
        &Rules::exact(),
        &mut aig,
        &inputs,
        design_has_z,
    )
    .map(|_| ())
}

fn z_operand(node: usize, op: &str, operand: usize, bit: u32) -> Result<(), Refusal> {
    Err(Refusal::ZOperand {
        node,
        op: op.to_owned(),
        operand,
        bit,
    })
}

#[test]
fn eqv0311_is_an_error_with_its_one_meaning() {
    let info = CODES.iter().find(|c| c.code == EQV0311).unwrap();
    assert!(info.explanation.ends_with("Severity: error."));
    assert!(info.explanation.contains("IEEE 1364.1-2002 5.5"));
    assert_eq!(info.explanation.matches("Severity:").count(), 1);
}

#[test]
fn a_z_constant_reaching_an_operator_is_refused() {
    // IEEE 1364.1-2002 5.5: a z shall not be used with any operators.
    let c = consts(&["1z0", "110"]);
    for (op, out) in [
        (Op::And, 3),
        (Op::Xor, 3),
        (Op::Eq, 1),
        (Op::CaseEq, 1),
        (Op::Add, 3),
    ] {
        let name = format!("{op:?}");
        let m = module(
            &[3, 3, out],
            vec![
                (c[0].clone(), vec![], 0),
                (c[1].clone(), vec![], 1),
                (op, vec![0, 1], 2),
            ],
        );
        for enc in [Encoding::Dual, Encoding::Two] {
            let r = blast_module(&m, enc);
            assert_eq!(r, z_operand(2, &name, 0, 1).map(|()| BTreeMap::new()));
            assert_eq!(
                r.unwrap_err().to_string(),
                format!("node 2 ({name}) has an operand 0 that may be z at bit 1")
            );
        }
    }
    // The second operand names its position.
    let m = module(
        &[3, 3, 3],
        vec![
            (c[1].clone(), vec![], 0),
            (c[0].clone(), vec![], 1),
            (Op::And, vec![0, 1], 2),
        ],
    );
    assert_eq!(
        blast_module(&m, Encoding::Dual).map(|_| ()),
        z_operand(2, "And", 1, 1)
    );
}

#[test]
fn z_through_pass_through_ops_is_still_z() {
    let c = consts(&["z", "1"]);
    // {1'b1, 1'bz}: bit 0 is z, bit 1 is 1. Slicing bit 0 and comparing is refused.
    let build = |lo: u32| {
        module(
            &[1, 1, 2, 1, 1],
            vec![
                (c[0].clone(), vec![], 0),
                (c[1].clone(), vec![], 1),
                (Op::Concat, vec![1, 0], 2),
                (Op::Slice { lo, width: 1 }, vec![2], 3),
                (Op::Eq, vec![1, 3], 4),
            ],
        )
    };
    assert_eq!(
        blast_module(&build(0), Encoding::Dual).map(|_| ()),
        z_operand(4, "Eq", 1, 0)
    );
    assert!(blast_module(&build(1), Encoding::Dual).is_ok());
}

#[test]
fn z_into_a_pass_through_only_is_not_logic() {
    // A z that only goes through concatenation, slices, extension and the data of a mux (a
    // tristate bus) is not read as logic.
    let c = consts(&["z", "1"]);
    let m = module(
        &[1, 1, 2, 2, 1, 2],
        vec![
            (c[0].clone(), vec![], 0),
            (c[1].clone(), vec![], 1),
            (Op::Concat, vec![1, 0], 2),
            (
                Op::Ext {
                    signed: false,
                    width: 2,
                },
                vec![0],
                3,
            ),
            (
                Op::Mux {
                    form: SelectForm::Cond,
                },
                vec![1, 2, 3],
                5,
            ),
        ],
    );
    assert!(blast_module(&m, Encoding::Dual).is_ok());
}

#[test]
fn z_as_a_condition_selector_or_index_is_refused() {
    let c = consts(&["z", "1"]);
    let mux = module(
        &[1, 1, 1, 1],
        vec![
            (c[0].clone(), vec![], 0),
            (c[1].clone(), vec![], 1),
            (
                Op::Mux {
                    form: SelectForm::If,
                },
                vec![0, 1, 1],
                3,
            ),
        ],
    );
    assert_eq!(
        blast_module(&mux, Encoding::Dual).map(|_| ()),
        z_operand(2, "Mux", 0, 0)
    );
    let sel = module(
        &[1, 1, 1],
        vec![
            (c[0].clone(), vec![], 0),
            (c[1].clone(), vec![], 1),
            (select_with(vec![]), vec![0, 1, 1, 1], 2),
        ],
    );
    assert_eq!(
        blast_module(&sel, Encoding::Dual).map(|_| ()),
        z_operand(2, "Select", 0, 0)
    );
    let dynslice = module(
        &[2, 1, 1],
        vec![
            (consts(&["1z"])[0].clone(), vec![], 0),
            (c[0].clone(), vec![], 1),
            (
                Op::DynSlice {
                    width: 1,
                    base: sc_equiv_model::ir::Base::Up,
                },
                vec![0, 1],
                2,
            ),
        ],
    );
    assert_eq!(
        blast_module(&dynslice, Encoding::Dual).map(|_| ()),
        z_operand(2, "DynSlice", 1, 0)
    );
}

#[test]
fn an_x_constant_is_a_dont_care_and_allowed_anywhere() {
    // IEEE 1364.1-2002 5.5: x as a primary on the right side is a don't care; the operator
    // semantics of IEEE 1800-2023 apply.
    let c = consts(&["1x0", "110"]);
    for (op, out) in [(Op::And, 3), (Op::Eq, 1), (Op::CaseEq, 1), (Op::CaseNe, 1)] {
        let m = module(
            &[3, 3, out],
            vec![
                (c[0].clone(), vec![], 0),
                (c[1].clone(), vec![], 1),
                (op, vec![0, 1], 2),
            ],
        );
        for enc in [Encoding::Dual, Encoding::Two] {
            assert!(blast_module(&m, enc).is_ok());
        }
    }
}

#[test]
fn a_plain_case_label_with_x_or_z_is_refused() {
    // sigs: 0 selector (input), 1 label, 2 value (input), 3 default (input), 4 result.
    let build = |label: &str, wild: Vec<Vec<bool>>| {
        module(
            &[label.len() as u32, label.len() as u32, 1, 1, 1],
            vec![
                (consts(&[label])[0].clone(), vec![], 1),
                (select_with(wild), vec![0, 1, 2, 3], 4),
            ],
        )
    };
    let inputs = |n: usize| [(0, n), (2, 1), (3, 1)];
    let refusal = |item: usize, bit: u32| Err(Refusal::LabelXz { node: 1, item, bit });
    // x and z bits.
    assert_eq!(dual(&build("x", vec![]), &inputs(1), false), refusal(0, 0));
    assert_eq!(dual(&build("z", vec![]), &inputs(1), false), refusal(0, 0));
    assert_eq!(
        dual(&build("1x", vec![]), &inputs(2), false)
            .unwrap_err()
            .to_string(),
        "node 1 (Select) has a label 0 with an x or z at bit 0 that no wildcard covers"
    );
    // Only the bits that a mask covers may be x or z: 1x with the mask on bit 0 (the x).
    assert_eq!(
        dual(&build("1x", vec![vec![true, false]]), &inputs(2), false),
        Ok(())
    );
    assert_eq!(
        dual(&build("1x", vec![vec![false, true]]), &inputs(2), false),
        refusal(0, 0)
    );
    // casez label 1z? and casex label x? are wildcards.
    assert_eq!(
        dual(&build("1z", vec![vec![true, false]]), &inputs(2), false),
        Ok(())
    );
    // A defined label needs no mask.
    assert_eq!(dual(&build("1", vec![]), &inputs(1), false), Ok(()));
}

#[test]
fn a_label_that_reaches_the_select_through_a_concat_is_checked_too() {
    // {1'b0, 1'bx} as the label of a 2-bit select.
    let c = consts(&["x", "0"]);
    let m = module(
        &[2, 1, 1, 2, 1, 1, 1],
        vec![
            (c[0].clone(), vec![], 1),
            (c[1].clone(), vec![], 2),
            (Op::Concat, vec![2, 1], 3),
            (select_with(vec![]), vec![0, 3, 4, 5], 6),
        ],
    );
    assert_eq!(
        dual(&m, &[(0, 2), (4, 1), (5, 1)], false),
        Err(Refusal::LabelXz {
            node: 3,
            item: 0,
            bit: 0
        })
    );
}

#[test]
fn a_label_that_selects_a_constant_x_is_not_a_constant_label() {
    // The label `c ? 1'bx : d` (a variable that a `unique` violation sets to x) is not a
    // constant: its x is an unknown 0 or 1 at run time, as for any label signal. The same
    // through the data of a select. Only wiring (concatenation, slice and the like) keeps a
    // constant x a constant label bit.
    // sigs: 0 selector, 1 c, 2 d, 3 x, 4 label, 5 value, 6 default, 7 result.
    let x = consts(&["x"]);
    for op in [
        Op::Mux {
            form: SelectForm::Unique,
        },
        select_with(vec![]),
    ] {
        let args = if matches!(op, Op::Mux { .. }) {
            vec![1, 3, 2]
        } else {
            vec![1, 1, 3, 2]
        };
        let m = module(
            &[1, 1, 1, 1, 1, 1, 1, 1],
            vec![
                (x[0].clone(), vec![], 3),
                (op, args, 4),
                (select_with(vec![]), vec![0, 4, 5, 6], 7),
            ],
        );
        assert_eq!(
            dual(&m, &[(0, 1), (1, 1), (2, 1), (5, 1), (6, 1)], false),
            Ok(())
        );
    }
}

fn parent_with_input_logic(op: Op) -> Module {
    // The parent reads `u` (an output of a child instance) and `a` as inputs.
    module(&[1, 1, 1], vec![(op, vec![0, 1], 2)])
}

#[test]
fn z_from_a_child_module_reaches_logic_in_the_parent() {
    // child: assign o = oe ? d : 'z; parent: y = u & a.
    let child = module(
        &[1, 1, 1],
        vec![(
            Op::Tristate {
                en: SigId(0),
                d: SigId(1),
            },
            vec![],
            2,
        )],
    );
    let parent = parent_with_input_logic(Op::And);
    let m = Model {
        modules: vec![child, parent],
        top: ModuleId(1),
        wires: std::collections::BTreeMap::new(),
    };
    assert!(m.has_z_source());
    let inputs = [(0, 1), (1, 1)];
    assert_eq!(
        dual(&m.modules[1], &inputs, m.has_z_source()),
        z_operand(0, "And", 0, 0)
    );
    // The per-module default alone sees no z in the parent.
    assert_eq!(dual(&m.modules[1], &inputs, false), Ok(()));
    // A design without a z source is not refused.
    let clean = Model {
        modules: vec![module(&[1], vec![]), parent_with_input_logic(Op::And)],
        top: ModuleId(1),
        wires: std::collections::BTreeMap::new(),
    };
    assert!(!clean.has_z_source());
    assert_eq!(
        dual(&clean.modules[1], &inputs, clean.has_z_source()),
        Ok(())
    );
}

#[test]
fn the_caller_can_name_the_inputs_that_may_be_z() {
    let m = parent_with_input_logic(Op::Or);
    let mut aig = AigBuilder::new();
    let inputs = input_bits(&mut aig, &[(0, 1), (1, 1)]);
    let mut z = BTreeMap::new();
    z.insert(SigId(1), vec![true]);
    assert_eq!(
        blast::comb_z(&m, Encoding::Dual, &Rules::exact(), &mut aig, &inputs, &z).map(|_| ()),
        z_operand(0, "Or", 1, 0)
    );
    let none = BTreeMap::new();
    assert!(
        blast::comb_z(
            &m,
            Encoding::Dual,
            &Rules::exact(),
            &mut aig,
            &inputs,
            &none
        )
        .is_ok()
    );
}

#[test]
fn has_z_source_rules() {
    let z = consts(&["z"]);
    let wrap = |m: Module| Model {
        modules: vec![m],
        top: ModuleId(0),
        wires: std::collections::BTreeMap::new(),
    };
    // A tristate driver is a source.
    let tri = module(
        &[1, 1, 1],
        vec![(
            Op::Tristate {
                en: SigId(0),
                d: SigId(1),
            },
            vec![],
            2,
        )],
    );
    assert!(wrap(tri).has_z_source());
    // A z constant that logic reads is a source.
    let logic = module(
        &[1, 1, 1],
        vec![(z[0].clone(), vec![], 0), (Op::And, vec![0, 1], 2)],
    );
    assert!(wrap(logic).has_z_source());
    // A z constant that only labels a select is a wildcard, not a source.
    let label = module(
        &[1, 1, 1, 1, 1],
        vec![
            (z[0].clone(), vec![], 1),
            (select_with(vec![vec![true]]), vec![0, 1, 2, 3], 4),
        ],
    );
    assert!(!wrap(label).has_z_source());
    // An x constant is no source.
    let x = module(&[1], vec![(consts(&["x"])[0].clone(), vec![], 0)]);
    assert!(!wrap(x).has_z_source());
    // A z constant on an output port is a source (the parent may read it).
    let mut port = module(&[1], vec![(z[0].clone(), vec![], 0)]);
    port.ports.push(Port {
        name: "o".parse().unwrap(),
        dir: Dir::Out,
        sig: SigId(0),
    });
    assert!(wrap(port).has_z_source());
}

#[test]
fn verify_checks_the_wildcard_ops_and_masks() {
    let wild = |pattern_width: u32, operand_width: u32| {
        let mut m = module(
            &[operand_width, 1],
            vec![(
                Op::WildEq {
                    pattern: Bits4::from_u64(pattern_width, 5),
                },
                vec![0],
                1,
            )],
        );
        m.ports.push(Port {
            name: "a".parse().unwrap(),
            dir: Dir::In,
            sig: SigId(0),
        });
        Model {
            modules: vec![m],
            top: ModuleId(0),
            wires: std::collections::BTreeMap::new(),
        }
    };
    assert_eq!(verify(&wild(3, 3)), Ok(()));
    let d = verify(&wild(2, 3)).unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &EQV0301);
    assert!(
        d[0].message
            .contains("compares an operand of width 3 with a pattern of width 2"),
        "{}",
        d[0].message
    );
    // The masks of a select: one per item, as wide as the selector.
    let mut m = select_model(&[2, 2, 1, 1, 1], vec![0, 1, 2, 3], 4);
    m.modules[0].nodes[0].op = select_with(vec![vec![true, false]]);
    assert_eq!(verify(&m), Ok(()));
    m.modules[0].nodes[0].op = select_with(vec![vec![true]]);
    let d = verify(&m).unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &EQV0301);
    assert!(d[0].message.contains("wildcard masks"), "{}", d[0].message);
}

/// Blasts a select over an `n`-bit selector whose value and x rails are inputs, with constant
/// labels such as `0??1` (most significant first, `?` a wildcard) and 1-bit values.
fn masked_select(n: u32, labels: &[&str]) -> Result<(), Refusal> {
    let k = labels.len() as u32;
    // sigs: 0 selector, 1..=k labels, k+1..=2k values, 2k+1 default, 2k+2 result.
    let mut widths = vec![n];
    widths.extend(std::iter::repeat_n(n, labels.len()));
    widths.extend(std::iter::repeat_n(1, labels.len() + 2));
    let mut nodes = Vec::new();
    let mut args = vec![0];
    let mut wild = Vec::new();
    for (i, l) in labels.iter().enumerate() {
        let i = i as u32;
        let text: String = l.chars().map(|c| if c == '?' { 'z' } else { c }).collect();
        nodes.push((consts(&[&text])[0].clone(), vec![], 1 + i));
        wild.push(l.chars().rev().map(|c| c == '?').collect());
        args.extend([1 + i, k + 1 + i]);
    }
    args.push(2 * k + 1);
    nodes.push((select_with(wild), args, 2 * k + 2));
    let m = module(&widths, nodes);
    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    let sel: Vec<XLit> = (0..n)
        .map(|b| XLit {
            v: aig.input(format!("sv{b}")),
            x: aig.input(format!("sx{b}")),
        })
        .collect();
    inputs.insert(SigId(0), sel);
    for s in k + 1..=2 * k + 1 {
        inputs.insert(SigId(s), vec![XLit::defined(aig.input(format!("d{s}")))]);
    }
    blast::comb(
        &m,
        Encoding::Dual,
        &Rules::exact(),
        &mut aig,
        &inputs,
        false,
    )
    .map(|_| ())
}

#[test]
fn disjoint_wildcard_labels_need_no_enumeration_at_any_width() {
    // A 32-bit priority decode, every selector x rail an input: no refusal.
    let labels: Vec<String> = (0..32)
        .map(|i| {
            (0..32)
                .map(|p| match p.cmp(&i) {
                    std::cmp::Ordering::Less => '0',
                    std::cmp::Ordering::Equal => '1',
                    std::cmp::Ordering::Greater => '?',
                })
                .collect()
        })
        .collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    assert_eq!(masked_select(32, &refs), Ok(()));
}

#[test]
fn an_overlapping_group_of_wildcard_labels_names_its_limits() {
    // Label `i` tests bit `i` only, so any labels have a common value: `n` labels make 2^n - 1
    // sets and test `n` bits.
    let decode = |n: u32, width: u32| -> Vec<String> {
        (0..n)
            .map(|i| (0..width).map(|p| if p == i { '1' } else { '?' }).collect())
            .collect()
    };
    let run = |n: u32, width: u32, labels: &[String]| {
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        assert_eq!(refs.len(), n as usize);
        masked_select(width, &refs)
    };
    let e = run(13, 13, &decode(13, 13)).unwrap_err();
    assert_eq!(
        e,
        Refusal::SelectTooWide {
            node: 13,
            labels: 13,
            bits: 13,
            limit: 12,
            sets: 1024
        }
    );
    assert_eq!(
        e.to_string(),
        "node 13 (Select) has a group of 13 overlapping wildcard labels that test 13 possibly-x \
         selector bits, more than the limit of 12, and that make more than 1024 sets of \
         overlapping labels"
    );
    // 12 bits are enumerated.
    assert_eq!(run(12, 12, &decode(12, 12)), Ok(()));
    // Few labels have few sets, whatever they test: 10 labels make 1023 sets.
    assert_eq!(
        masked_select(22, &["0000000000000000000000", "0?????????????????????"]),
        Ok(())
    );
    let wide = |n: u32| -> Vec<String> {
        let ends = decode(n, n).into_iter().enumerate();
        // Each label tests a bit of its own and one that all test.
        ends.map(|(k, l)| format!("{l}{}1", if k == 0 { "111" } else { "???" }))
            .collect()
    };
    assert_eq!(run(10, 14, &wide(10)), Ok(()));
    assert_eq!(
        run(11, 15, &wide(11)).map_err(|e| e.to_string()),
        Err(
            "node 11 (Select) has a group of 11 overlapping wildcard labels that test 15 \
             possibly-x selector bits, more than the limit of 12, and that make more than 1024 \
             sets of overlapping labels"
                .to_owned()
        )
    );
}

#[test]
fn eqv0313_is_an_error_with_its_one_meaning() {
    let info = CODES.iter().find(|c| c.code == EQV0313).unwrap();
    assert!(info.explanation.ends_with("Severity: error."));
    assert_eq!(info.explanation.matches("Severity:").count(), 1);
    assert!(info.summary.contains("overlapping wildcard labels"));
}

#[test]
fn a_refusal_maps_to_its_code_and_message() {
    let z = Refusal::ZOperand {
        node: 3,
        op: "Add".to_owned(),
        operand: 1,
        bit: 2,
    }
    .diagnostic("m")
    .unwrap();
    assert_eq!(z.code(), &EQV0311);
    assert_eq!(
        z.message,
        "module `m`: node 3 (Add) has an operand 1 that may be z at bit 2"
    );
    let l = Refusal::LabelXz {
        node: 4,
        item: 2,
        bit: 5,
    }
    .diagnostic("m")
    .unwrap();
    assert_eq!(l.code(), &EQV0311);
    assert_eq!(
        l.message,
        "module `m`: node 4 (Select) has a label 2 with an x or z at bit 5 that no wildcard covers"
    );
    let w = Refusal::SelectTooWide {
        node: 6,
        labels: 2,
        bits: 13,
        limit: 12,
        sets: 1024,
    }
    .diagnostic("m")
    .unwrap();
    assert_eq!(w.code(), &EQV0313);
    assert_eq!(
        w.message,
        "module `m`: node 6 (Select) has a group of 2 overlapping wildcard labels that test 13 \
         possibly-x selector bits, more than the limit of 12, and that make more than 1024 sets of \
         overlapping labels"
    );
    // An internal refusal is not a property of the design: no diagnostic.
    assert_eq!(Refusal::internal("comb", "x").diagnostic("m"), None);
}

#[test]
fn a_z_wildcard_that_reaches_a_label_through_pass_through_ops_is_no_source() {
    // casez (s) {3'b1??, op}: ... with op an input: the z bits reach only masked label bits,
    // through a slice, an extension or a replication and a concat.
    let z = consts(&["1zz"]);
    // sigs: 0 selector (5), 1 op (2), 2 const (3), 3 pass(const) (3), 4 label (5), 5 value,
    // 6 default, 7 result, 8 and 9 for the logic read.
    let build = |pass: Op, mask: Vec<bool>, logic: bool| {
        let mut nodes = vec![
            (z[0].clone(), vec![], 2),
            (pass, vec![2], 3),
            (Op::Concat, vec![3, 1], 4),
            (select_with(vec![mask]), vec![0, 4, 5, 6], 7),
        ];
        if logic {
            // The label also reaches logic: 8 = label[3:2], 9 = 8 & 8.
            nodes.push((Op::Slice { lo: 2, width: 2 }, vec![4], 8));
            nodes.push((Op::And, vec![8, 8], 9));
        }
        Model {
            modules: vec![module(&[5, 2, 3, 3, 5, 1, 1, 1, 2, 2], nodes)],
            top: ModuleId(0),
            wires: std::collections::BTreeMap::new(),
        }
    };
    let mask = vec![false, false, true, true, false];
    let inputs = [(0, 5), (1, 2), (5, 1), (6, 1)];
    for pass in [
        Op::Slice { lo: 0, width: 3 },
        Op::Ext {
            signed: false,
            width: 3,
        },
        Op::Repl(1),
    ] {
        let m = build(pass.clone(), mask.clone(), false);
        assert!(!m.has_z_source(), "{pass:?}");
        assert_eq!(dual(&m.modules[0], &inputs, m.has_z_source()), Ok(()));
        // A z bit that reaches an unmasked label bit is a source.
        let m = build(pass.clone(), vec![false, false, true, false, false], false);
        assert!(m.has_z_source(), "{pass:?}");
        // A z bit that reaches logic through a slice is a source.
        let m = build(pass, mask.clone(), true);
        assert!(m.has_z_source());
    }
}

#[test]
fn an_x_wildcard_beside_an_input_in_a_label_keeps_its_bit_position() {
    // casex (s) {1'bx, op}: the x is bit 2 of the label, under the mask; op is bits 1 and 0.
    let x = consts(&["x"]);
    // sigs: 0 selector (3), 1 op (2), 2 const (1), 3 label (3), 4 value, 5 default, 6 result.
    let build = |mask: Vec<bool>| {
        module(
            &[3, 2, 1, 3, 1, 1, 1],
            vec![
                (x[0].clone(), vec![], 2),
                (Op::Concat, vec![2, 1], 3),
                (select_with(vec![mask]), vec![0, 3, 4, 5], 6),
            ],
        )
    };
    let inputs = [(0, 3), (1, 2), (4, 1), (5, 1)];
    assert_eq!(
        dual(&build(vec![false, false, true]), &inputs, false),
        Ok(())
    );
    assert_eq!(
        dual(&build(vec![true, false, false]), &inputs, false),
        Err(Refusal::LabelXz {
            node: 2,
            item: 0,
            bit: 2
        })
    );
}
