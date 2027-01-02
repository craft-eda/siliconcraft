//! Tests of the module session ([`BitBody`]): the local ids, the lists of readers, the
//! duplicates found at open (the same at any thread count), write-through edits and commit.
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "literals read best as a, b, g, x; the test sizes are small"
)]

use craft_core::id::DpRegionId;
use craft_db::Role;

use crate::fan::{pack_gate, pack_slot};
use crate::flat::{Par, Serial};
use crate::flat_par_tests::Threads;
use crate::hash::Key;
use crate::ir::{IN_PLACE_PERMUTES, OpenFaults, OpenState};
use crate::verify::verify;
use crate::verify_tests::regions;
use crate::*;

/// Inputs `a` and `b`, `g = a & b`, `x = g ^ a`, outputs `o0 = g`, `o1 = !x`.
fn small() -> (BitIr, BModuleId, [Lit; 4]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, a, None).unwrap();
    ir.add_output(m, "o0", 0, g).unwrap();
    ir.add_output(m, "o1", 0, Lit::new(x.node(), !x.is_compl()))
        .unwrap();
    (ir, m, [a, b, g, x])
}

#[test]
fn open_numbers_the_rows_and_lists_the_readers_in_order() {
    let (mut ir, m, _) = small();
    let (body, opened) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // the constant, a, b, g, x
    assert_eq!(body.id_bound(), 5);
    assert_eq!(body.leaves(), &[1, 2]);
    assert_eq!(opened.duplicates, Vec::<(u32, u32)>::new());
    assert_eq!(body.num_slots(), 2);
    // a is read by g first, then by x (gates in id order, first operand then second)
    assert_eq!(body.readers(1), &[pack_gate(3), pack_gate(4)]);
    assert_eq!(body.readers(2), &[pack_gate(3)]);
    // g is read by x, then by the port o0
    assert_eq!(body.readers(3), &[pack_gate(4), pack_slot(0)]);
    assert_eq!(body.readers(4), &[pack_slot(1)]);
    assert_eq!(body.view(3), View::And([2, 4]));
    assert_eq!(body.view(4), View::Xor([2, 6]));
    // the driver of o1 is the complemented x
    assert_eq!(body.driver(0), 6);
    assert_eq!(body.driver(1), 9);
}

#[test]
fn the_rows_set_after_a_mark_are_listed_once_and_in_order() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // g (local 3) is set before the mark, x (local 4) twice after it.
    body.set_fanins(3, [2, 4]);
    let mark = body.touched_mark();
    assert_eq!(mark, 1);
    assert_eq!(body.touched_since(mark), Vec::<u32>::new());
    body.set_fanins(4, [2, 6]);
    body.set_fanins(4, [2, 6]);
    assert_eq!(body.touched_since(mark), vec![4]);
    assert_eq!(body.touched_since(0), vec![3, 4]);
    assert_eq!(body.touched_row_ids(), vec![3, 4]);
}

#[test]
fn a_row_dead_at_open_is_dead_in_the_session() {
    let (mut ir, m, [a, b, _, _]) = small();
    let extra = ir.and(m, a, Lit::from_raw(b.raw() ^ 1), None).unwrap();
    ir.kill_node(extra.node()).unwrap();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    assert_eq!(body.view(5), View::State(State::Dead));
    assert!(body.readers(1).iter().all(|p| p != pack_gate(5)));
}

#[test]
fn only_a_gate_with_the_same_kind_operands_and_tag_is_a_duplicate() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let r = Some(DpRegionId::new(0));
    let g1 = ir.and(m, a, b, None).unwrap(); // 3
    let g2 = ir.and(m, b, a, None).unwrap(); // 4, duplicate of 3
    let _other_tag = ir.and(m, a, b, r).unwrap(); // 5
    let _compl = ir.and(m, a, b.not(), None).unwrap(); // 6
    let _xor = ir.xor(m, a, b, None).unwrap(); // 7
    let _xor2 = ir.xor(m, a.not(), b, None).unwrap(); // 8, duplicate of 7 (parity on the result)
    let _again = ir.and(m, a, b, r).unwrap(); // 9, duplicate of 5
    assert_ne!(g1, g2);
    let (_body, opened) = BitBody::open(&mut ir, m, &Serial).unwrap();
    assert_eq!(opened.duplicates, vec![(4, 3), (8, 7), (9, 5)]);
}

/// 300 inputs and `gates` ANDs over pseudo random pairs, so most pairs repeat.
fn many(gates: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..40).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let mut pick = |n: usize| {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 33) as usize % n
    };
    for _ in 0..gates {
        let (a, b) = (ins[pick(40)], ins[pick(40)]);
        let (a, b) = (a, Lit::from_raw(b.raw() ^ pick(2) as u32));
        if a.node() != b.node() {
            ir.and(m, a, b, None).unwrap();
        }
    }
    (ir, m)
}

fn session_summary<P: Par>(
    par: &P,
    ir: &BitIr,
    m: BModuleId,
) -> (Vec<(u32, u32)>, Vec<Vec<u32>>, usize) {
    let mut copy = ir.clone();
    let (body, opened) = BitBody::open(&mut copy, m, par).unwrap();
    let readers = (0..body.id_bound())
        .map(|i| body.readers(i).to_vec())
        .collect();
    // the table holds the lowest node of every key
    let mut hits = 0;
    for l in 1..body.id_bound() {
        if let View::And([a, b]) = body.view(l) {
            let got = body.table_get(&Key::and(a, b, 0)).unwrap();
            assert!(got <= l);
            hits += usize::from(got == l);
        }
    }
    (opened.duplicates, readers, hits)
}

#[test]
fn the_duplicates_and_the_lists_are_the_same_at_any_thread_count() {
    let (ir, m) = many(150_000);
    let want = session_summary(&Serial, &ir, m);
    assert!(
        want.0.len() > 100_000,
        "most gates repeat: {}",
        want.0.len()
    );
    assert!(want.0.iter().all(|&(d, k)| k < d), "the lowest id wins");
    assert!(want.0.windows(2).all(|w| w[0].0 < w[1].0), "in id order");
    for n in [1, 8, 16] {
        assert_eq!(session_summary(&Threads(n), &ir, m), want, "{n} threads");
    }
}

/// A module with every kind of row and slot over several blocks of the parallel open: many
/// inputs (leaves), gates with a region on some, registers, fixed cells and output ports. Rows
/// of another module sit between them (`gap` of them after each row of `m`), so the rows of the
/// module are not contiguous and, with a large gap, so far apart that the row map is the sorted
/// one.
fn rich(rows: usize, gap: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let other = ir.add_module("other");
    let m = ir.add_module("m");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let mut pool = vec![clk];
    let mut s = 0x2545_F491_4F6C_DD1Du64;
    let mut pick = |n: usize| {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 33) as usize % n
    };
    for i in 0..rows {
        for k in 0..gap {
            ir.add_input(other, "x", (i * gap + k) as u32).unwrap();
        }
        let n = pool.len();
        let l = match i % 7 {
            0 | 1 => ir.add_input(m, "i", i as u32).unwrap(),
            2 | 3 => {
                let (a, b) = (pool[pick(n)], pool[pick(n)]);
                let b = Lit::from_raw(b.raw() ^ pick(2) as u32);
                if a.node() == b.node() {
                    a
                } else if i % 4 == 2 {
                    ir.xor(m, a, b, None).unwrap()
                } else {
                    let tag = (i % 3 == 0).then(|| DpRegionId::new(i as u32 % 5));
                    ir.and(m, a, b, tag).unwrap()
                }
            }
            4 => {
                let d = pool[pick(n)];
                let spec = DffSpec {
                    clk,
                    d,
                    en: None,
                    async_ctrl: None,
                    sync_ctrl: None,
                };
                ir.dff(m, spec, &format!("r{i}"), None).unwrap().1
            }
            5 => {
                let a = pool[pick(n)];
                let c = ir
                    .fixed_cell(
                        m,
                        craft_core::id::LibCellId::new(0),
                        &format!("c{i}"),
                        &[(0, a)],
                        &[1],
                        None,
                    )
                    .unwrap();
                c.1[0]
            }
            _ => {
                let a = pool[pick(n)];
                ir.add_output(m, "o", i as u32, a).unwrap();
                a
            }
        };
        pool.push(l);
    }
    (ir, m)
}

fn open_state<P: Par>(par: &P, ir: &BitIr, m: BModuleId) -> OpenState {
    let mut copy = ir.clone();
    BitBody::open(&mut copy, m, par).unwrap().0.open_state()
}

#[test]
fn the_open_is_the_same_at_any_thread_count_over_several_blocks() {
    // contiguous-ish rows (the dense row map) and rows far apart (the sorted row map)
    for (rows, gap) in [(60_000, 0), (60_000, 1), (70_000, 9)] {
        let (ir, m) = rich(rows, gap);
        let want = open_state(&Serial, &ir, m);
        assert!(
            want.glob.len() > 3 * 16_384,
            "several blocks of rows: {rows} {gap} {}",
            want.glob.len()
        );
        assert!(want.slots.len() > 2 * 1024, "several ranges of slots");
        assert!(want.tags.iter().any(|&t| t != 0), "regions");
        assert!(want.leaves.len() > 20_000, "{}", want.leaves.len());
        assert!(!want.glob.windows(2).skip(1).all(|w| w[1] == w[0] + 1) || gap == 0);
        for n in [1, 8, 16] {
            assert!(
                open_state(&Threads(n), &ir, m) == want,
                "rows {rows} gap {gap}: {n} threads"
            );
        }
    }
}

#[test]
fn edits_stay_in_the_session_until_commit_and_commit_writes_them() {
    let (mut ir, m, [a, b, g, x]) = small();
    let before = ir.clone();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // a new gate `a & !x` at the next local id
        let n = body.push_gate(false, [2, 9], 0, 7);
        assert_eq!(n, 5);
        // x reads a and b now instead of g
        body.set_fanins(4, [2, 4]);
        assert_eq!(body.view(4), View::Xor([2, 4]));
        // the IR is the IR as at open
        assert_eq!(body.ir().node_count(), 5);
        assert_eq!(body.ir().fanins(x.node()), [a, g]);
        let (_, done) = body.commit().unwrap();
        assert_eq!((done.killed, done.made), (0, 1));
    }
    assert_eq!(ir.fanins(x.node()), [a, b]);
    assert_eq!(before.fanins(x.node()), [a, g], "the clone is not changed");
    assert!(ir.is_alive(g.node()) && ir.is_alive(x.node()));
    // the new row is a row of the module, after the others, with the operands as given
    assert_eq!(ir.nodes_of(m).len(), 5);
    assert_eq!(ir.node_count(), 6);
    assert_eq!(ir.fanins(NodeId::new(5)), [a, Lit::from_raw(x.raw() ^ 1)]);
    assert_eq!(*ir.nodes.origin.get(5), 7);
}

#[test]
fn a_gate_made_and_killed_in_the_session_gets_no_row() {
    let (mut ir, m, _) = small();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let n = body.push_gate(false, [2, 9], 0, 0);
        assert_eq!(body.row_of(n), None, "no row before the commit");
        body.set_state(n, State::Dead);
        body.set_state(3, State::Dead);
        let (_, done) = body.commit().unwrap();
        // the row of g dies; the gate made had no row to kill
        assert_eq!(
            (done.killed, done.made, done.discarded),
            (1, 0, 1),
            "{done:?}"
        );
    }
    assert!(!ir.is_alive(NodeId::new(3)));
    assert_eq!(ir.node_count(), 5, "no row was appended");
    assert_eq!(ir.nodes_of(m).len(), 3, "the live rows of the module");
}

#[test]
fn the_live_gates_made_get_rows_in_creation_order_and_the_dead_ones_are_skipped() {
    let (mut ir, m, [a, b, _, _]) = small();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        body.push_gate(false, [2, 5], 0, 0);
        let k1 = body.push_gate(false, [3, 4], 0, 0);
        let k2 = body.push_gate(false, [3, 5], 0, 0);
        // a gate that reads a gate made: the operand gets its row at commit
        let k3 = body.push_gate(false, [k2 << 1, 2], 0, 0);
        body.set_state(k1, State::Dead);
        let (_, done) = body.commit().unwrap();
        assert_eq!((done.made, done.discarded, done.killed), (3, 1, 0));
        assert_eq!(k3, 8);
    }
    let row = |r: u32| ir.fanins(NodeId::new(r));
    let (na, nb) = (a.raw() ^ 1, b.raw() ^ 1);
    assert_eq!(row(5), [Lit::from_raw(a.raw()), Lit::from_raw(nb)]);
    assert_eq!(row(6), [Lit::from_raw(na), Lit::from_raw(nb)]);
    // k3 reads the row of k2 (6), which is below the 7th row
    assert_eq!(row(7), [a, Lit::from_raw(6 << 1)]);
    assert_eq!(ir.node_count(), 8);
    let rep = verify(&ir, &regions(4));
    assert!(rep.is_ok(), "{:?}", rep.diags);
}

#[test]
fn a_gate_that_reads_a_gate_made_and_killed_is_refused_and_nothing_is_written() {
    let (mut ir, m, _) = small();
    let before = ir.clone();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let k0 = body.push_gate(false, [2, 5], 0, 0);
    let _k1 = body.push_gate(false, [k0 << 1, 4], 0, 0);
    body.set_state(k0, State::Dead);
    let e = body.commit().err().unwrap();
    assert_eq!(e.code(), BIT0101);
    assert!(e.message.contains("local node 5"), "{}", e.message);
    assert_eq!(ir.node_count(), before.node_count());
    assert_eq!(ir.fanins(NodeId::new(4)), before.fanins(NodeId::new(4)));
}

#[test]
fn rows_follow_creation_order_after_a_renumbering() {
    let (mut ir, m, _) = small();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        body.push_gate(false, [2, 5], 0, 7);
        body.push_gate(false, [3, 4], 0, 8);
        // the local ids of the two gates made swap; the rows do not
        body.permute(&[0, 1, 2, 3, 4, 6, 5], 7);
        assert_eq!(body.row_of(5), None);
        assert_eq!(body.row_of(2), Some(2), "an open row keeps its row");
        let (_, done) = body.commit().unwrap();
        assert_eq!((done.made, done.discarded), (2, 0));
    }
    assert_eq!(
        [5, 6].map(|r| *ir.nodes.origin.get(r)),
        [7, 8],
        "row 5 is the gate made first"
    );
    assert_eq!(
        ir.fanins(NodeId::new(5)),
        [Lit::from_raw(2), Lit::from_raw(5)]
    );
}

#[test]
fn a_gate_dropped_by_a_renumbering_gets_no_row_and_a_dropped_row_dies() {
    let (mut ir, m, _) = small();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        body.push_gate(false, [2, 5], 0, 0);
        // local 3 (row 3) and local 5 (the gate made) are dropped
        body.permute(&[0, 1, 2, u32::MAX, 3, u32::MAX], 4);
        let (_, done) = body.commit().unwrap();
        assert_eq!(
            (done.killed, done.made, done.discarded),
            (1, 0, 1),
            "{done:?}"
        );
    }
    assert!(!ir.is_alive(NodeId::new(3)));
    assert_eq!(ir.node_count(), 5);
}

#[test]
fn the_identity_of_an_open_is_runs_when_the_rows_are_close_and_one_entry_each_when_not() {
    use crate::ir::IdentKind;
    let (mut ir, m, _) = small();
    {
        let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        assert_eq!(body.ident_kind(), IdentKind::Runs(1));
        assert_eq!(body.footprint().glob.used, 8, "one run of 8 bytes");
    }
    // rows of the module split by a row of another module: one run for each stretch
    let (ir2, m2) = {
        let mut ir = BitIr::new();
        let other = ir.add_module("other");
        let m = ir.add_module("m");
        let mut lits = Vec::new();
        for i in 0..10 {
            lits.push(ir.add_input(m, "a", i).unwrap());
        }
        ir.add_input(other, "z", 0).unwrap();
        for i in 10..20 {
            lits.push(ir.add_input(m, "a", i).unwrap());
        }
        let g = ir.and(m, lits[0], lits[19], None).unwrap();
        ir.add_output(m, "o", 0, g).unwrap();
        (ir, m)
    };
    let mut ir2 = ir2;
    let (mut body, _) = BitBody::open(&mut ir2, m2, &Serial).unwrap();
    assert_eq!(body.ident_kind(), IdentKind::Runs(2));
    let first = body.row_of(15);
    // a renumbering writes the map out: one entry for each local id
    let n = body.id_bound();
    let ident: Vec<u32> = (0..n).collect();
    body.permute(&ident, n);
    assert_eq!(body.ident_kind(), IdentKind::Dense);
    assert_eq!(body.row_of(15), first);
    assert_eq!(first, Some(16), "the row after the row of the other module");
    assert_eq!(body.footprint().glob.used, u64::from(n) * 4);
}

#[test]
fn the_open_reserves_room_for_the_gates_a_pass_makes() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let f = body.footprint();
    assert!(f.ops.slack() >= 256, "{:?}", f.ops);
    assert!(f.fan_lists.slack() >= 256 * 40, "{:?}", f.fan_lists);
    let cap = f.ops.cap;
    for _ in 0..200 {
        body.push_gate(false, [2, 5], 0, 0);
    }
    assert_eq!(
        body.footprint().ops.cap,
        cap,
        "no growth inside the reserve"
    );
    body.reserve_gates(10_000);
    assert!(body.footprint().ops.cap >= (5 + 200 + 10_000) * 8);
}

#[test]
fn a_buffer_left_at_commit_is_refused() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.set_state(3, State::Float { buf: true });
    let e = body.commit().err().unwrap();
    assert_eq!(e.code(), BIT0101);
    assert!(e.message.contains("local node 3"), "{}", e.message);
}

#[test]
fn the_roles_of_a_region_follow_a_replacement_at_commit() {
    let (mut ir, m, [_a, b, g, _]) = small();
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), g), (Role::Cout, b)]);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // g (local 3) is replaced by the complement of a (local 1), then a by b (local 2): a chain
    body.note_replace(3, 3);
    body.note_replace(1, 4);
    assert_eq!(body.edits(), 2);
    let (_, done) = body.commit().unwrap();
    // two chains, one role on a replaced node: the role of g (a has none, Cout is on b)
    assert_eq!(done.moved, 1);
    let ports = ir.arith_ports(m, r);
    assert!(
        ports.contains(&(Role::Sum(0), Lit::new(b.node(), true))),
        "{ports:?}"
    );
    assert!(ports.contains(&(Role::Cout, b)), "{ports:?}");
}

#[test]
fn a_role_that_a_replacement_chain_carries_to_a_gate_that_was_deleted_is_dropped() {
    let (mut ir, m, [_, b, g, _]) = small();
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), g), (Role::Cout, b)]);
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // g is replaced by a gate made, which is then deleted in the session
        let k = body.push_gate(false, [2, 5], 0, 0);
        body.note_replace(3, k << 1);
        body.set_state(k, State::Dead);
        let (_, done) = body.commit().unwrap();
        assert_eq!((done.roles_dropped, done.moved, done.discarded), (1, 0, 1));
    }
    let ports = ir.arith_ports(m, r);
    assert_eq!(ports, vec![(Role::Cout, b)], "the role on g is gone");
    assert!(
        ports.iter().all(|(_, l)| ir.is_alive(l.node())),
        "no role literal on a dead row"
    );
    assert!(verify(&ir, &regions(4)).is_ok());
}

#[test]
fn a_role_follows_a_chain_through_a_gate_made_to_an_open_row_with_the_polarity() {
    let (mut ir, m, [a, _, g, _]) = small();
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), g)]);
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // g is replaced by the complement of a gate made, which is replaced by a
        let k = body.push_gate(false, [2, 5], 0, 0);
        body.note_replace(3, k << 1 | 1);
        body.note_replace(k, 2);
        body.set_state(k, State::Dead);
        let (_, done) = body.commit().unwrap();
        assert_eq!((done.roles_dropped, done.moved), (0, 1));
    }
    assert_eq!(
        ir.arith_ports(m, r),
        vec![(Role::Sum(0), Lit::from_raw(a.raw() ^ 1))]
    );
}

/// The ports of region 0 after the session `edit` ran on `small()` with the roles `roles`.
fn roles_after(
    roles: Vec<(Role, Lit)>,
    edit: impl FnOnce(&mut BitBody<&mut BitIr>),
) -> (Vec<(Role, Lit)>, Committed) {
    let (mut ir, m, _) = small();
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, roles);
    let done = {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        edit(&mut body);
        body.commit().unwrap().1
    };
    (ir.arith_ports(m, r).to_vec(), done)
}

#[test]
fn a_role_on_a_self_flipped_xor_resolves_to_the_complement() {
    let (_, _, [_, _, _, x]) = small();
    // x is local 4: the XOR is replaced by its own complement (a flip)
    let (ports, done) = roles_after(vec![(Role::Sum(0), x)], |b| b.note_replace(4, 9));
    assert_eq!(ports, vec![(Role::Sum(0), x.not())]);
    assert_eq!((done.moved, done.roles_dropped), (1, 0));
}

#[test]
fn flips_compose_by_parity() {
    let (_, _, [_, _, _, x]) = small();
    let (two, done) = roles_after(vec![(Role::Sum(0), x)], |b| {
        b.note_replace(4, 9);
        b.note_replace(4, 9);
    });
    assert_eq!(two, vec![(Role::Sum(0), x)], "two flips are none");
    assert_eq!(done.moved, 0);
    let (three, done) = roles_after(vec![(Role::Sum(0), x)], |b| {
        for _ in 0..3 {
            b.note_replace(4, 9);
        }
    });
    assert_eq!(three, vec![(Role::Sum(0), x.not())]);
    assert_eq!(done.moved, 1);
}

#[test]
fn a_chain_replace_flip_replace_keeps_the_polarity_of_the_flip() {
    let (_, _, [a, b, g, _]) = small();
    // g -> a, a -> !a (a flip), a -> b: the role on g ends on !b
    let (ports, done) = roles_after(vec![(Role::Sum(0), g)], |body| {
        body.note_replace(3, 2);
        body.note_replace(1, 3);
        body.note_replace(1, 4);
    });
    assert_eq!(ports, vec![(Role::Sum(0), b.not())]);
    assert_eq!((done.moved, done.roles_dropped), (1, 0));
    // the role on a itself: a -> !a, a -> b is !b as well
    let (ports, _) = roles_after(vec![(Role::Sum(0), a)], |body| {
        body.note_replace(1, 3);
        body.note_replace(1, 4);
    });
    assert_eq!(ports, vec![(Role::Sum(0), b.not())]);
}

#[test]
fn a_repeated_old_moves_the_role_once_to_the_first_replacement() {
    let (_, _, [a, _, g, _]) = small();
    // g -> a, then g -> b: the role left g at the first entry, so it is on a
    let (ports, done) = roles_after(vec![(Role::Sum(0), g)], |body| {
        body.note_replace(3, 2);
        body.note_replace(3, 4);
    });
    assert_eq!(ports, vec![(Role::Sum(0), a)]);
    assert_eq!(done.moved, 1);
}

#[test]
fn a_chain_through_a_flip_to_a_dead_gate_made_drops_the_role_once() {
    let (_, _, [_, _, g, _]) = small();
    let (ports, done) = roles_after(vec![(Role::Sum(0), g)], |body| {
        let k = body.push_gate(false, [2, 5], 0, 0);
        body.note_replace(3, k << 1);
        body.note_replace(k, k << 1 | 1);
        body.set_state(k, State::Dead);
    });
    assert_eq!(ports, vec![]);
    assert_eq!((done.roles_dropped, done.moved), (1, 0));
}

#[test]
fn a_chain_through_a_flip_to_a_gate_made_that_lives_moves_with_the_polarity() {
    let (_, _, [_, _, g, _]) = small();
    let (ports, done) = roles_after(vec![(Role::Sum(0), g)], |body| {
        let k = body.push_gate(false, [2, 4], 0, 0);
        body.note_replace(3, k << 1);
        body.note_replace(k, k << 1 | 1);
    });
    assert_eq!(ports, vec![(Role::Sum(0), Lit::new(NodeId::new(5), true))]);
    assert_eq!((done.roles_dropped, done.moved), (0, 1));
}

#[test]
fn a_role_is_a_reference_that_moves_with_the_replacement() {
    let (_, _, [_, _, g, x]) = small();
    let (mut ir, m, _) = small();
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![(Role::Sum(0), g), (Role::Sum(1), g.not()), (Role::Cout, x)],
    );
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // g is local 3 and x local 4; one reference on each node for each role entry
    assert_eq!(body.pin_list(), [(3, 2), (4, 1)]);
    assert!(body.pinned(3) && body.pinned(4) && !body.pinned(1));
    // g is replaced by the complement of local 1: its references go there
    body.note_replace(3, 3);
    assert_eq!(body.pin_list(), [(1, 2), (4, 1)]);
    // a replacement onto a node that holds a reference adds the counts
    body.note_replace(1, 8);
    assert_eq!(body.pin_list(), [(4, 3)]);
    // a flip keeps the node
    body.note_replace(4, 9);
    assert_eq!(body.pin_list(), [(4, 3)]);
    // a renumbering moves the references and a dropped node loses them
    let new_of = vec![0, 1, 2, 4, 3];
    body.permute(&new_of, 5);
    assert_eq!(body.pin_list(), [(3, 3)]);
    body.permute(&[0, 1, 2, 3, u32::MAX], 4);
    assert_eq!(body.pin_list(), [(3, 3)]);
    assert!(body.pinned(3));
    body.permute(&[0, 1, 2, u32::MAX], 3);
    assert_eq!(body.pin_list(), []);
}

#[test]
fn footprint_counts_every_structure_of_the_session() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let f = body.footprint();
    // 5 local ids: the constant, two inputs, an AND and an XOR
    // the rows are contiguous: one run of (local start, row start)
    assert_eq!(f.glob.used, 8);
    assert_eq!(f.leaves.used, 2 * 4);
    assert_eq!(
        f.fan_lists.used,
        5 * std::mem::size_of::<crate::fan::FanList>() as u64
    );
    // two gates in the table, 16 bytes an entry; the table has free slots
    assert_eq!(f.table.used, 2 * 16);
    assert!(f.table.cap > f.table.used);
    assert_eq!(f.fan_heap.used, 0, "no node has more than three readers");
    for (name, b) in f.parts() {
        assert!(b.cap >= b.used, "{name}: the allocation holds its elements");
    }
    // a node with a fourth reader moves its list to the heap
    for _ in 0..4 {
        body.reader_push(1, pack_slot(0));
    }
    assert_eq!(body.footprint().fan_heap.used, 6 * 4);
}

#[test]
fn commit_copies_only_the_chunks_that_hold_a_changed_value() {
    // three chunks of rows in one module
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut last = a;
    for _ in 0..150_000 {
        last = ir.xor(m, last, b, None).unwrap();
    }
    ir.add_output(m, "o", 0, last).unwrap();
    let since = ir.clone();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // row 70_000 is in chunk 1: a new operand; row 80_000 is set to the value it has
        let l = 70_001;
        let [x, y] = match body.view(l) {
            View::Xor(f) => f,
            v => panic!("{v:?}"),
        };
        body.set_fanins(l, [x, 6]);
        assert_ne!(y, 6);
        let l2 = 80_001;
        let View::Xor(f2) = body.view(l2) else {
            panic!()
        };
        body.set_fanins(l2, f2);
        // the output is set to the driver it has
        let d = body.driver(0);
        body.set_driver(0, d);
        body.commit().unwrap();
    }
    let cols = ir.column_bytes(Some(&since));
    let col = |n: &str| *cols.iter().find(|c| c.name == n).unwrap();
    let fanin = col("nodes.fanin");
    // one chunk of 65_536 rows of 8 bytes
    assert_eq!(fanin.copied, 65_536 * 8);
    assert!(fanin.bytes > fanin.copied);
    for n in [
        "nodes.kind",
        "nodes.alive",
        "nodes.dp_region",
        "nodes.origin",
        "ports.driver",
    ] {
        assert_eq!(col(n).copied, 0, "{n} is not written");
    }
}

#[test]
fn a_failed_commit_writes_nothing() {
    let (mut ir, m, _) = small();
    let before = ir.clone();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        body.set_fanins(3, [2, 5]);
        body.set_driver(0, 8);
        let n = body.push_gate(false, [2, 4], 0, 0);
        body.set_state(n, State::Float { buf: false });
        let e = body.commit().err().unwrap();
        assert_eq!(e.code(), BIT0101);
    }
    assert!(ir.column_bytes(Some(&before)).iter().all(|c| c.copied == 0));
    assert_eq!(ir.node_count(), before.node_count());
}

#[test]
fn slot_drivers_are_written_back_for_every_kind_of_slot() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let (_, q) = ir
        .dff(
            m,
            DffSpec {
                clk,
                d: g,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "r",
            None,
        )
        .unwrap();
    ir.add_output(m, "o", 0, q).unwrap();
    ir.add_output(m, "o", 1, g).unwrap();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // slots: the two ports, then the register (clock, enable, data ...)
        let n = body.num_slots();
        assert!(n >= 4, "{n}");
        // port 1 reads the complement of a, and the data of the register reads b
        body.set_driver(1, 5);
        let data = (0..n).find(|&s| body.driver(s) == 2 * 4).unwrap();
        body.set_driver(data, 7);
        body.commit().unwrap();
    }
    assert_eq!(ir.seq_info(SeqId::new(0)).data, b.not());
    let p1 = *ir.nodes_of(m).first().unwrap();
    let _ = p1;
    assert_eq!(*ir.ports.driver.get(ir.ports_of(m)[4].raw()), a.not().raw());
    assert!(verify(&ir, &regions(4)).is_ok());
}

#[test]
fn sentinels_decode_before_the_operands_are_compared() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // the constant, a leaf, an AND with the lower literal first, an XOR in reversed order
    assert_eq!(body.raw_ops(0), [u32::MAX - 1, 4]);
    assert_eq!(body.raw_ops(1), [u32::MAX - 1, 0]);
    assert_eq!(body.raw_ops(3), [2, 4]);
    assert_eq!(body.raw_ops(4), [6, 2]);
    assert_eq!(body.view(0), View::Const);
    assert_eq!(body.view(1), View::Leaf);
    assert_eq!(body.view(3), View::And([2, 4]));
    assert_eq!(body.view(4), View::Xor([2, 6]));
    for (st, raw) in [
        (State::Buf(5), [u32::MAX, 5]),
        (State::Buf(0), [u32::MAX, 0]),
        (State::Buf(u32::MAX - 2), [u32::MAX, u32::MAX - 2]),
        (State::Float { buf: false }, [u32::MAX - 1, 2]),
        (State::Float { buf: true }, [u32::MAX - 1, 3]),
        (State::Dead, [u32::MAX - 1, 1]),
    ] {
        body.set_state(3, st);
        assert_eq!(body.raw_ops(3), raw, "{st:?}");
        assert_eq!(body.view(3), View::State(st), "{st:?}");
    }
    // a node that reads a state is not confused with it: the first word of an AND is below the
    // sentinels, of an XOR too
    body.set_fanins(3, [4, 6]);
    assert_eq!(body.view(3), View::And([4, 6]));
    // a float that is made a gate again keeps its kind: this row is an AND, row 4 an XOR
    body.set_state(4, State::Float { buf: false });
    body.set_fanins(4, [2, 6]);
    assert_eq!(body.raw_ops(4), [6, 2]);
    body.set_state(3, State::Float { buf: false });
    body.set_fanins(3, [6, 4]);
    assert_eq!(body.raw_ops(3), [4, 6]);
}

/// Inputs `a`, `b`, a row `t1 = a & a`, `t2 = !a & !a`, `t3 = a ^ a` and `t4 = a ^ b` with a
/// complement set on an operand, each read by an output.
fn ties() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let t1 = ir.and(m, a, a, None).unwrap();
    let t2 = ir.and(m, a.not(), a.not(), None).unwrap();
    let t3 = ir.xor(m, a, a, None).unwrap();
    let t4 = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(t4.node(), 0, a.not()).unwrap();
    // a row that reads the tie
    let r = ir.and(m, t1, b, None).unwrap();
    for (k, l) in [t1, t2, t3, t4, r].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    ir.add_output(m, "c", 0, t3.not()).unwrap();
    // a raw-odd tie `a ^ !a` (local 8), read by an output
    let t5 = ir.xor(m, a, a, None).unwrap();
    ir.set_fanin(t5.node(), 1, a.not()).unwrap();
    ir.add_output(m, "d", 0, t5).unwrap();
    (ir, m)
}

#[test]
fn rows_with_equal_operands_are_reported_with_what_they_are_equal_to() {
    let (mut ir, m) = ties();
    let (body, opened) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // locals: a 1, b 2, t1 3, t2 4, t3 5, t4 6, r 7, t5 8
    assert_eq!(
        opened.ties,
        vec![(3, 2), (4, 3), (5, 0), (8, 0)],
        "x & x is x, !x & !x is !x, x ^ x and x ^ !x (raw parity odd) are the constant 0"
    );
    // not in the table
    assert_eq!(body.table_get(&Key::and(2, 2, 0)), None);
    assert_eq!(body.table_get(&Key::and(3, 3, 0)), None);
    assert_eq!(body.table_get(&Key::xor(2, 2, 0).0), None);
    // the equal operands are still the operands
    assert_eq!(body.view(3), View::And([2, 2]));
    assert_eq!(body.view(4), View::And([3, 3]));
    assert_eq!(body.view(5), View::Xor([2, 2]));
    assert_eq!(body.view(8), View::Xor([2, 2]));
}

#[test]
fn a_raw_odd_xor_tie_is_the_constant_zero_with_complemented_readers_and_is_written_plain() {
    let (mut ir, m) = ties();
    let (a, t5) = (
        Lit::new(NodeId::new(1), false),
        Lit::new(NodeId::new(8), false),
    );
    {
        let (body, opened) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // the session value of `a ^ a` is 0, whatever the parity of the row
        assert_eq!(opened.ties.last(), Some(&(8, 0)));
        // the output that read the row reads its complement
        assert_eq!(body.driver(6), 17);
        assert!(body.touched_rows().contains(&8));
        body.commit().unwrap();
    }
    assert_eq!(
        ir.fanins(t5.node()),
        [a, a],
        "the row is written as `a ^ a`"
    );
}

#[test]
fn an_xor_with_an_odd_number_of_complements_is_normalised_at_open() {
    let (mut ir, m) = ties();
    {
        let (body, opened) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // the operands are uncomplemented and the row is a gate of the table like any other
        assert_eq!(body.view(6), View::Xor([2, 4]));
        assert_eq!(body.raw_ops(6), [4, 2]);
        assert_eq!(body.table_get(&Key::xor(2, 4, 0).0), Some(6));
        assert_eq!(opened.duplicates.len(), 0);
        // the slot that reads it (the fourth output) reads the complement now
        assert_eq!(body.driver(3), 13);
        assert_eq!(body.journal(), vec![], "no role, no journal");
        assert_eq!(body.touched_rows(), vec![6, 8]);
        body.commit().unwrap();
    }
    // the row is in normal form and the output reads the complement of it
    let f = ir.fanins(NodeId::new(6));
    let (a, b) = (
        Lit::new(NodeId::new(1), false),
        Lit::new(NodeId::new(2), false),
    );
    assert_eq!(f, [a, b]);
}

/// Inputs `a`, `b`, `c`; `x1 = !a ^ b` (odd), `x2 = x1 ^ c` (even row over an odd operand, so odd
/// itself), `g = x2 & a`, `h = x1 & b`; outputs `o = !x2`, `p = x1`. Locals: a 1, b 2, c 3,
/// x1 4, x2 5, g 6, h 7.
fn odd_chain() -> (BitIr, BModuleId, [Lit; 4]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x1 = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(x1.node(), 0, a.not()).unwrap();
    let x2 = ir.xor(m, x1, c, None).unwrap();
    let g = ir.and(m, x2, a, None).unwrap();
    let h = ir.and(m, x1, b, None).unwrap();
    ir.add_output(m, "o", 0, x2.not()).unwrap();
    ir.add_output(m, "p", 0, x1).unwrap();
    ir.add_output(m, "g", 0, g).unwrap();
    ir.add_output(m, "h", 0, h).unwrap();
    (ir, m, [x1, x2, g, h])
}

/// What the open of the odd chain made, with the faults.
fn chain_state<P: Par>(par: &P, faults: OpenFaults) -> (OpenState, Vec<(u32, u32, bool)>) {
    let (mut ir, m, [x1, x2, _, _]) = odd_chain();
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![(Role::Sum(0), x1), (Role::Sum(1), x2)],
    );
    let (body, _) = BitBody::open_with(&mut ir, m, par, faults).unwrap();
    (body.open_state(), body.journal())
}

#[test]
fn an_odd_chain_has_uncomplemented_operands_complemented_readers_and_two_self_flips() {
    let (state, journal) = chain_state(&Serial, OpenFaults::default());
    // the XOR operands are uncomplemented
    assert_eq!(state.ops[4], [4, 2], "x1 = a ^ b");
    assert_eq!(state.ops[5], [8, 6], "x2 = x1 ^ c");
    // the AND readers read the complements: g = x2 & a, h = x1 & b (rows were [a, x2] and [b, x1])
    assert_eq!(state.ops[6], [2, 11], "g reads !x2");
    assert_eq!(state.ops[7], [4, 9], "h reads !x1");
    // the slots: !x2 became x2, x1 became !x1, g and h are even
    assert_eq!(state.drv, vec![10, 9, 12, 14]);
    assert_eq!(
        journal,
        vec![(4, 4, true), (5, 5, true)],
        "a self-flip for each odd XOR with a role"
    );
    for t in [1, 8, 16] {
        assert_eq!(
            chain_state(&Threads(t), OpenFaults::default()),
            (state.clone(), journal.clone()),
            "{t} threads"
        );
    }
}

#[test]
fn without_the_propagation_the_chain_is_wrong() {
    let want = chain_state(&Serial, OpenFaults::default());
    let got = chain_state(
        &Serial,
        OpenFaults {
            odd_no_propagate: true,
            ..OpenFaults::default()
        },
    );
    assert_ne!(got, want, "raw parity only: x2 is not seen as odd");
    assert_eq!(got.1, vec![(4, 4, true)]);
}

#[test]
fn the_commit_of_an_odd_chain_writes_normal_form_rows_and_complements_the_readers() {
    let (mut ir, m, [x1, x2, g, h]) = odd_chain();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.commit().unwrap();
    let (a, b, c) = (
        Lit::new(NodeId::new(1), false),
        Lit::new(NodeId::new(2), false),
        Lit::new(NodeId::new(3), false),
    );
    assert_eq!(
        ir.fanins(x1.node()),
        [a, b],
        "the odd row is in normal form"
    );
    assert_eq!(
        ir.fanins(x2.node()),
        [c, x1],
        "an even row over an odd operand is left as it is"
    );
    assert_eq!(ir.fanins(g.node()), [a, x2.not()]);
    assert_eq!(ir.fanins(h.node()), [b, x1.not()]);
    assert!(verify(&ir, &regions(4)).is_ok());
}

#[test]
fn an_odd_chain_has_the_same_open_over_many_blocks_at_any_thread_count() {
    // 40,000 XORs in a chain: the walk goes through three blocks of rows
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut x = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(x.node(), 0, a.not()).unwrap();
    let mut roles = Vec::new();
    for i in 0..40_000u32 {
        let c = ir.add_input(m, "c", i).unwrap();
        x = ir.xor(m, x, c, None).unwrap();
        if i % 1000 == 999 {
            let g = ir.and(m, x, a, None).unwrap();
            ir.add_output(m, "g", i, g).unwrap();
            roles.push((Role::Sum(i / 1000), x));
        }
    }
    ir.add_output(m, "o", 0, x).unwrap();
    // every 1,000th XOR holds a role: the journal has a self-flip for each of them
    ir.set_arith_ports(m, DpRegionId::new(0), roles);
    let want = open_summary(&ir, m, &Serial);
    assert_eq!(want.1.len(), 40, "a self-flip for each XOR with a role");
    for t in [1, 8, 16] {
        let got = open_summary(&ir, m, &Threads(t));
        assert_eq!(got, want, "{t} threads");
    }
}

/// The open state and the journal of the open of a copy of `ir`.
fn open_summary<P: Par>(ir: &BitIr, m: BModuleId, par: &P) -> (OpenState, Vec<(u32, u32, bool)>) {
    let mut copy = ir.clone();
    let (body, _) = BitBody::open(&mut copy, m, par).unwrap();
    (body.open_state(), body.journal())
}

/// `x = !a ^ b` (odd), `t = x & !x`: complementing both operands swaps them.
fn odd_and_its_complement() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(x.node(), 0, a.not()).unwrap();
    let t = ir.and(m, x, x.not(), None).unwrap();
    ir.add_output(m, "t", 0, t).unwrap();
    (ir, m)
}

#[test]
fn x_and_not_x_with_an_odd_x_stays_an_and_after_the_fix_up() {
    let (mut ir, m) = odd_and_its_complement();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // locals: a 1, b 2, x 3, t 4; the row was [x, !x] = [6, 7] and is [!x, x] = [7, 6] before the sort
    assert_eq!(body.view(4), View::And([6, 7]));
    body.commit().unwrap();
    assert_eq!(ir.node_kind(NodeId::new(4)), NodeKind::And);
    assert!(verify(&ir, &regions(4)).is_ok());
}

#[test]
fn without_the_new_sort_x_and_not_x_reads_as_an_xor() {
    let (mut ir, m) = odd_and_its_complement();
    let (body, _) = BitBody::open_with(
        &mut ir,
        m,
        &Serial,
        OpenFaults {
            no_resort: true,
            ..OpenFaults::default()
        },
    )
    .unwrap();
    assert!(matches!(body.view(4), View::Xor(_)), "{:?}", body.view(4));
}

#[test]
fn xors_that_read_each_other_in_a_loop_are_bit0101() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x1 = ir.xor(m, a, c, None).unwrap();
    let x2 = ir.xor(m, x1, c, None).unwrap();
    // x1 reads x2 (complemented, so a row has a raw parity and the walk runs)
    ir.set_fanin(x1.node(), 0, x2.not()).unwrap();
    ir.add_output(m, "o", 0, x2).unwrap();
    let err = BitBody::open(&mut ir, m, &Serial).err().unwrap();
    assert_eq!(err.code(), BIT0101, "{err:?}");
    // the message names a row of the IR (x1 is row 3, x2 row 4), not a local id
    let text = err.message.clone();
    assert!(
        text.contains("loop through row 3") || text.contains("loop through row 4"),
        "{text}"
    );
}

#[test]
fn an_odd_xor_with_no_role_leaves_no_journal() {
    let (mut ir, m, _) = odd_chain();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    assert_eq!(body.journal(), vec![]);
}

#[test]
fn a_role_on_an_odd_xor_resolves_to_the_complement_after_commit() {
    let (mut ir, m, [x1, x2, _, _]) = odd_chain();
    let r = DpRegionId::new(0);
    ir.set_arith_ports(
        m,
        r,
        vec![
            (Role::Sum(0), x1),
            (Role::Sum(1), x2.not()),
            (Role::Cout, x2),
        ],
    );
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let (_, done) = body.commit().unwrap();
    assert_eq!((done.moved, done.roles_dropped), (3, 0));
    let ports = ir.arith_ports(m, r).to_vec();
    assert!(ports.contains(&(Role::Sum(0), x1.not())), "{ports:?}");
    assert!(ports.contains(&(Role::Sum(1), x2)), "{ports:?}");
    assert!(ports.contains(&(Role::Cout, x2.not())), "{ports:?}");
}

#[test]
fn an_odd_xor_is_a_duplicate_of_the_plain_one_with_its_readers_complemented() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x1 = ir.xor(m, a, b, None).unwrap();
    let x2 = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(x2.node(), 0, a.not()).unwrap();
    ir.set_fanin(x2.node(), 1, b.not()).unwrap();
    let x3 = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(x3.node(), 1, b.not()).unwrap();
    let _ = x1;
    let (_, opened) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // x3 is the complement of x1: the open complements its readers, so it is the same gate in
    // the session and a duplicate of it
    assert_eq!(opened.duplicates, vec![(4, 3), (5, 3)]);
}

#[test]
#[should_panic(expected = "distinct")]
fn set_fanins_refuses_equal_operands() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.set_fanins(3, [2, 2]);
}

#[test]
#[should_panic(expected = "distinct")]
fn push_gate_refuses_equal_operands() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.push_gate(false, [2, 2], 0, 0);
}

#[test]
#[should_panic(expected = "uncomplemented")]
fn an_xor_refuses_a_complemented_operand() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.push_gate(true, [2, 5], 0, 0);
}

/// The new numbering that reverses the gates (local 3 and up) and keeps the rest.
fn reverse_gates(body: &BitBody<&mut BitIr>) -> (Vec<u32>, u32) {
    let n = body.id_bound();
    let first = 1 + body.leaves().len() as u32;
    let new_of = (0..n)
        .map(|l| if l < first { l } else { first + (n - 1 - l) })
        .collect();
    (new_of, n)
}

#[test]
fn reversed_xor_rows_list_their_readers_in_view_order() {
    let (ir0, m) = many_xor(300);
    let mut ir = ir0;
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let (new_of, n) = reverse_gates(&body);
    body.permute(&new_of, n);
    // after the reversal the lower local operand of an XOR is the later row
    let mut seen_swap = false;
    let mut want: Vec<Vec<u32>> = vec![Vec::new(); n as usize];
    for l in 1..n {
        match body.view(l) {
            View::And([a, b]) => {
                assert!(a < b);
                want[(a >> 1) as usize].push(pack_gate(l));
                want[(b >> 1) as usize].push(pack_gate(l));
            }
            View::Xor([a, b]) => {
                assert!(a < b && (a | b) & 1 == 0);
                let [hi, lo] = body.raw_ops(l);
                assert_eq!([lo, hi], [a, b], "stored reversed");
                seen_swap = true;
                want[(a >> 1) as usize].push(pack_gate(l));
                want[(b >> 1) as usize].push(pack_gate(l));
            }
            _ => {}
        }
    }
    assert!(seen_swap);
    for s in 0..body.num_slots() {
        want[(body.driver(s) >> 1) as usize].push(pack_slot(s));
    }
    // the lists a rebuild makes are the oracle (the lists that permute carries keep their old
    // order)
    body.rebuild_fanouts().unwrap();
    for l in 0..n {
        assert_eq!(body.readers(l), &want[l as usize][..], "rebuilt {l}");
    }
    // and the open on a serial and a parallel map agree
    let a = BitBody::open(Box::new(ir.clone()), m, &Serial).unwrap().0;
    let b = BitBody::open(Box::new(ir.clone()), m, &Threads(8))
        .unwrap()
        .0;
    for l in 0..a.id_bound() {
        assert_eq!(a.readers(l), b.readers(l));
    }
}

/// `n` gates, half of them XOR, over a few inputs, read by outputs.
fn many_xor(n: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut pool: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut s = 99u64;
    let mut pick = |k: usize| {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 33) as usize % k
    };
    for i in 0..n {
        let (a, b) = (pool[pick(pool.len())], pool[pick(pool.len())]);
        if a.node() == b.node() {
            continue;
        }
        let l = if i % 2 == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, Lit::from_raw(b.raw() ^ 1), None).unwrap()
        };
        pool.push(l);
    }
    for (k, l) in pool.iter().rev().take(20).enumerate() {
        ir.add_output(m, "o", k as u32, *l).unwrap();
    }
    (ir, m)
}

#[test]
fn write_back_stores_the_operands_in_literal_order_after_a_reversing_permute() {
    let (mut ir, m) = many_xor(300);
    let before = ir.clone();
    let touched: Vec<u32>;
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let (new_of, n) = reverse_gates(&body);
        body.permute(&new_of, n);
        // set every gate again to the operands it has: nothing changes, nothing is written
        let mut v = Vec::new();
        for l in 1..n {
            match body.view(l) {
                View::And(f) | View::Xor(f) => {
                    body.set_fanins(l, [f[1], f[0]]);
                    v.push(l);
                }
                _ => {}
            }
        }
        touched = v;
        body.commit().unwrap();
    }
    assert!(touched.len() > 100);
    assert!(
        ir.column_bytes(Some(&before)).iter().all(|c| c.copied == 0),
        "the same operands write nothing"
    );
    assert!(verify(&ir, &regions(4)).is_ok());
    // now change one XOR row to read the two first gates after the reversal: they are the last
    // two rows, so their local order is the reverse of their row order
    let x = ir
        .nodes_of(m)
        .into_iter()
        .find(|&n| ir.node_kind(n) == NodeKind::Xor)
        .unwrap();
    let want;
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let (new_of, n) = reverse_gates(&body);
        body.permute(&new_of, n);
        let l = (1..n).find(|&l| body.row_of(l) == Some(x.raw())).unwrap();
        let first = 1 + body.leaves().len() as u32;
        let (r0, r1) = (body.row_of(first).unwrap(), body.row_of(first + 1).unwrap());
        assert!(r0 > r1, "reversed");
        want = [
            Lit::new(NodeId::new(r1), false),
            Lit::new(NodeId::new(r0), false),
        ];
        body.set_fanins(l, [first << 1, (first + 1) << 1]);
        body.commit().unwrap();
    }
    let f = ir.fanins(x);
    assert!(f[0] < f[1], "{f:?} are in literal order");
    assert_eq!(f, want);
}

#[test]
fn a_changed_kind_is_refused_at_commit() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // row 3 is an AND: write it as an XOR (reversed operands)
    body.set_raw_ops(3, [4, 2]);
    let e = body.commit().err().unwrap();
    assert_eq!(e.code(), BIT0101);
    assert!(e.message.contains("keeps its kind"), "{}", e.message);
    // an edited row that reads a dead node is refused too
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.set_state(3, State::Dead);
    body.set_fanins(4, [2, 6]);
    let e = body.commit().err().unwrap();
    assert!(e.message.contains("dead or not a gate"), "{}", e.message);
}

#[test]
fn a_gate_made_past_the_node_limit_sets_a_flag_and_commit_gives_bit0002() {
    let (mut ir, m, _) = small();
    ir.set_max_nodes_for_test(7);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    assert_eq!(body.id_bound(), 5);
    assert_ne!(body.push_gate(false, [2, 4], 0, 0), 0);
    assert_ne!(body.push_gate(false, [2, 5], 0, 0), 0);
    assert!(!body.is_full());
    // the local count is at the limit: no panic, nothing is made
    assert_eq!(body.push_gate(false, [2, 7], 0, 0), 0);
    assert!(body.is_full());
    assert_eq!(body.id_bound(), 7);
    assert_eq!(body.commit().err().unwrap().code(), BIT0002);
    // rows that fit the session but not the IR are refused by the room check
    let (mut ir, m, _) = small();
    ir.set_max_nodes_for_test(6);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.push_gate(false, [2, 4], 0, 0);
    body.push_gate(false, [2, 5], 0, 0);
    assert_eq!(body.commit().err().unwrap().code(), BIT0002);
}

#[test]
fn tags_are_a_flag_until_a_gate_has_a_region() {
    let (mut ir, m, _) = small();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        assert_eq!(body.footprint().tags.used, 0);
        assert!((0..5).all(|l| body.tag(l) == 0));
        // a gate made in a region makes the array
        let n = body.push_gate(false, [2, 5], 3, 0);
        assert_eq!(body.footprint().tags.used, 6 * 4);
        assert_eq!((body.tag(3), body.tag(n)), (0, 3));
        body.commit().unwrap();
    }
    assert_eq!(*ir.nodes.dp_region.get(5), Some(DpRegionId::new(2)));
    // the open reads the tags of the rows
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    assert_eq!((body.tag(3), body.tag(5)), (0, 3));
    assert_eq!(body.footprint().tags.used, 6 * 4);
    // a renumbering carries them
    let new_of = vec![0, 1, 2, 5, 4, 3];
    body.permute(&new_of, 6);
    assert_eq!((body.tag(5), body.tag(3)), (0, 3));
    // and the table keys hold the tag
    assert_eq!(body.table_get(&Key::and(2, 5, 3)), Some(3));
}

#[test]
fn the_roles_of_a_region_follow_a_replacement_at_commit_with_made_rows() {
    let (mut ir, m, [_, b, g, _]) = small();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), g)]);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let n = body.push_gate(false, [2, 4], 0, 0);
    body.note_replace(3, n << 1);
    body.commit().unwrap();
    assert_eq!(
        ir.arith_ports(m, DpRegionId::new(0)),
        vec![(Role::Sum(0), Lit::new(NodeId::new(5), false))]
    );
    let _ = b;
}

// ---- scratch sessions: no log of the edits, no commit ----

#[test]
fn a_scratch_session_refuses_commit_and_writes_nothing() {
    let (mut ir, m, _) = small();
    let before = ir.clone();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        body.set_scratch();
        assert!(body.is_scratch());
        let n = body.push_gate(false, [2, 4], 0, 0);
        body.set_driver(0, n << 1);
        let e = body.commit().unwrap_err();
        assert_eq!(e.code().as_str(), "BIT0008", "{e:?}");
    }
    // nothing was written: the IR is the one before the session
    assert_eq!(ir.node_count(), before.node_count());
    assert_eq!(ir.changed_units(&before), Vec::<u32>::new());
}

#[test]
fn a_scratch_session_refuses_a_batch() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::<_, Counts>::open_counts(&mut ir, m, &Serial).unwrap();
    body.set_scratch();
    let e = body.apply(&Serial, &Batch::default()).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0008", "{e:?}");
}

#[test]
fn a_scratch_session_keeps_the_edits_but_not_their_log() {
    // the same edits on a normal and a scratch session: the same network, and the log (the rows
    // set, the nodes that died, the journal) is empty on the scratch one
    let run = |scratch: bool| {
        let (mut ir, m, _) = small();
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        if scratch {
            body.set_scratch();
        }
        let n = body.push_gate(false, [2, 4], 0, 0);
        body.set_fanins(4, [2, 4]);
        body.set_driver(0, n << 1);
        body.set_state(n, State::Dead);
        body.permute(&[0, 1, 2, 3, 4, u32::MAX], 5);
        let net = (
            body.id_bound(),
            body.view(4),
            body.driver(0),
            body.leaves().to_vec(),
        );
        let f = body.footprint();
        (net, f.edits.used, f.journal.used)
    };
    let (normal, normal_edits, normal_journal) = run(false);
    let (scratch, scratch_edits, scratch_journal) = run(true);
    assert_eq!(normal, scratch);
    assert!(normal_edits > 0 && normal_journal > 0);
    assert_eq!((scratch_edits, scratch_journal), (0, 0));
}

#[test]
fn a_scratch_session_of_and_rows_frees_the_ir_it_owns() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, g).unwrap();
    let (mut body, _) = BitBody::open(Box::new(ir), m, &Serial).unwrap();
    // a session that is not scratch keeps its IR
    assert!(!body.release_rows());
    body.set_scratch();
    let before = (body.view(3), body.origin(3));
    assert!(body.ir().node_count() > BitIr::new().node_count());
    assert!(body.release_rows());
    assert_eq!(body.ir().node_count(), BitIr::new().node_count());
    // what the session reads of the rows is what the IR said
    assert_eq!((body.view(3), body.origin(3)), before);
    // once only
    assert!(!body.release_rows());
}

#[test]
fn a_scratch_session_with_an_xor_row_keeps_its_ir() {
    let (ir, m, _) = small();
    let (mut body, _) = BitBody::open(Box::new(ir), m, &Serial).unwrap();
    body.set_scratch();
    assert!(!body.release_rows());
    assert!(body.ir().node_count() > BitIr::new().node_count());
}

#[test]
fn reader_retain_keeps_the_order_of_the_entries_it_keeps_in_short_and_long_lists() {
    let (mut ir, m, _) = small();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let l = (1..body.id_bound())
        .find(|&l| body.readers(l).len() >= 2)
        .unwrap();
    let before: Vec<u32> = body.readers(l).to_vec();
    body.reader_retain(l, |e| e != before[0]);
    assert_eq!(body.readers(l), &before[1..]);
    // a long list (on the heap) loses the odd entries and keeps the order of the others
    for k in 0..20 {
        body.reader_push(l, pack_gate(100 + k));
    }
    let all: Vec<u32> = body.readers(l).to_vec();
    body.reader_retain(l, |e| (e >> 1) % 2 == 0);
    let want: Vec<u32> = all.into_iter().filter(|e| (e >> 1) % 2 == 0).collect();
    assert_eq!(body.readers(l), want.as_slice());
    body.reader_retain(l, |_| false);
    assert_eq!(body.readers(l), &[] as &[u32]);
}

/// A renumbering that drops some gates and moves the others down (no node moves up), for seed
/// `seed`: the numbering that takes the in-place path of `permute`. With `gaps` a kept gate keeps
/// its id and the bound stays, so the slots of the dropped gates stay below the bound unused.
fn compacting_numbering(n: u32, first: u32, seed: u64, gaps: bool) -> (Vec<u32>, u32) {
    let mut s = seed;
    let mut next = first;
    let new_of = (0..n)
        .map(|l| {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            if l < first {
                l
            } else if (s >> 33).is_multiple_of(4) {
                u32::MAX
            } else if gaps {
                l
            } else {
                next += 1;
                next - 1
            }
        })
        .collect();
    (new_of, if gaps { n } else { next })
}

#[test]
fn the_in_place_permute_equals_the_copying_one() {
    for seed in 0..12u64 {
        let (ir0, m) = many_xor(300);
        let mut a = ir0.clone();
        let mut b = ir0;
        let (mut ba, _) = BitBody::open(&mut a, m, &Serial).unwrap();
        let (mut bb, _) = BitBody::open(&mut b, m, &Serial).unwrap();
        // gates made in the session exercise the identities of the gates made
        for body in [&mut ba, &mut bb] {
            for k in 0..20u32 {
                // nonzero tags make the tag column dense
                body.push_gate(k % 3 == 0, [2 + 2 * (k % 5), 12 + 2 * (k / 5)], k % 2, 0);
            }
        }
        assert_eq!(ba.open_state().tags, bb.open_state().tags);
        assert!(ba.open_state().tags.iter().any(|&t| t != 0), "dense tags");
        let first = 1 + ba.leaves().len() as u32;
        let before = IN_PLACE_PERMUTES.with(std::cell::Cell::get);
        // the first renumbering (with gaps below the bound) runs on the runs of the open, the second
        // (compacting, so the arrays shrink) on a dense identity
        let mut bound = ba.id_bound();
        for round in 0..2u64 {
            let (new_of, next) = compacting_numbering(bound, first, seed * 2 + round, round == 0);
            ba.permute(&new_of, next);
            bb.permute_copying(&new_of, next);
            bound = next;
            assert_eq!(
                ba.open_state(),
                bb.open_state(),
                "seed {seed} round {round}"
            );
            assert_eq!(ba.id_bound(), bound);
        }
        // a gate made after the renumbering lands in the same place in both
        for body in [&mut ba, &mut bb] {
            body.push_gate(false, [2, 4], 1, 0);
        }
        assert_eq!(ba.open_state(), bb.open_state(), "seed {seed} after a push");
        let taken = IN_PLACE_PERMUTES.with(std::cell::Cell::get) - before;
        assert_eq!(taken, 2, "both renumberings of seed {seed} run in place");
    }
}

#[test]
fn two_reversals_restore_the_session_through_the_copying_path() {
    let (mut ir, m) = many_xor(100);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let (new_of, n) = reverse_gates(&body);
    body.permute(&new_of, n);
    let (new_of, n) = reverse_gates(&body);
    // reversing twice is the identity on the operands and the readers
    let before = body.open_state();
    body.permute(&new_of, n);
    body.permute(&new_of, n);
    assert_eq!(body.open_state(), before);
}
