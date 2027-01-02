//! SOP balancing on the session of a Bit IR module: the function is kept, no output is later
//! than before, a late input of a chain of selects ends near the output, a node with slack
//! keeps its two fanins, the boundaries of the balancing hold (roles, region tags, XOR rows,
//! frozen gates),
//! and the result is the same on a second run. Each rule has a fault that fails its test.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use std::collections::BTreeMap;

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeKind};
use craft_core::id::DpRegionId;
use craft_logic::frozen::{ACTIVE_EDIT, EDIT};
use craft_logic::{
    AigOps, BitNet, Faults, Network, SopBalanceParams, SopBalanceStats, Storage, sop_balance_in,
};

use super::apply::Rng;
use super::balance_session::{ands, chain, in_cone};
use super::rewrite_session::{depth_of, ensure, kept, net, roles_of};

/// The pass on module `m` with the input rows at the levels of `levels` (0 for a row it does
/// not name) and the required levels `required` of the outputs.
fn run(
    ir: &mut BitIr,
    m: BModuleId,
    levels: &BTreeMap<u32, u32>,
    required: Vec<Option<u32>>,
    faults: Faults,
) -> SopBalanceStats {
    let (mut s, _) = BitNet::open_with(&mut *ir, m, &Serial, faults).unwrap();
    for i in 0..s.num_inputs() {
        let local = s.input_node(i);
        let level = s
            .body()
            .row_of(local)
            .and_then(|row| levels.get(&row))
            .copied()
            .unwrap_or(0);
        s.set_level(local, level);
    }
    let stats = sop_balance_in(
        &mut s,
        &SopBalanceParams {
            required,
            ..SopBalanceParams::default()
        },
    );
    s.commit().unwrap();
    stats
}

/// The level of each output of `m` in port order with the input rows at `levels`: one level for
/// each gate.
fn arrivals(ir: &BitIr, m: BModuleId, levels: &BTreeMap<u32, u32>) -> Vec<u32> {
    let mut at: BTreeMap<u32, u32> = BTreeMap::new();
    let mut out = Vec::new();
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir != BitPortDir::Out {
            continue;
        }
        let root = Lit::from_raw(info.driver).node();
        let mut stack = vec![(root, false)];
        while let Some((n, done)) = stack.pop() {
            if at.contains_key(&n.raw()) {
                continue;
            }
            if !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                at.insert(n.raw(), levels.get(&n.raw()).copied().unwrap_or(0));
                continue;
            }
            let f = ir.fanins(n);
            if done {
                let l = 1 + f.iter().map(|l| at[&l.node().raw()]).max().unwrap_or(0);
                at.insert(n.raw(), l);
            } else {
                stack.push((n, true));
                stack.extend(f.iter().map(|l| (l.node(), false)));
            }
        }
        out.push(at[&root.raw()]);
    }
    out
}

fn mux(ir: &mut BitIr, m: BModuleId, s: Lit, a: Lit, b: Lit) -> Lit {
    let x = ir.and(m, s, a, None).unwrap();
    let y = ir.and(m, s.not(), b, None).unwrap();
    ir.and(m, x.not(), y.not(), None).unwrap().not()
}

/// A chain of `n` selects: the late input `late` is the data of the first, each next one
/// selects between the one before and an input of its own. The IR, the module and the row of
/// the late input.
fn selects(n: u32) -> (BitIr, BModuleId, u32) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let late = ir.add_input(m, "late", 0).unwrap();
    let mut y = late;
    for i in 0..n {
        let s = ir.add_input(m, "s", i).unwrap();
        let d = ir.add_input(m, "d", i).unwrap();
        y = mux(&mut ir, m, s, y, d);
    }
    ir.add_output(m, "o", 0, y).unwrap();
    (ir, m, late.node().raw())
}

const LATE: u32 = 20;

/// Two selects in series with the data of the first 20 levels late: the level of the output
/// above the late input after the pass.
fn late_select(f: Faults) -> Result<u32, String> {
    let (before, m, late) = selects(2);
    let levels = BTreeMap::from([(late, LATE)]);
    ensure(
        arrivals(&before, m, &levels) == [LATE + 4],
        "the chain has the late input four levels below its output",
    )?;
    let mut ir = before.clone();
    run(&mut ir, m, &levels, Vec::new(), f);
    kept(&before, &ir, m)?;
    Ok(arrivals(&ir, m, &levels)[0] - LATE)
}

#[test]
fn a_late_input_of_two_selects_ends_two_levels_below_the_output() {
    assert_eq!(late_select(Faults::default()), Ok(2));
}

#[test]
fn the_fault_sop_arrivals_ignored_leaves_the_late_input_where_it_was() {
    let f = Faults {
        sop_arrivals_ignored: true,
        ..Faults::default()
    };
    assert_eq!(late_select(f), Ok(4));
}

/// One run moves a late input up by the reach of one cut of six leaves, and a run on the result
/// goes on from there: after two runs the late input of a chain of five selects is two levels
/// below the output, and later runs leave it there.
#[test]
fn a_late_input_of_five_selects_is_two_levels_below_the_output_after_two_runs() {
    let (before, m, late) = selects(5);
    let levels = BTreeMap::from([(late, LATE)]);
    assert_eq!(arrivals(&before, m, &levels), [LATE + 10]);
    let mut ir = before.clone();
    let mut seen = Vec::new();
    for _ in 0..4 {
        run(&mut ir, m, &levels, Vec::new(), Faults::default());
        kept(&before, &ir, m).unwrap();
        seen.push(arrivals(&ir, m, &levels)[0] - LATE);
    }
    assert_eq!(
        seen,
        [4, 2, 2, 2],
        "levels above the late input, run by run"
    );
}

/// The gate `(late' + a1' + a2')(b' + c') e`, with the first factor a chain that starts at the
/// late input and is read twice: the cover of its complement, `late a1 a2 + b c + e'`, has the
/// late input in one cube, the cover of the function in two.
fn complement_case(f: Faults) -> Result<u32, String> {
    let mut before = BitIr::new();
    let m = before.add_module("m");
    let late = before.add_input(m, "late", 0).unwrap();
    let a: Vec<Lit> = (0..2)
        .map(|i| before.add_input(m, "a", i).unwrap())
        .collect();
    let b = before.add_input(m, "b", 0).unwrap();
    let c = before.add_input(m, "c", 0).unwrap();
    let e = before.add_input(m, "e", 0).unwrap();
    let mut p = late;
    for &x in &a {
        p = before.and(m, p, x, None).unwrap();
    }
    let x1 = before.and(m, p.not(), b.not(), None).unwrap();
    let x2 = before.and(m, p.not(), c.not(), None).unwrap();
    let sum = before.and(m, x1.not(), x2.not(), None).unwrap().not();
    let top = before.and(m, sum, e, None).unwrap();
    before.add_output(m, "o", 0, top).unwrap();
    let levels = BTreeMap::from([(late.node().raw(), LATE)]);
    ensure(
        arrivals(&before, m, &levels) == [LATE + 5],
        "the late input is five levels below the output",
    )?;
    let mut ir = before.clone();
    run(&mut ir, m, &levels, Vec::new(), f);
    kept(&before, &ir, m)?;
    Ok(arrivals(&ir, m, &levels)[0] - LATE)
}

#[test]
fn the_cover_of_the_complement_is_taken_when_it_is_earlier() {
    assert_eq!(complement_case(Faults::default()), Ok(2));
}

#[test]
fn the_fault_sop_function_only_is_a_level_later() {
    let f = Faults {
        sop_function_only: true,
        ..Faults::default()
    };
    assert_eq!(complement_case(f), Ok(3));
}

/// Two selects with a late input and an output that may be as late as it is: the gates that are
/// built as sums of products and those built over their two fanins.
fn with_slack(f: Faults) -> (SopBalanceStats, bool) {
    let (before, m, late) = selects(2);
    let levels = BTreeMap::from([(late, LATE)]);
    let mut ir = before.clone();
    let stats = run(&mut ir, m, &levels, vec![Some(LATE + 4)], f);
    kept(&before, &ir, m).unwrap();
    assert!(arrivals(&ir, m, &levels)[0] <= LATE + 4);
    (stats, ands(&ir, m).len() == ands(&before, m).len())
}

#[test]
fn an_output_with_a_later_required_level_keeps_its_structure() {
    let want = SopBalanceStats {
        sop: 0,
        structural: 6,
    };
    assert_eq!(with_slack(Faults::default()), (want, true));
}

#[test]
fn the_fault_sop_no_required_builds_the_earliest_form_whatever_the_slack() {
    let f = Faults {
        sop_no_required: true,
        ..Faults::default()
    };
    let (stats, same) = with_slack(f);
    assert!(stats.sop > 0 && !same, "{stats:?}");
}

#[test]
fn the_fault_sop_no_structural_builds_a_node_with_slack_as_a_sum_of_products() {
    let f = Faults {
        sop_no_structural: true,
        ..Faults::default()
    };
    // the gates with no other cut than their two fanins are still built over them
    let (stats, _) = with_slack(f);
    assert!(stats.sop > 0, "{stats:?}");
}

/// Without a required level from the caller an output is held to its best arrival, and a second
/// output whose cone has no late input keeps its gates.
#[test]
fn only_the_cone_of_the_late_input_is_built_again() {
    let (mut before, m, late) = selects(2);
    let e: Vec<Lit> = (0..3)
        .map(|i| before.add_input(m, "e", i).unwrap())
        .collect();
    let g = before.and(m, e[0], e[1].not(), None).unwrap();
    let h = before.and(m, g.not(), e[2], None).unwrap();
    before.add_output(m, "p", 0, h).unwrap();
    let levels = BTreeMap::from([(late, LATE)]);
    let mut ir = before.clone();
    let stats = run(&mut ir, m, &levels, Vec::new(), Faults::default());
    kept(&before, &ir, m).unwrap();
    assert_eq!(arrivals(&ir, m, &levels), [LATE + 2, 2]);
    // the two gates of the second output, and the two products of the data inputs that the
    // form of the first output reads as leaves
    assert_eq!(stats.structural, 4, "{stats:?}");
    assert_eq!(stats.sop, 1, "{stats:?}");
}

/// Two chains of two selects, each with a late input and a required level two levels above it.
/// The first can be there; the late input of the second passes one gate more before the
/// selects, so its output is a level late at best. The first may then be a level late too,
/// and takes the form of a smaller cut, which has a gate less.
fn two_chains(f: Faults) -> (Vec<u32>, usize) {
    let mut before = BitIr::new();
    let m = before.add_module("m");
    let mut lates = Vec::new();
    for k in 0..2 {
        let late = before.add_input(m, "late", k).unwrap();
        lates.push(late.node().raw());
        let mut y = late;
        if k == 1 {
            let e = before.add_input(m, "e", 0).unwrap();
            y = before.xor(m, y, e, None).unwrap();
        }
        for i in 0..2 {
            let s = before.add_input(m, "s", 2 * k + i).unwrap();
            let d = before.add_input(m, "d", 2 * k + i).unwrap();
            y = mux(&mut before, m, s, y, d);
        }
        before.add_output(m, "o", k, y).unwrap();
    }
    let levels: BTreeMap<u32, u32> = lates.iter().map(|&l| (l, LATE)).collect();
    let mut ir = before.clone();
    run(&mut ir, m, &levels, vec![Some(LATE + 2), Some(LATE + 2)], f);
    kept(&before, &ir, m).unwrap();
    (arrivals(&ir, m, &levels), ands(&ir, m).len())
}

#[test]
fn the_outputs_share_the_lateness_of_the_one_that_misses_its_level() {
    let (at, gates) = two_chains(Faults::default());
    assert_eq!(at, [LATE + 3, LATE + 3]);
    let f = Faults {
        sop_lateness_not_shared: true,
        ..Faults::default()
    };
    let (alone, more) = two_chains(f);
    assert_eq!(alone, [LATE + 2, LATE + 3]);
    assert!(gates <= more, "{gates} gates against {more}");
}

// ---- the function and the levels on random modules ----

fn random_case(seed: u64, faults: Faults) -> Result<(usize, u32), String> {
    let n = net(seed * 7919, 6, 120, 6, seed.is_multiple_of(2));
    let mut rng = Rng(seed | 1);
    let levels: BTreeMap<u32, u32> =
        n.ir.ports_of(n.m)
            .iter()
            .filter(|p| n.ir.port_info(**p).dir == BitPortDir::In)
            .map(|p| {
                let row = Lit::from_raw(n.ir.port_info(*p).driver).node().raw();
                (
                    row,
                    if seed.is_multiple_of(3) {
                        0
                    } else {
                        rng.below(9) as u32
                    },
                )
            })
            .collect();
    let mut ir = n.ir.clone();
    let stats = run(&mut ir, n.m, &levels, Vec::new(), faults);
    kept(&n.ir, &ir, n.m)?;
    ensure(roles_of(&ir, n.m).len() == n.roles, "a role is lost")?;
    for (_, _, l) in roles_of(&ir, n.m) {
        ensure(ir.is_alive(l.node()), "a role names a dead row")?;
    }
    let (was, is) = (arrivals(&n.ir, n.m, &levels), arrivals(&ir, n.m, &levels));
    ensure(was.len() == is.len(), "an output is lost")?;
    ensure(
        was.iter().zip(&is).all(|(w, i)| i <= w),
        "an output is later than it was",
    )?;
    ensure(
        depth_of(&ir, n.m)? <= depth_of(&n.ir, n.m)? || !seed.is_multiple_of(3),
        "the network is deeper than it was",
    )?;
    let gain: u32 = was.iter().zip(&is).map(|(w, i)| w - i).sum();
    Ok((n.roles, gain + stats.sop.min(1)))
}

#[test]
fn random_modules_keep_their_function_and_no_output_is_later() {
    let (mut roles, mut gain) = (0, 0);
    for seed in 1..=150_u64 {
        let (r, g) =
            random_case(seed, Faults::default()).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        roles += r;
        gain += g;
    }
    assert!(roles > 100 && gain > 100, "{roles} roles, {gain} levels");
}

// ---- the boundaries ----

/// A pinned node is a leaf of the cuts above it: the role names a node the output reads.
fn pinned_leaf(f: Faults) -> Result<(), String> {
    let c = chain(Some(0), true, true);
    let mut ir = c.ir.clone();
    run(&mut ir, c.m, &BTreeMap::new(), Vec::new(), f);
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    let held = roles[0].2;
    ensure(ir.is_alive(held.node()), "the role names a live row")?;
    let out = Lit::from_raw(ir.port_info(ir.ports_of(c.m)[5]).driver);
    ensure(
        in_cone(&ir, out, held),
        "the node of the role is in the cone of the output",
    )?;
    ensure(
        depth_of(&ir, c.m)? < depth_of(&c.ir, c.m)?,
        "the chain above the role is balanced",
    )?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn a_pinned_node_is_a_leaf_of_the_cuts() {
    pinned_leaf(Faults::default()).unwrap();
}

#[test]
fn the_fault_sop_pins_not_boundary_takes_a_cut_through_the_role() {
    let f = Faults {
        sop_pins_not_boundary: true,
        ..Faults::default()
    };
    assert_eq!(
        pinned_leaf(f),
        Err("the node of the role is in the cone of the output".to_owned())
    );
}

/// A chain whose two lower gates are in region 1 and whose two upper gates are in region 0: the
/// gates of each region after the pass.
fn two_regions(f: Faults) -> Result<(usize, usize), String> {
    let mut before = BitIr::new();
    let m = before.add_module("m");
    let i: Vec<Lit> = (0..5)
        .map(|k| before.add_input(m, "i", k).unwrap())
        .collect();
    let (r0, r1) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let g1 = before.and(m, i[0], i[1], r1).unwrap();
    let g2 = before.and(m, g1, i[2], r1).unwrap();
    let g3 = before.and(m, g2, i[3], r0).unwrap();
    let g4 = before.and(m, g3, i[4], r0).unwrap();
    before.add_output(m, "o", 0, g4).unwrap();
    let mut ir = before.clone();
    run(&mut ir, m, &BTreeMap::new(), Vec::new(), f);
    kept(&before, &ir, m)?;
    ensure(depth_of(&ir, m)? == 3, "the upper chain is balanced")?;
    let count = |r: Option<DpRegionId>| {
        ands(&ir, m)
            .iter()
            .filter(|n| ir.node_dp_region(**n) == r)
            .count()
    };
    ensure(count(None) == 0, "a gate is in no region")?;
    Ok((count(r0), count(r1)))
}

#[test]
fn a_cut_stops_at_a_gate_of_another_region_and_the_gates_keep_the_region_of_their_root() {
    assert_eq!(two_regions(Faults::default()), Ok((2, 2)));
}

#[test]
fn the_fault_cut_across_tags_builds_the_other_region_into_the_form() {
    let f = Faults {
        cut_across_tags: true,
        ..Faults::default()
    };
    assert_ne!(two_regions(f), Ok((2, 2)));
}

#[test]
fn the_fault_rebuild_tag_lost_makes_the_gates_in_no_region() {
    let f = Faults {
        rebuild_tag_lost: true,
        ..Faults::default()
    };
    assert_eq!(two_regions(f), Err("a gate is in no region".to_owned()));
}

/// An XOR row is a leaf of the cuts and is copied over the images of its operands; the selects
/// below it and above it are built again.
#[test]
fn an_xor_row_is_a_leaf_that_is_copied() {
    let mut before = BitIr::new();
    let m = before.add_module("m");
    let late = before.add_input(m, "late", 0).unwrap();
    let s: Vec<Lit> = (0..4)
        .map(|i| before.add_input(m, "s", i).unwrap())
        .collect();
    let d: Vec<Lit> = (0..5)
        .map(|i| before.add_input(m, "d", i).unwrap())
        .collect();
    let mut y = late;
    for k in 0..2 {
        y = mux(&mut before, m, s[k], y, d[k]);
    }
    y = before.xor(m, y, d[4], None).unwrap();
    for k in 2..4 {
        y = mux(&mut before, m, s[k], y, d[k]);
    }
    before.add_output(m, "o", 0, y).unwrap();
    let levels = BTreeMap::from([(late.node().raw(), LATE)]);
    assert_eq!(arrivals(&before, m, &levels), [LATE + 9]);
    let mut ir = before.clone();
    run(&mut ir, m, &levels, Vec::new(), Faults::default());
    kept(&before, &ir, m).unwrap();
    let xors = ir
        .nodes_of(m)
        .iter()
        .filter(|n| ir.is_alive(**n) && ir.node_kind(**n) == NodeKind::Xor)
        .count();
    assert_eq!(xors, 1, "the row is copied once");
    assert_eq!(arrivals(&ir, m, &levels), [LATE + 5]);
}

/// Two selects in series with the data of the first 20 levels late and one gate frozen: the
/// output gate of the second select (`top`) or that of the first, which every cut of the second
/// has to stop at. The level of the output above the late input after the pass and the number
/// of frozen nodes.
fn frozen_gate(top: bool, f: Faults) -> Result<(u32, usize), String> {
    let (before, m, late) = selects(2);
    let levels = BTreeMap::from([(late, LATE)]);
    let mut ir = before.clone();
    let out = Lit::from_raw(ir.port_info(*ir.ports_of(m).last().unwrap()).driver).node();
    // the output gate of a select reads its two products; the one operand of a product of the
    // second select that is a gate is the output gate of the first select
    let first = ir
        .fanins(out)
        .iter()
        .flat_map(|p| ir.fanins(p.node()).to_vec())
        .map(Lit::node)
        .find(|n| ir.node_kind(*n) == NodeKind::And)
        .ok_or("the second select reads the first")?;
    let hold = if top { out } else { first };
    let (mut s, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    for i in 0..s.num_inputs() {
        let local = s.input_node(i);
        let level = if s.body().row_of(local) == Some(late) {
            LATE
        } else {
            0
        };
        s.set_level(local, level);
    }
    s.set_frozen_active(ACTIVE_EDIT);
    s.freeze(hold.raw(), EDIT);
    sop_balance_in(&mut s, &SopBalanceParams::default());
    let frozen = s.aux().frozen.count();
    let root = s.output(0).node();
    let held_by_output = if top {
        s.frozen(root)
    } else {
        // the product of the second select still reads the frozen gate
        s.gate_of(root).is_some_and(|g| {
            g.fanins.iter().any(|p| {
                s.gate_of(p.node())
                    .is_some_and(|g| g.fanins.iter().any(|l| s.frozen(l.node())))
            })
        })
    };
    s.commit().unwrap();
    kept(&before, &ir, m)?;
    ensure(held_by_output, "the output reads the frozen gate")?;
    Ok((arrivals(&ir, m, &levels)[0] - LATE, frozen))
}

/// A frozen gate is copied over the images of its operands: the output gate stays a gate of two
/// fanins, so the late input is three levels below the output (two with nothing frozen, see
/// `a_late_input_of_two_selects_ends_two_levels_below_the_output`), and it alone is frozen.
#[test]
fn a_frozen_gate_is_copied_and_not_built_as_a_sum_of_products() {
    assert_eq!(frozen_gate(true, Faults::default()), Ok((3, 1)));
}

#[test]
fn the_fault_sop_frozen_not_boundary_builds_the_frozen_gate_again() {
    let f = Faults {
        sop_frozen_not_boundary: true,
        ..Faults::default()
    };
    assert_ne!(frozen_gate(true, f), Ok((3, 1)));
}

/// A frozen gate is a leaf of every cut above it: the second select is built over the output of
/// the first, so the late input stays four levels below the output.
#[test]
fn a_frozen_gate_is_a_leaf_of_the_cuts() {
    assert_eq!(frozen_gate(false, Faults::default()), Ok((4, 1)));
}

/// Two guards hold this boundary: the pass gives a frozen gate the cut of itself only, and the
/// cuts of a session stop at a frozen fanin. With both off the cut of the output goes through.
#[test]
fn the_faults_of_both_guards_take_a_cut_through_the_frozen_gate() {
    let f = Faults {
        sop_frozen_not_boundary: true,
        frozen_cut_through: true,
        ..Faults::default()
    };
    assert_eq!(
        frozen_gate(false, f),
        Err("the output reads the frozen gate".to_owned())
    );
    for one in [
        Faults {
            sop_frozen_not_boundary: true,
            ..Faults::default()
        },
        Faults {
            frozen_cut_through: true,
            ..Faults::default()
        },
    ] {
        assert_eq!(frozen_gate(false, one), Ok((4, 1)));
    }
}

// ---- the same result on a second run ----

#[test]
fn two_runs_on_one_module_give_the_same_rows() {
    let n = net(31 * 7919, 10, 600, 20, true);
    let levels: BTreeMap<u32, u32> =
        n.ir.ports_of(n.m)
            .iter()
            .filter(|p| n.ir.port_info(**p).dir == BitPortDir::In)
            .enumerate()
            .map(|(k, p)| {
                let row = Lit::from_raw(n.ir.port_info(*p).driver).node().raw();
                (row, (k as u32 * 5) % 7)
            })
            .collect();
    let once = || {
        let mut ir = n.ir.clone();
        ir.unshare();
        let stats = run(&mut ir, n.m, &levels, Vec::new(), Faults::default());
        (ir, stats)
    };
    let (a, sa) = once();
    let (b, sb) = once();
    assert!(a.content_eq(&b), "the rows differ");
    assert_eq!(sa, sb);
    assert!(sa.sop > 0, "{sa:?}");
    assert!(!a.content_eq(&n.ir), "the run changed nothing");
    kept(&n.ir, &a, n.m).unwrap();
}
