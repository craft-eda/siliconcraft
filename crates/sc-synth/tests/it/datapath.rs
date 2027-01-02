//! Why this file is Rust: the tests here are about the rebuild function (`sc_synth::datapath::rebuild`
//! and `adder_sites`), not the results of the pass; they read the gates, the roles and the
//! counts of the Bit IR (the boundary reasons, the roles that follow the new outputs, the gate and
//! kill counts, the self-check on and off), inject a wrong site, and make a region that an
//! earlier step simplified for its operands, which no Word IR text can express (the lowering
//! makes whole adders); every architecture of the catalogue as a replacement is checked here against the
//! sweep of `sc-check`. The results of the pass are cases: `sc-cmd-synth` `tests/passes/datapath/`
//! (several regions in one batch, two adders in series, a tight and a loose period).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b are operands and widths are small"
)]

use std::sync::Arc;

use craft_bit::{BModuleId, BitIr, Lit, NodeKind, name_key};
use craft_core::id::DpRegionId;
use craft_db::{Db, DpRegionTable, Role};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use craft_word::{OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr};
use sc_check::{CheckOpts, check_comb, comb_cut, pair};
use sc_synth::codes::{SYN0435, SYN1401, SYN1413, SYN1414};
use sc_synth::datapath::{Pick, RebuildFaults, Skip, adder_sites, rebuild, rebuild_with};
use sc_synth::prefix::{AdderArch, PrefixGraph};
use sc_synth::{LowerOpts, lower};

use crate::common::fixture::{libs, match_lib};

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

fn regions(n: u32) -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

/// A module `top` with an output per op of `kinds` over the inputs `a` and `b` of `width` bits,
/// lowered with the arithmetic mark.
fn marked(width: u32, kinds: &[OpKind]) -> BitIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    for (k, kind) in kinds.iter().enumerate() {
        let a = input(&mut ir, m, &format!("a{k}"), width);
        let b = input(&mut ir, m, &format!("b{k}"), width);
        let args: Vec<ValueId> = if *kind == OpKind::Neg {
            vec![a]
        } else {
            vec![a, b]
        };
        let v = nary(&mut ir, m, *kind, &args);
        ir.add_op(
            m,
            OpSpec::Output {
                name: &format!("y{k}"),
                value: v,
            },
            None,
            None,
        )
        .unwrap();
    }
    let opts = LowerOpts {
        arith_regions: Some(0),
        ..LowerOpts::default()
    };
    let l = lower(&ir, libs(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let table = regions(l.regions.len() as u32);
    assert_eq!(craft_bit::verify(&l.bit, &table).diags.len(), 0);
    l.bit
}

fn top(bit: &BitIr) -> BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == "top")
        .unwrap()
}

fn is_add(_: DpRegionId) -> bool {
    true
}

/// Whether the two Bit IRs give the same outputs: the sweep of `sc-check` pairing the ports by
/// name.
fn same(a: &BitIr, b: &BitIr) -> bool {
    let (ma, mb) = (top(a), top(b));
    let (ka, kb) = (name_key(a, ma), name_key(b, mb));
    let pairs = pair(&comb_cut(a, ma), &comb_cut(b, mb), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(1_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = BatSolver::new();
    check_comb(
        (a, ma),
        (b, mb),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap()
    .all_equal()
}

fn gates(bit: &BitIr) -> usize {
    bit.nodes_of(top(bit))
        .into_iter()
        .filter(|n| matches!(bit.node_kind(*n), NodeKind::And | NodeKind::Xor))
        .count()
}

#[test]
fn an_adder_region_is_a_site_with_its_operands_and_outputs() {
    let bit = marked(6, &[OpKind::Add]);
    let (sites, skipped) = adder_sites(&bit, &is_add);
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(sites.len(), 1);
    let s = &sites[0];
    assert_eq!((s.a.len(), s.b.len(), s.want.len()), (6, 6, 6));
    assert_eq!(s.cin, Lit::FALSE);
    assert_ne!(s.gates.len(), 0);
    assert!(s.want.iter().all(Option::is_some));
}

/// Every architecture of the catalogue replaces an add, a sub and a neg with the same function:
/// the sweep of `sc-check` (`same`) is independent of the simulation check of the rebuild.
#[test]
fn every_architecture_replaces_an_add_a_sub_and_a_neg_with_the_same_function() {
    for kind in [OpKind::Add, OpKind::Sub, OpKind::Neg] {
        let bit = marked(7, &[kind]);
        let (sites, skipped) = adder_sites(&bit, &is_add);
        assert!(skipped.is_empty(), "{kind:?}: {skipped:?}");
        assert_eq!(sites.len(), 1, "{kind:?}");
        let live = sites[0].live();
        let catalogue = AdderArch::catalogue(live);
        assert!(catalogue.len() > 1, "{kind:?}: {catalogue:?}");
        for arch in catalogue {
            let mut ir = bit.clone();
            let picks = [Pick {
                site: 0,
                arch,
                graph: None,
            }];
            rebuild(&mut ir, &sites, &picks, 1, true)
                .unwrap_or_else(|d| panic!("{kind:?} {arch:?}: {d:?}"));
            assert!(
                craft_bit::verify(&ir, &regions(1)).diags.is_empty(),
                "{kind:?} {}",
                arch.name()
            );
            assert!(same(&bit, &ir), "{kind:?} {}", arch.name());
        }
    }
}

/// A region is rebuilt over the graph its pick carries, not over a graph of its architecture:
/// the gates are those of the graph, the function is the sum, and `profile` with no graph is
/// refused and never built as another adder.
#[test]
fn a_pick_with_a_graph_rebuilds_the_region_over_that_graph() {
    for kind in [OpKind::Add, OpKind::Sub] {
        let bit = marked(11, &[kind]);
        let (sites, skipped) = adder_sites(&bit, &is_add);
        assert!(skipped.is_empty(), "{kind:?}: {skipped:?}");
        let live = sites[0].live();
        let pick = |graph: Option<PrefixGraph>| {
            [Pick {
                site: 0,
                arch: AdderArch::Profile,
                graph: graph.map(Arc::new),
            }]
        };
        let rebuilt = |graph: PrefixGraph| {
            let mut ir = bit.clone();
            rebuild(&mut ir, &sites, &pick(Some(graph)), 1, true)
                .unwrap_or_else(|d| panic!("{kind:?}: {d:?}"));
            assert!(
                craft_bit::verify(&ir, &regions(1)).diags.is_empty(),
                "{kind:?}"
            );
            assert!(same(&bit, &ir), "{kind:?}");
            gates(&ir)
        };
        // Two graphs of different sizes give two gate counts: the graph of the pick is built.
        let serial = rebuilt(PrefixGraph::ripple(live));
        let wide = rebuilt(PrefixGraph::kogge_stone(live));
        assert!(serial < wide, "{kind:?}: {serial} {wide}");
        // A graph of another width is refused with its code and both widths.
        let mut ir = bit.clone();
        let d = rebuild(
            &mut ir,
            &sites,
            &pick(Some(PrefixGraph::ripple(live + 1))),
            1,
            true,
        )
        .unwrap_err();
        assert_eq!(d.code(), SYN0435, "{kind:?}");
        assert!(
            d.message.contains(&format!("{} positions", live + 1))
                && d.message.contains(&format!("of {live} positions")),
            "{}",
            d.message
        );
        // No graph: refused, not built as the adder of the lowering.
        let mut ir = bit.clone();
        let d = rebuild(&mut ir, &sites, &pick(None), 1, true).unwrap_err();
        assert_eq!(d.code(), SYN1413, "{kind:?}");
        assert!(d.message.contains("`profile`"), "{}", d.message);
    }
}

#[test]
fn a_ripple_rebuild_has_fewer_gates_than_brent_kung_and_the_old_gates_are_gone() {
    let bit = marked(16, &[OpKind::Add]);
    let (sites, _) = adder_sites(&bit, &is_add);
    let mut ir = bit.clone();
    let r = rebuild(
        &mut ir,
        &sites,
        &[Pick {
            site: 0,
            arch: AdderArch::Ripple,
            graph: None,
        }],
        1,
        true,
    )
    .unwrap();
    assert!(gates(&ir) < gates(&bit), "{} {}", gates(&ir), gates(&bit));
    assert_eq!(r.killed as usize, sites[0].gates.len());
    for g in &sites[0].gates {
        assert!(!ir.is_alive(*g), "{g:?} is still live");
    }
}

#[test]
fn the_roles_follow_the_new_outputs_and_the_region_is_a_site_again() {
    let bit = marked(8, &[OpKind::Add]);
    let (sites, _) = adder_sites(&bit, &is_add);
    let mut ir = bit.clone();
    rebuild(
        &mut ir,
        &sites,
        &[Pick {
            site: 0,
            arch: AdderArch::KoggeStone,
            graph: None,
        }],
        1,
        true,
    )
    .unwrap();
    let t = top(&ir);
    let r = sites[0].region;
    let sums: Vec<Lit> = ir
        .arith_ports(t, r)
        .iter()
        .filter(|(role, _)| matches!(role, Role::Sum(_)))
        .map(|p| p.1)
        .collect();
    assert_eq!(sums.len(), 8);
    for (old, new) in sites[0].outs.iter().zip(&sums) {
        assert_ne!(old.node(), new.node(), "a role kept its old node");
        assert!(ir.is_alive(new.node()));
        assert_eq!(ir.node_dp_region(new.node()), Some(r));
    }
    // The rebuilt region is an intact adder region again, and rebuilds once more.
    let (again, skipped) = adder_sites(&ir, &is_add);
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(again.len(), 1);
    let mut twice = ir.clone();
    rebuild(
        &mut twice,
        &again,
        &[Pick {
            site: 0,
            arch: AdderArch::Ripple,
            graph: None,
        }],
        1,
        true,
    )
    .unwrap();
    assert!(same(&bit, &twice));
}

#[test]
fn a_gate_of_the_region_that_a_port_reads_is_a_boundary_failure_with_its_reason() {
    let bit = marked(6, &[OpKind::Add]);
    let (sites, _) = adder_sites(&bit, &is_add);
    let roles: std::collections::BTreeSet<u32> =
        sites[0].outs.iter().map(|l| l.node().raw()).collect();
    let inner = *sites[0]
        .gates
        .iter()
        .find(|g| !roles.contains(&g.raw()))
        .unwrap();
    let mut leaked = bit.clone();
    let m = top(&leaked);
    leaked
        .add_output(m, "leak", 0, Lit::new(inner, false))
        .unwrap();
    let (sites, skipped) = adder_sites(&leaked, &is_add);
    assert!(sites.is_empty());
    assert_eq!(skipped, vec![(DpRegionId::new(0), Skip::ReadFromOutside)]);
}

#[test]
fn a_site_whose_outputs_are_assigned_to_the_wrong_bits_is_refused_by_the_check() {
    let bit = marked(6, &[OpKind::Add]);
    let (mut sites, _) = adder_sites(&bit, &is_add);
    // Swap the bit of two outputs: the rebuilt adder then drives them crossed.
    sites[0].want.swap(1, 2);
    let mut ir = bit.clone();
    let e = rebuild(
        &mut ir,
        &sites,
        &[Pick {
            site: 0,
            arch: AdderArch::Sklansky,
            graph: None,
        }],
        1,
        true,
    )
    .unwrap_err();
    assert_eq!(e.code(), SYN1401);
}

/// A two-bit adder region whose carry into bit 1 was removed, as a step that knows the operands
/// does: the operand bits 0 are the literals that `low` makes from the inputs `p`, `q` and `t`.
/// The region is `a + b` only when these two are never both 1.
fn without_carry(low: impl Fn(&mut BitIr, BModuleId, [Lit; 3]) -> (Lit, Lit)) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut bit = |n: &str| ir.add_input(m, n, 0).unwrap();
    let ins = [bit("p"), bit("q"), bit("t")];
    let (a1, b1) = (bit("a1"), bit("b1"));
    let (a0, b0) = low(&mut ir, m, ins);
    let r = DpRegionId::new(0);
    let s0 = ir.xor(m, a0, b0, Some(r)).unwrap();
    let s1 = ir.xor(m, a1, b1, Some(r)).unwrap();
    ir.add_output(m, "y", 0, s0).unwrap();
    ir.add_output(m, "y", 1, s1).unwrap();
    let roles = vec![
        (Role::A(0), a0),
        (Role::A(1), a1),
        (Role::B(0), b0),
        (Role::B(1), b1),
        (Role::Cin, Lit::FALSE),
        (Role::Sum(0), s0),
        (Role::Sum(1), s1),
    ];
    ir.set_arith_ports(m, r, roles);
    assert_eq!(craft_bit::verify(&ir, &regions(1)).diags.len(), 0);
    ir
}

/// `a0 = p & q` and `b0 = p & !q`: never both 1.
fn exclusive(ir: &mut BitIr, m: BModuleId, [p, q, _]: [Lit; 3]) -> (Lit, Lit) {
    let a = ir.and(m, p, q, None).unwrap();
    (a, ir.and(m, p, q.not(), None).unwrap())
}

const SERIAL: [Pick; 1] = [Pick {
    site: 0,
    arch: AdderArch::Ripple,
    graph: None,
}];

#[test]
fn a_region_simplified_for_operand_values_that_never_occur_passes_the_check() {
    let bit = without_carry(exclusive);
    let (sites, _) = adder_sites(&bit, &is_add);
    let mut ir = bit.clone();
    let r = rebuild(&mut ir, &sites, &SERIAL, 1, true).unwrap();
    assert_eq!(r.open, vec![]);
    assert!(r.open_warning(&sites).is_none());
    // The rebuilt adder has the carry gate again, and the module is the same function.
    assert!(r.made > r.killed, "{r:?}");
    assert!(same(&bit, &ir));
}

#[test]
fn a_check_that_reads_the_operands_as_free_inputs_refuses_such_a_region() {
    let bit = without_carry(exclusive);
    let (sites, _) = adder_sites(&bit, &is_add);
    let blind = RebuildFaults {
        blind_check: true,
        ..RebuildFaults::default()
    };
    let (opts, job) = (effort(1000), Job::default());
    let e = rebuild_with(
        &mut bit.clone(),
        &sites,
        &SERIAL,
        1,
        Some((&opts, &job)),
        blind,
    )
    .unwrap_err();
    assert_eq!(e.code(), SYN1401);
}

#[test]
fn a_region_that_differs_for_an_operand_value_that_occurs_is_refused() {
    // `a0 = p & q` and `b0 = p & t` are both 1 for `p = q = t = 1`.
    let bit = without_carry(|ir, m, [p, q, t]| {
        let a = ir.and(m, p, q, None).unwrap();
        (a, ir.and(m, p, t, None).unwrap())
    });
    let (sites, _) = adder_sites(&bit, &is_add);
    let e = rebuild(&mut bit.clone(), &sites, &SERIAL, 1, true).unwrap_err();
    assert_eq!(e.code(), SYN1401);
    assert_eq!(
        e.message,
        "the adder ripple of region 0 differs from the region it replaces at output 1"
    );
}

#[test]
fn the_error_names_the_output_that_differs_among_many_that_need_the_operands() {
    // Fifteen bits without any carry. The operand bits are never both 1 except at bit 12, so
    // every output from 1 up differs on free operands and 13 is the first that really does.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let r = DpRegionId::new(0);
    let mut roles = vec![(Role::Cin, Lit::FALSE)];
    for i in 0..15 {
        let [p, q, t] = ["p", "q", "t"].map(|n| ir.add_input(m, n, i).unwrap());
        let a = ir.and(m, p, q, None).unwrap();
        let other = if i == 12 { t } else { q.not() };
        let b = ir.and(m, p, other, None).unwrap();
        let s = ir.xor(m, a, b, Some(r)).unwrap();
        ir.add_output(m, "y", i, s).unwrap();
        roles.extend([(Role::A(i), a), (Role::B(i), b), (Role::Sum(i), s)]);
    }
    ir.set_arith_ports(m, r, roles);
    let (sites, _) = adder_sites(&ir, &is_add);
    let e = rebuild(&mut ir, &sites, &SERIAL, 1, true).unwrap_err();
    assert_eq!(e.code(), SYN1401);
    assert_eq!(
        e.message,
        "the adder ripple of region 0 differs from the region it replaces at output 13"
    );
}

/// The effort of a check of `conflicts` conflicts for each solver call, with the solver as the
/// only method.
fn effort(conflicts: u64) -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(conflicts),
        escalation: 0,
        members: 1,
        local: false,
        seed: 1,
    }
}

#[test]
fn a_region_that_the_solver_does_not_decide_stays_with_a_warning() {
    // `a0` needs `p != q` and `q != t`, `b0` needs `p != t`: never both 1, which takes a
    // decision of the solver to see.
    let bit = without_carry(|ir, m, [p, q, t]| {
        let x = ir.xor(m, p, q, None).unwrap();
        let y = ir.xor(m, q, t, None).unwrap();
        (
            ir.and(m, x, y, None).unwrap(),
            ir.xor(m, p, t, None).unwrap(),
        )
    });
    let (sites, _) = adder_sites(&bit, &is_add);
    let job = Job::default();
    let run = |conflicts| {
        let mut ir = bit.clone();
        let opts = effort(conflicts);
        let none = RebuildFaults::default();
        let r = rebuild_with(&mut ir, &sites, &SERIAL, 1, Some((&opts, &job)), none).unwrap();
        assert!(same(&bit, &ir));
        r
    };
    let r = run(0);
    assert_eq!(r.open, vec![(0, 1)]);
    let d = r.open_warning(&sites).unwrap();
    assert_eq!(d.code(), SYN1414);
    assert!(
        d.message.starts_with("1 outputs of rebuilt adder regions")
            && d.message.ends_with("the first is output 1 of region 0"),
        "{}",
        d.message
    );
    assert_eq!(run(1000).open, vec![]);
}

#[test]
fn the_region_check_runs_only_with_the_self_check_on() {
    let bit = marked(6, &[OpKind::Add]);
    let (mut sites, _) = adder_sites(&bit, &is_add);
    sites[0].want.swap(1, 2);
    let picks = [Pick {
        site: 0,
        arch: AdderArch::Sklansky,
        graph: None,
    }];
    // On: the crossed outputs are caught.
    let mut on = bit.clone();
    let e = rebuild(&mut on, &sites, &picks, 1, true).unwrap_err();
    assert_eq!(e.code(), SYN1401);
    // Off: the check does not read the regions, so the edit goes through.
    let mut off = bit.clone();
    rebuild(&mut off, &sites, &picks, 1, false).unwrap();
}

#[test]
fn the_rebuild_is_the_same_with_the_region_check_on_and_off() {
    for kind in [OpKind::Add, OpKind::Sub, OpKind::Neg] {
        let bit = marked(7, &[kind]);
        let (sites, _) = adder_sites(&bit, &is_add);
        for arch in AdderArch::catalogue(sites[0].live()) {
            let picks = [Pick {
                site: 0,
                arch,
                graph: None,
            }];
            let mut on = bit.clone();
            let mut off = bit.clone();
            let a = rebuild(&mut on, &sites, &picks, 1, true).unwrap();
            let b = rebuild(&mut off, &sites, &picks, 1, false).unwrap();
            assert_eq!((a.made, a.killed), (b.made, b.killed), "{kind:?} {arch:?}");
            assert_eq!(
                format!("{on:?}"),
                format!("{off:?}"),
                "{kind:?} {}",
                arch.name()
            );
        }
    }
}

#[test]
fn a_region_rebuilt_as_a_min_size_graph_keeps_the_function_and_the_regions() {
    let bit = marked(24, &[OpKind::Add]);
    let (sites, _) = adder_sites(&bit, &is_add);
    for bitwise in [false, true] {
        for fanout in [4u8, 8, 16] {
            let arch = AdderArch::MinSize { fanout, bitwise };
            let picks = [Pick {
                site: 0,
                arch,
                graph: None,
            }];
            let mut ir = bit.clone();
            rebuild(&mut ir, &sites, &picks, 1, true)
                .unwrap_or_else(|d| panic!("{}: {d:?}", arch.name()));
            assert!(
                craft_bit::verify(&ir, &regions(1)).diags.is_empty(),
                "{}",
                arch.name()
            );
        }
    }
}

#[test]
fn a_kind_other_than_an_adder_is_never_a_site() {
    let bit = marked(4, &[OpKind::Add]);
    let (sites, skipped) = adder_sites(&bit, &|_| false);
    assert!(sites.is_empty() && skipped.is_empty());
}

/// A region whose tag does not fit the hash key is not opened: the adder is lowered with no mark
/// and nothing panics. With the base at the last tag, the first adder is marked and the others
/// are not.
#[test]
fn a_region_past_the_largest_tag_is_not_opened() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    for k in 0..3 {
        let a = input(&mut ir, m, &format!("a{k}"), 4);
        let b = input(&mut ir, m, &format!("b{k}"), 4);
        let v = nary(&mut ir, m, OpKind::Add, &[a, b]);
        let out = OpSpec::Output {
            name: &format!("y{k}"),
            value: v,
        };
        ir.add_op(m, out, None, None).unwrap();
    }
    let opts = LowerOpts {
        arith_regions: Some(craft_bit::hash::MAX_TAG - 1),
        ..LowerOpts::default()
    };
    let l = lower(&ir, libs(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(l.regions.len(), 1);
}

/// A role of an adder region on a gate that a region which is no adder owns (the partial product
/// of a sum region is the low sum bit of a product) does not dangle: the sum region is never
/// rebuilt, so the site stays. A role on a gate that another adder region owns is refused.
/// Mutation: an owner test that ignores `is_add` skips the site in both cases.
#[test]
fn a_role_on_a_gate_of_a_region_that_is_no_adder_does_not_skip_the_site() {
    let mut bit = marked(6, &[OpKind::Add]);
    let m = top(&bit);
    let r0 = DpRegionId::new(0);
    let ports = bit.arith_ports(m, r0).to_vec();
    let a0 = ports.iter().find(|p| p.0 == Role::A(0)).unwrap().1;
    let b0 = ports.iter().find(|p| p.0 == Role::B(0)).unwrap().1;
    let owner = DpRegionId::new(1);
    let outside = bit.and(m, a0, b0, Some(owner)).unwrap();
    let mut roles = ports;
    roles.push((Role::Cout, outside));
    bit.set_arith_ports(m, r0, roles);
    // The owner is a sum region: not an adder, the site stays.
    let only_r0 = |r: DpRegionId| r == r0;
    let (sites, skipped) = adder_sites(&bit, &only_r0);
    assert_eq!(skipped, vec![], "{skipped:?}");
    assert_eq!(sites.len(), 1);
    // The owner is an adder too: it could be rebuilt, so the role would dangle.
    let (sites, skipped) = adder_sites(&bit, &is_add);
    assert_eq!(sites.len(), 0);
    assert_eq!(skipped, vec![(r0, Skip::Outputs)]);
}
