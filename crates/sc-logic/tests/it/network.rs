//! The literal and the traits of the logic network: one encoding with the constant 0, the same
//! contract on [`IncAig`] and [`Xag`], and the edits of [`IncAig`].

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use sc_logic::inc::IncAig;
use sc_logic::{AigOps, AigPackage, Edit, Storage};
use sc_logic::{Build, Fanouts, Hashed, Kind, LocalLit, Network, OutSlot, Reader, Xag, from_aig};

fn input(i: u32) -> LocalLit {
    LocalLit::new(1 + i, false)
}

/// Three inputs and `g = x & y` with an output on it, made through the traits only.
fn small<N: Build>(n: &mut N) -> LocalLit {
    let g = n.make_and(input(0), input(1));
    n.add_out(g);
    g
}

fn contract<N: Build>(mut n: N, bound_after_gate: u32) {
    assert_eq!(n.n_inputs(), 3);
    assert_eq!(n.id_bound(), 4);
    let (x, y, z) = (input(0), input(1), input(2));
    let g = small(&mut n);
    // the output of an IncAig is an object with an id, the output of an Xag is not
    let bound = n.id_bound();
    assert_eq!(bound, bound_after_gate);
    // a hit: the same gate again is the same node, with the operands in either order
    assert_eq!(n.make_and(y, x), g);
    assert_eq!(n.id_bound(), bound);
    assert_eq!(n.hash_get(Kind::And, [x, y], 0), Some(g));
    assert_eq!(n.hash_get(Kind::And, [y, x], 0), Some(g));
    // a miss: another pair, another polarity, another kind
    assert_eq!(n.hash_get(Kind::And, [x, z], 0), None);
    assert_eq!(n.hash_get(Kind::And, [x.not(), y], 0), None);
    assert_eq!(n.hash_get(Kind::Xor, [x, y], 0), None);
    // a pair that folds is not a gate
    assert_eq!(n.hash_get(Kind::And, [x, x], 0), None);
    assert_eq!(n.hash_get(Kind::And, [x, LocalLit::TRUE], 0), None);
    // the gate and what is not one
    let gate = n.gate_of(g.node()).unwrap();
    assert_eq!(gate.kind, Kind::And);
    let mut f = gate.fanins.map(LocalLit::raw);
    f.sort_unstable();
    assert_eq!(f, [x.raw(), y.raw()]);
    assert!(n.gate_of(0).is_none() && n.gate_of(x.node()).is_none());
    // the outputs
    assert_eq!(n.n_outputs(), 1);
    assert_eq!(n.out_lit(0), g);
    // the constant 0 is node 0: the folds with it
    assert_eq!(n.make_and(LocalLit::TRUE, z), z);
    assert_eq!(n.make_and(z, LocalLit::TRUE), z);
    assert_eq!(n.make_and(LocalLit::FALSE, z), LocalLit::FALSE);
    assert_eq!(n.make_and(z, z.not()), LocalLit::FALSE);
    n.add_out(LocalLit::TRUE);
    assert_eq!(n.out_lit(1), LocalLit::TRUE);
    n.add_out(LocalLit::FALSE);
    assert_eq!(n.out_lit(2), LocalLit::FALSE);
}

#[test]
fn the_contract_holds_on_the_xag() {
    contract(Xag::new(3), 5);
}

#[test]
fn the_contract_holds_on_incaig() {
    contract(IncAig::new(3), 6);
}

#[test]
fn the_constant_of_incaig_is_zero() {
    let a = IncAig::new(2);
    assert!(!a.phase_real(LocalLit::FALSE));
    assert!(a.phase_real(LocalLit::TRUE));
    assert!(!a.phase_real(input(0)));
    assert!(a.phase_real(input(0).not()));
    // an AND with the constant: 0 kills it, 1 is the identity
    let (x, y) = (input(0), input(1));
    assert_eq!(a.and_lookup(LocalLit::FALSE, x), Some(LocalLit::FALSE));
    assert_eq!(a.and_lookup(x, LocalLit::FALSE), Some(LocalLit::FALSE));
    assert_eq!(a.and_lookup(LocalLit::TRUE, x), Some(x));
    assert_eq!(a.and_lookup(y.not(), LocalLit::TRUE), Some(y.not()));
    assert_eq!(a.and_lookup(x, x.not()), Some(LocalLit::FALSE));
    assert_eq!(a.obj(0), sc_logic::Obj::Const);
}

#[test]
fn the_phase_of_a_gate_is_its_value_with_all_inputs_zero() {
    let mut a = IncAig::new(2);
    let (x, y) = (input(0), input(1));
    let g = a.and(x, y);
    let h = a.and(x.not(), y.not());
    assert!(!a.phase_real(g));
    assert!(a.phase_real(h));
    assert!(!a.phase_real(h.not()));
}

#[test]
fn a_network_read_from_aiger_keeps_its_constant_outputs() {
    // one AND, an output driven by the constant 1 and one by the constant 0
    let aag = "aag 3 2 0 3 1\n2\n4\n6\n1\n0\n6 2 4\n";
    let aig = sc_aiger::read(aag.as_bytes(), "t.aag").unwrap();
    let x = from_aig(&aig).unwrap();
    assert_eq!(
        x.outputs(),
        &[LocalLit::new(3, false), LocalLit::TRUE, LocalLit::FALSE]
    );
    let a = sc_logic::rwr::to_inc(&x).unwrap();
    assert_eq!(a.output(1), LocalLit::TRUE);
    assert_eq!(a.output(2), LocalLit::FALSE);
}

/// `x`, `y`, `z`, `g1 = x & y`, `g2 = g1 & z`, outputs on `g2` and on `g1`.
fn chain() -> (IncAig, [LocalLit; 3], LocalLit, LocalLit) {
    let mut a = IncAig::new(3);
    let g1 = a.make_and(input(0), input(1));
    let g2 = a.make_and(g1, input(2));
    a.add_out(g2);
    a.add_out(g1);
    (a, [input(0), input(1), input(2)], g1, g2)
}

#[test]
fn readers_come_in_the_order_they_were_added() {
    let (a, [x, y, z], g1, g2) = chain();
    let out_of = |n: LocalLit| -> Vec<Reader> { a.readers(n.node()).collect() };
    assert_eq!(out_of(x), [Reader::Gate(g1.node())]);
    assert_eq!(out_of(y), [Reader::Gate(g1.node())]);
    assert_eq!(out_of(z), [Reader::Gate(g2.node())]);
    let r = out_of(g1);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0], Reader::Gate(g2.node()));
    assert!(matches!(r[1], Reader::Out(OutSlot(_))));
    assert_eq!(a.fanout_count(g1.node()), 2);
    assert_eq!((a.level_of(g1.node()), a.level_of(g2.node())), (1, 2));
}

#[test]
fn replace_moves_the_readers_and_the_outputs_in_the_order_of_the_old_node() {
    let (mut a, [_x, y, z], g1, g2) = chain();
    let slot1 = match a.readers(g1.node()).nth(1) {
        Some(Reader::Out(s)) => s,
        other => panic!("{other:?}"),
    };
    a.replace(g1.node(), y, true);
    // g1 is gone with its edges; g2 reads y and z now, in place
    assert!(a.gate_of(g1.node()).is_none());
    let mut f = a.gate_of(g2.node()).unwrap().fanins.map(LocalLit::raw);
    f.sort_unstable();
    assert_eq!(f, [y.raw(), z.raw()]);
    // y is read by g2 first (a gate of the cascade), then by the output that read g1
    assert_eq!(
        a.readers(y.node()).collect::<Vec<_>>(),
        [Reader::Gate(g2.node()), Reader::Out(slot1)]
    );
    assert_eq!(a.out_lit(1), y);
    assert_eq!(a.out_lit(0), g2);
    assert_eq!(a.level_of(g2.node()), 1);
    // the table follows: the new pair is found, the old one is not
    assert_eq!(a.hash_get(Kind::And, [y, z], 0), Some(g2));
    assert_eq!(a.hash_get(Kind::And, [input(0), y], 0), None);
}

#[test]
fn replace_by_a_complement_and_by_the_constant_keeps_the_polarity() {
    let (mut a, [x, _y, z], g1, g2) = chain();
    a.replace(g1.node(), x.not(), false);
    assert_eq!(a.out_lit(1), x.not());
    assert_eq!(
        a.gate_of(g2.node()).unwrap().fanins.map(LocalLit::node),
        [x.node(), z.node()]
    );
    let (mut a, [_x, _y, z], g1, g2) = chain();
    a.replace(g1.node(), LocalLit::TRUE, false);
    // g2 = 1 & z is z: it is replaced in turn, both outputs follow
    assert_eq!(a.out_lit(1), LocalLit::TRUE);
    assert_eq!(a.out_lit(0), z);
    assert!(a.gate_of(g2.node()).is_none());
    assert_eq!(a.num_ands(), 0);
}

#[test]
fn remove_deletes_the_cone_that_only_the_node_read() {
    let mut a = IncAig::new(3);
    let g1 = a.make_and(input(0), input(1));
    let g2 = a.make_and(g1, input(2));
    a.delete_node(g2.node());
    assert!(a.gate_of(g2.node()).is_none() && a.gate_of(g1.node()).is_none());
    assert_eq!(a.hash_get(Kind::And, [input(0), input(1)], 0), None);
    assert_eq!(a.fanout_count(input(0).node()), 0);
}

#[test]
fn the_mffc_stops_at_shared_nodes_and_labels_the_cone() {
    let (mut a, [x, y, z], g1, g2) = chain();
    // g1 has an output of its own: the cone of g2 is g2 alone
    a.next_trav();
    assert_eq!(a.mffc_label(g2.node(), &[g1.node(), z.node()]), 1);
    assert!(a.is_trav_current(g2.node()) && !a.is_trav_current(g1.node()));
    a.next_trav();
    assert_eq!(a.mffc_label(g2.node(), &[x.node(), y.node(), z.node()]), 1);
    assert!(!a.is_trav_current(g1.node()));
    // without the output of g1 it is g1 and g2
    let mut b = IncAig::new(3);
    let h1 = b.make_and(input(0), input(1));
    let h2 = b.make_and(h1, input(2));
    b.add_out(h2);
    b.next_trav();
    assert_eq!(
        b.mffc_label(
            h2.node(),
            &[input(0).node(), input(1).node(), input(2).node()]
        ),
        2
    );
    assert!(b.is_trav_current(h1.node()) && b.is_trav_current(h2.node()));
}

#[test]
fn the_aig_package_keeps_the_id_of_the_replaced_node() {
    let mut a = IncAig::new(3);
    let (x, y, z) = (input(0), input(1), input(2));
    let g = a.make_and(x, y);
    let h = a.make_and(g, z);
    a.add_out(h);
    // g is replaced by x: h reads x and z, and g is gone
    a.aig_replace(g.node(), x, false);
    let mut f = a.gate_of(h.node()).unwrap().fanins.map(LocalLit::raw);
    f.sort_unstable();
    assert_eq!(f, [x.raw(), z.raw()]);
    assert_eq!(a.real_rec(x), x);
    assert_eq!(a.aig_cleanup(), 0);
    assert_eq!(a.out_lit(0), h);
    // a node nothing reads is cleaned up with its cone
    let k = a.make_and(y, z);
    let m = a.make_and(k, x);
    assert_eq!(a.aig_cleanup(), 2);
    assert!(a.gate_of(k.node()).is_none() && a.gate_of(m.node()).is_none());
    assert_eq!(a.aig_mffc_label(h.node(), &[x.node(), z.node()]), 1);
}

#[test]
fn a_contradiction_through_a_gate_becomes_the_constant_zero_in_dc2() {
    // (x & y) & !x is 0 but not folded on creation
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let g = x.and(a, b);
    let h = x.and(g, a.not());
    x.add_output(h);
    x.add_output(h.not());
    let y = sc_logic::dar::dc2(&x, sc_logic::dar::Dc2Params::default()).unwrap();
    assert_eq!(y.outputs(), &[LocalLit::FALSE, LocalLit::TRUE]);
    assert_eq!(y.num_gates(), 0);
}

#[test]
fn a_supergate_that_contradicts_itself_becomes_the_constant_zero_in_dc2() {
    // (a & b1..b12) & (!a & c1..c12): the 4-leaf cuts of rewrite and the 12 leaves of refactor
    // never hold both copies of a; balance collects all the literals and they cancel
    let mut x = Xag::new(25);
    let a = x.input(0);
    let mut left = a;
    let mut right = a.not();
    for i in 1..=12 {
        left = x.and(left, x.input(i));
        right = x.and(right, x.input(12 + i));
    }
    let h = x.and(left, right);
    x.add_output(h);
    let y = sc_logic::dar::dc2(&x, sc_logic::dar::Dc2Params::default()).unwrap();
    assert_eq!(y.outputs(), &[LocalLit::FALSE]);
    assert_eq!(y.num_gates(), 0);
}

#[test]
fn balance_of_an_incaig_keeps_the_constant_outputs() {
    let mut a = IncAig::new(2);
    let g = a.make_and(input(0), input(1));
    a.add_out(LocalLit::TRUE);
    a.add_out(LocalLit::FALSE);
    a.add_out(g.not());
    let b = sc_logic::balance::balance_net(&a, sc_logic::BalanceParams::default()).unwrap();
    assert_eq!(b.n_outputs(), 3);
    assert_eq!(b.out_lit(0), LocalLit::TRUE);
    assert_eq!(b.out_lit(1), LocalLit::FALSE);
    assert_eq!(b.num_ands(), 1);
    assert!(b.out_lit(2).is_compl());
}

#[test]
fn an_xor_is_found_with_the_polarity_it_has_for_the_operands_asked() {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let g = x.xor(a, b);
    assert_eq!(x.hash_get(Kind::Xor, [a, b], 0), Some(g));
    assert_eq!(x.hash_get(Kind::Xor, [b, a], 0), Some(g));
    assert_eq!(x.hash_get(Kind::Xor, [a.not(), b], 0), Some(g.not()));
    assert_eq!(x.hash_get(Kind::Xor, [a.not(), b.not()], 0), Some(g));
    assert_eq!(x.hash_get(Kind::And, [a, b], 0), None);
}

/// A second storage: plain vectors and an ordered map. It has nothing of `IncAig`'s layout, so
/// the algorithms that run on it are the generic ones.
#[derive(Default)]
struct Plain {
    n_inputs: u32,
    objs: Vec<sc_logic::Obj>,
    fan: Vec<Vec<u32>>,
    table: std::collections::BTreeMap<(u32, u32), u32>,
    outs: Vec<u32>,
    aux: sc_logic::Aux,
}

impl Storage for Plain {
    fn aux(&self) -> &sc_logic::Aux {
        &self.aux
    }
    fn aux_mut(&mut self) -> &mut sc_logic::Aux {
        &mut self.aux
    }
    fn empty(n_inputs: u32) -> Plain {
        let mut p = Plain {
            n_inputs,
            ..Plain::default()
        };
        p.alloc(sc_logic::Obj::Const, 0);
        for _ in 0..n_inputs {
            p.alloc(sc_logic::Obj::Input, 0);
        }
        p
    }
    fn inputs(&self) -> u32 {
        self.n_inputs
    }
    fn num_ids(&self) -> u32 {
        u32::try_from(self.objs.len()).unwrap()
    }
    fn obj(&self, id: u32) -> sc_logic::Obj {
        self.objs
            .get(id as usize)
            .copied()
            .unwrap_or(sc_logic::Obj::Dead)
    }
    fn set_obj(&mut self, id: u32, o: sc_logic::Obj) {
        self.objs[id as usize] = o;
    }
    fn push_obj(&mut self, o: sc_logic::Obj) -> u32 {
        self.objs.push(o);
        self.fan.push(Vec::new());
        u32::try_from(self.objs.len()).unwrap() - 1
    }
    fn fanouts(&self, id: u32) -> &[u32] {
        &self.fan[id as usize]
    }
    fn fanout_push(&mut self, of: u32, who: u32) {
        self.fan[of as usize].push(who);
    }
    fn fanout_remove(&mut self, of: u32, who: u32) {
        let l = &mut self.fan[of as usize];
        if let Some(p) = l.iter().position(|&e| e == who) {
            l.remove(p);
        }
    }
    fn table_get(&self, a: LocalLit, b: LocalLit) -> Option<u32> {
        self.table.get(&(a.raw(), b.raw())).copied()
    }
    fn table_insert(&mut self, a: LocalLit, b: LocalLit, id: u32) {
        self.table.insert((a.raw(), b.raw()), id);
    }
    fn table_remove(&mut self, a: LocalLit, b: LocalLit) {
        self.table.remove(&(a.raw(), b.raw()));
    }
    fn output_ids(&self) -> &[u32] {
        &self.outs
    }
    fn output_push(&mut self, id: u32) {
        self.outs.push(id);
    }
}

/// Everything an algorithm can leave behind that a port could read.
fn observe<S: Storage>(a: &S) -> Vec<String> {
    (0..a.num_ids())
        .map(|i| {
            format!(
                "{i}: {:?} fan {:?} lvl {}",
                a.obj(i),
                a.fanouts(i),
                a.level(i)
            )
        })
        .collect()
}

/// `g1 = x & y`, `g2 = g1 & z`, `g3 = x & z`, outputs on `g2` and `g3`; then `y` is replaced by
/// `z` (`g1` merges into `g3`, `g2` follows), a node is deleted and the ids are renumbered.
fn scenario<S: Storage>() -> Vec<String> {
    let mut a = S::empty(3);
    let g1 = a.and(input(0), input(1));
    let g2 = a.and(g1, input(2));
    let g3 = a.and(input(0), input(2));
    a.push_output(g2);
    a.push_output(g3.not());
    a.start_reverse_levels();
    a.replace(input(1).node(), input(2), true);
    let mut seen = observe(&a);
    seen.push(format!("unhashed {:?}", a.take_unhashed()));
    seen.push(format!("req {}", a.required_level(g3.node())));
    seen.extend(observe(&a.reassign_ids()));
    seen
}

#[test]
fn a_second_storage_gives_the_same_cascade_levels_and_renumbering() {
    let a = scenario::<IncAig>();
    let b = scenario::<Plain>();
    assert_eq!(a, b);
    // the merge happened: g1 is gone and g2 reads g3 and z
    assert!(a.contains(&"4: Dead fan [] lvl 1".to_string()), "{a:#?}");
    assert!(a.contains(&"5: And([LocalLit(6), LocalLit(12)]) fan [7] lvl 2".to_string()));
    assert!(a.contains(&"unhashed [5, 4]".to_string()));
}

#[test]
fn the_mffc_stops_at_the_boundary_and_forgets_it_after() {
    let mut a = IncAig::new(3);
    let g1 = a.make_and(input(0), input(1));
    let g2 = a.make_and(g1, input(2));
    a.add_out(g2);
    a.next_trav();
    assert_eq!(a.mffc_label(g2.node(), &[g1.node()]), 1);
    assert!(a.is_trav_current(g2.node()) && !a.is_trav_current(g1.node()));
    // the boundary leaves no trace: the whole cone is counted next
    a.next_trav();
    assert_eq!(a.mffc_label(g2.node(), &[]), 2);
    assert!(a.is_trav_current(g1.node()));
}
