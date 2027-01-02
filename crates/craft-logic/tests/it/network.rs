//! The literal and the traits of the logic network: one encoding with the constant 0, the same
//! contract on [`IncAig`] and on the Bit IR session, and the edits of [`IncAig`].

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_logic::algo::aigmffc::AigMffc;
use craft_logic::inc::IncAig;
use craft_logic::prelude::*;
use craft_logic::window::MffcScratch;
use craft_logic::{Aux, Kind, LocalLit, Obj, OutSlot, Prov, Reader, Readers, Special, from_aig};

fn input(i: u32) -> LocalLit {
    LocalLit::new(1 + i, false)
}

/// Three inputs and `g = x & y` with an output on it, made through the traits only.
fn small<N: Build>(n: &mut N) -> LocalLit {
    let g = n.and(input(0), input(1));
    n.push_output(g);
    g
}

fn contract<N: Build>(mut n: N, bound_after_gate: u32) {
    assert_eq!(n.num_inputs(), 3);
    assert_eq!(n.num_ids(), 4);
    let (x, y, z) = (input(0), input(1), input(2));
    let g = small(&mut n);
    // outputs are slots, not ids: the gate is the only new id
    let bound = n.num_ids();
    assert_eq!(bound, bound_after_gate);
    // a hit: the same gate again is the same node, with the operands in either order
    assert_eq!(n.and(y, x), g);
    assert_eq!(n.num_ids(), bound);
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
    assert_eq!(n.num_outputs(), 1);
    assert_eq!(n.output(0), g);
    // the constant 0 is node 0: the folds with it
    assert_eq!(n.and(LocalLit::TRUE, z), z);
    assert_eq!(n.and(z, LocalLit::TRUE), z);
    assert_eq!(n.and(LocalLit::FALSE, z), LocalLit::FALSE);
    assert_eq!(n.and(z, z.not()), LocalLit::FALSE);
    n.push_output(LocalLit::TRUE);
    assert_eq!(n.output(1), LocalLit::TRUE);
    n.push_output(LocalLit::FALSE);
    assert_eq!(n.output(2), LocalLit::FALSE);
}

#[test]
fn the_contract_holds_on_the_bit_ir_session() {
    contract(super::build::Mod::new(3).net(), 5);
}

#[test]
fn the_contract_holds_on_incaig() {
    contract(IncAig::new(3), 5);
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
    assert_eq!(a.obj(0), craft_logic::Obj::Const);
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
    let aig = craft_aiger::read(aag.as_bytes(), "t.aag").unwrap();
    let x = from_aig(&aig).unwrap();
    assert_eq!(
        x.outputs(),
        vec![LocalLit::new(3, false), LocalLit::TRUE, LocalLit::FALSE]
    );
    assert_eq!(x.output(1), LocalLit::TRUE);
    assert_eq!(x.output(2), LocalLit::FALSE);
}

/// `x`, `y`, `z`, `g1 = x & y`, `g2 = g1 & z`, outputs on `g2` and on `g1`.
fn chain() -> (IncAig, [LocalLit; 3], LocalLit, LocalLit) {
    let mut a = IncAig::new(3);
    let g1 = a.and(input(0), input(1));
    let g2 = a.and(g1, input(2));
    a.push_output(g2);
    a.push_output(g1);
    (a, [input(0), input(1), input(2)], g1, g2)
}

#[test]
fn readers_come_in_the_order_they_were_added() {
    let (a, [x, y, z], g1, g2) = chain();
    let out_of = |n: LocalLit| -> Vec<Reader> { a.fanouts(n.node()).to_vec() };
    assert_eq!(out_of(x), [Reader::Gate(g1.node())]);
    assert_eq!(out_of(y), [Reader::Gate(g1.node())]);
    assert_eq!(out_of(z), [Reader::Gate(g2.node())]);
    let r = out_of(g1);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0], Reader::Gate(g2.node()));
    assert!(matches!(r[1], Reader::Out(OutSlot(_))));
    assert_eq!(a.num_fanouts(g1.node()), 2);
    assert_eq!((a.level(g1.node()), a.level(g2.node())), (1, 2));
}

#[test]
fn replace_moves_the_readers_and_the_outputs_in_the_order_of_the_old_node() {
    let (mut a, [_x, y, z], g1, g2) = chain();
    let slot1 = match a.fanouts(g1.node()).get(1) {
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
        a.fanouts(y.node()).to_vec(),
        [Reader::Gate(g2.node()), Reader::Out(slot1)]
    );
    assert_eq!(a.output(1), y);
    assert_eq!(a.output(0), g2);
    assert_eq!(a.level(g2.node()), 1);
    // the table follows: the new pair is found, the old one is not
    assert_eq!(a.hash_get(Kind::And, [y, z], 0), Some(g2));
    assert_eq!(a.hash_get(Kind::And, [input(0), y], 0), None);
}

#[test]
fn replace_by_a_complement_and_by_the_constant_keeps_the_polarity() {
    let (mut a, [x, _y, z], g1, g2) = chain();
    a.replace(g1.node(), x.not(), false);
    assert_eq!(a.output(1), x.not());
    assert_eq!(
        a.gate_of(g2.node()).unwrap().fanins.map(LocalLit::node),
        [x.node(), z.node()]
    );
    let (mut a, [_x, _y, z], g1, g2) = chain();
    a.replace(g1.node(), LocalLit::TRUE, false);
    // g2 = 1 & z is z: it is replaced in turn, both outputs follow
    assert_eq!(a.output(1), LocalLit::TRUE);
    assert_eq!(a.output(0), z);
    assert!(a.gate_of(g2.node()).is_none());
    assert_eq!(a.num_ands(), 0);
}

#[test]
fn remove_deletes_the_cone_that_only_the_node_read() {
    let mut a = IncAig::new(3);
    let g1 = a.and(input(0), input(1));
    let g2 = a.and(g1, input(2));
    a.delete_node(g2.node());
    assert!(a.gate_of(g2.node()).is_none() && a.gate_of(g1.node()).is_none());
    assert_eq!(a.hash_get(Kind::And, [input(0), input(1)], 0), None);
    assert_eq!(a.num_fanouts(input(0).node()), 0);
}

#[test]
fn the_mffc_stops_at_shared_nodes_and_labels_the_cone() {
    let (a, [x, y, z], g1, g2) = chain();
    let mut m = MffcScratch::new();
    // g1 has an output of its own: the cone of g2 is g2 alone
    assert_eq!(m.label(&a, g2.node(), &[g1.node(), z.node()]), 1);
    assert!(m.contains(g2.node()) && !m.contains(g1.node()));
    assert_eq!(m.label(&a, g2.node(), &[x.node(), y.node(), z.node()]), 1);
    assert!(!m.contains(g1.node()));
    // without the output of g1 it is g1 and g2
    let mut b = IncAig::new(3);
    let h1 = b.and(input(0), input(1));
    let h2 = b.and(h1, input(2));
    b.push_output(h2);
    let mut m = MffcScratch::new();
    assert_eq!(
        m.label(
            &b,
            h2.node(),
            &[input(0).node(), input(1).node(), input(2).node()]
        ),
        2
    );
    assert!(m.contains(h1.node()) && m.contains(h2.node()));
}

#[test]
fn the_aig_package_keeps_the_id_of_the_replaced_node() {
    let mut a = IncAig::new(3);
    let (x, y, z) = (input(0), input(1), input(2));
    let g = a.and(x, y);
    let h = a.and(g, z);
    a.push_output(h);
    // g is replaced by x: h reads x and z, and g is gone
    a.aig_replace(g.node(), x, false);
    let mut f = a.gate_of(h.node()).unwrap().fanins.map(LocalLit::raw);
    f.sort_unstable();
    assert_eq!(f, [x.raw(), z.raw()]);
    assert_eq!(a.real_rec(x), x);
    assert_eq!(a.aig_cleanup(), 0);
    assert_eq!(a.output(0), h);
    // a node nothing reads is cleaned up with its cone
    let k = a.and(y, z);
    let m = a.and(k, x);
    assert_eq!(a.aig_cleanup(), 2);
    assert!(a.gate_of(k.node()).is_none() && a.gate_of(m.node()).is_none());
    assert_eq!(AigMffc::new().label(&a, h.node(), &[x.node(), z.node()]), 1);
}

#[test]
fn a_contradiction_through_a_gate_becomes_the_constant_zero_in_dc2() {
    // (x & y) & !x is 0 but not folded on creation
    let mut x = IncAig::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let g = x.and(a, b);
    let h = x.and(g, a.not());
    x.add_output(h);
    x.add_output(h.not());
    let y = craft_logic::parity::dc2_via_inc(&x, craft_logic::dar::Dc2Params::default());
    assert_eq!(y.outputs(), &[LocalLit::FALSE, LocalLit::TRUE]);
    assert_eq!(y.num_gates(), 0);
}

#[test]
fn a_supergate_that_contradicts_itself_becomes_the_constant_zero_in_dc2() {
    // (a & b1..b12) & (!a & c1..c12): the 4-leaf cuts of rewrite and the 12 leaves of refactor
    // never hold both copies of a; balance collects all the literals and they cancel
    let mut x = IncAig::new(25);
    let a = x.input(0);
    let mut left = a;
    let mut right = a.not();
    for i in 1..=12 {
        left = x.and(left, x.input(i));
        right = x.and(right, x.input(12 + i));
    }
    let h = x.and(left, right);
    x.add_output(h);
    let y = craft_logic::parity::dc2_via_inc(&x, craft_logic::dar::Dc2Params::default());
    assert_eq!(y.outputs(), &[LocalLit::FALSE]);
    assert_eq!(y.num_gates(), 0);
}

#[test]
fn balance_of_an_incaig_keeps_the_constant_outputs() {
    let mut a = IncAig::new(2);
    let g = a.and(input(0), input(1));
    a.push_output(LocalLit::TRUE);
    a.push_output(LocalLit::FALSE);
    a.push_output(g.not());
    let b = craft_logic::balance::balance_net(&a, craft_logic::BalanceParams::default());
    assert_eq!(b.num_outputs(), 3);
    assert_eq!(b.output(0), LocalLit::TRUE);
    assert_eq!(b.output(1), LocalLit::FALSE);
    assert_eq!(b.num_ands(), 1);
    assert!(b.output(2).is_compl());
}

#[test]
fn an_xor_is_found_with_the_polarity_it_has_for_the_operands_asked() {
    let mut m = super::build::Mod::new(2);
    let (a, b) = (m.input(0), m.input(1));
    let g = m.xor(a, b);
    m.add_output(g);
    let x = m.net();
    assert_eq!(x.hash_get(Kind::Xor, [a, b], 0), Some(g));
    assert_eq!(x.hash_get(Kind::Xor, [b, a], 0), Some(g));
    assert_eq!(x.hash_get(Kind::Xor, [a.not(), b], 0), Some(g.not()));
    assert_eq!(x.hash_get(Kind::Xor, [a.not(), b.not()], 0), Some(g));
    assert_eq!(x.hash_get(Kind::And, [a, b], 0), None);
}

/// A second storage with a layout of its own: plain vectors, a map for the table, and the inputs
/// in reverse order (input `i` is node `n - i`), so nothing in the algorithms may assume that
/// the inputs are nodes `1..=n`. It makes AND gates in tag 0 only.
struct Plain {
    n_inputs: u32,
    inputs: Vec<u32>,
    objs: Vec<Obj>,
    fan: Vec<Vec<u32>>,
    table: std::collections::BTreeMap<(u32, u32), u32>,
    outs: Vec<LocalLit>,
    aux: Aux,
}

impl Plain {
    fn new(n_inputs: u32) -> Plain {
        let mut p = Plain {
            n_inputs,
            inputs: (0..n_inputs).map(|i| n_inputs - i).collect(),
            objs: Vec::new(),
            fan: Vec::new(),
            table: std::collections::BTreeMap::new(),
            outs: Vec::new(),
            aux: Aux::new(),
        };
        p.node(Obj::Const);
        for _ in 0..n_inputs {
            p.node(Obj::Input);
        }
        p
    }

    fn node(&mut self, o: Obj) -> u32 {
        self.objs.push(o);
        self.fan.push(Vec::new());
        self.aux.push();
        u32::try_from(self.objs.len()).unwrap() - 1
    }
}

impl Network for Plain {
    fn num_inputs(&self) -> u32 {
        self.n_inputs
    }
    fn num_ids(&self) -> u32 {
        u32::try_from(self.objs.len()).unwrap()
    }
    fn gate_of(&self, node: u32) -> Option<craft_logic::Gate> {
        match self.obj(node) {
            Obj::And(fanins) => Some(craft_logic::Gate {
                kind: Kind::And,
                fanins,
                tag: 0,
            }),
            _ => None,
        }
    }
    fn num_outputs(&self) -> u32 {
        u32::try_from(self.outs.len()).unwrap()
    }
    fn output(&self, k: u32) -> LocalLit {
        self.outs[k as usize]
    }
}

impl Fanouts for Plain {
    fn fanouts(&self, node: u32) -> Readers<'_> {
        Readers::new(&self.fan[node as usize])
    }
    fn level(&self, node: u32) -> u32 {
        self.aux.level(node)
    }
}

impl Hashed for Plain {
    fn hash_lookup(&self, key: &craft_logic::StrashKey) -> Option<LocalLit> {
        let [a, b] = key.fanins();
        self.table
            .get(&(a.raw(), b.raw()))
            .map(|&n| LocalLit::new(n, false))
    }
}

impl Storage for Plain {
    fn aux(&self) -> &Aux {
        &self.aux
    }
    fn aux_mut(&mut self) -> &mut Aux {
        &mut self.aux
    }
    fn input_node(&self, i: u32) -> u32 {
        self.inputs[i as usize]
    }
    fn obj(&self, id: u32) -> Obj {
        self.objs.get(id as usize).copied().unwrap_or(Obj::Dead)
    }
    fn prov(&self, _id: u32) -> Prov {
        Prov::default()
    }
    fn push_gate(&mut self, kind: Kind, fanins: [LocalLit; 2], prov: Prov) -> u32 {
        assert!(kind == Kind::And && prov == Prov::default());
        self.node(Obj::And(fanins))
    }
    fn set_gate(&mut self, id: u32, fanins: [LocalLit; 2]) {
        self.objs[id as usize] = Obj::And(fanins);
    }
    fn set_state(&mut self, id: u32, state: Special) {
        self.objs[id as usize] = match state {
            Special::Buf(l) => Obj::Buf(l),
            Special::Float { buf } => Obj::Float { buf },
            Special::Dead => Obj::Dead,
        };
    }
    fn fanout_push(&mut self, of: u32, reader: Reader) {
        self.fan[of as usize].push(reader.pack());
    }
    fn fanout_remove(&mut self, of: u32, reader: Reader) {
        let l = &mut self.fan[of as usize];
        if let Some(p) = l.iter().position(|&e| e == reader.pack()) {
            l.remove(p);
        }
    }
    fn hash_insert(&mut self, key: &craft_logic::StrashKey, id: u32) {
        let [a, b] = key.fanins();
        self.table.insert((a.raw(), b.raw()), id);
    }
    fn hash_remove(&mut self, key: &craft_logic::StrashKey) {
        let [a, b] = key.fanins();
        self.table.remove(&(a.raw(), b.raw()));
    }
    fn push_slot(&mut self, driver: LocalLit) -> OutSlot {
        self.outs.push(driver);
        OutSlot(u32::try_from(self.outs.len()).unwrap() - 1)
    }
    fn set_driver(&mut self, slot: OutSlot, driver: LocalLit) {
        self.outs[slot.0 as usize] = driver;
    }
    fn permute(&mut self, new_of: &[u32], bound: u32) {
        let conv = |l: LocalLit| LocalLit::new(new_of[l.node() as usize], l.is_compl());
        let old = std::mem::take(&mut self.objs);
        let mut old_fan = std::mem::take(&mut self.fan);
        self.objs = vec![Obj::Dead; bound as usize];
        self.fan = vec![Vec::new(); bound as usize];
        for (o, &n) in new_of.iter().enumerate() {
            if n == u32::MAX {
                continue;
            }
            self.objs[n as usize] = match old[o] {
                Obj::And([a, b]) => {
                    let (p, q) = (conv(a), conv(b));
                    Obj::And(if p.node() > q.node() { [q, p] } else { [p, q] })
                }
                Obj::Buf(l) => Obj::Buf(conv(l)),
                other => other,
            };
            for p in std::mem::take(&mut old_fan[o]) {
                match Reader::unpack(p) {
                    Reader::Gate(g) if new_of[g as usize] != u32::MAX => {
                        self.fan[n as usize].push(Reader::Gate(new_of[g as usize]).pack());
                    }
                    Reader::Gate(_) => {}
                    Reader::Out(_) => self.fan[n as usize].push(p),
                }
            }
        }
        for d in &mut self.outs {
            *d = conv(*d);
        }
        for i in &mut self.inputs {
            *i = new_of[*i as usize];
        }
        self.table.clear();
        for (id, o) in self.objs.iter().enumerate() {
            if let Obj::And([a, b]) = o {
                self.table
                    .insert((a.raw(), b.raw()), u32::try_from(id).unwrap());
            }
        }
        self.aux.permute(new_of, bound);
        self.aux.set_topo(self.topological_in(0, bound));
    }
    fn hash_clear(&mut self) {
        self.table.clear();
    }
}

/// Everything an algorithm can leave behind that a port could read, per node.
pub(crate) fn observe<S: Storage>(a: &S) -> Vec<String> {
    (0..a.num_ids())
        .map(|i| {
            format!(
                "{i}: {:?} fan {:?} lvl {}",
                a.obj(i),
                a.fanouts(i).to_vec(),
                a.level(i)
            )
        })
        .collect()
}

/// `g1 = x & y`, `g2 = g1 & z`, `g3 = x & z`, outputs on `g2` and `!g3`; then `y` is replaced by
/// `z` (`g1` merges into `g3`, `g2` follows) and the ids are renumbered. The numbering of the
/// inputs differs between storages before the renumbering, so what is compared before it is what
/// does not name an input: the levels of the gates, the nodes that left the table, the required
/// level; after it every node is compared.
pub(crate) fn scenario<S: Storage>(mut a: S) -> Vec<String> {
    let (x, y, z) = (a.input(0), a.input(1), a.input(2));
    let g1 = a.and(x, y);
    let g2 = a.and(g1, z);
    let g3 = a.and(x, z);
    a.push_output(g2);
    a.push_output(g3.not());
    a.start_reverse_levels();
    a.replace(y.node(), z, true);
    let mut seen: Vec<String> = (4..a.num_ids())
        .map(|n| format!("{n}: {} readers {}", a.level(n), a.num_fanouts(n)))
        .collect();
    seen.push(format!("unhashed {:?}", a.take_unhashed()));
    seen.push(format!("req {}", a.required_level(g3.node())));
    a.renumber();
    seen.extend(observe(&a));
    // a rebuild in the order of a walk from the outputs gives the same gates on any layout of the
    // inputs: what is compared names no input
    a.aig_dup_dfs();
    seen.push(format!("dup ands {} ids {}", a.num_ands(), a.num_ids()));
    for n in 4..a.num_ids() {
        seen.push(format!(
            "dup {n}: lvl {} readers {}",
            a.level(n),
            a.num_fanouts(n)
        ));
    }
    seen.push(format!(
        "dup outs {} {} {:?}",
        a.output(0).node(),
        a.output(1).node(),
        (a.output(0).is_compl(), a.output(1).is_compl())
    ));
    seen
}

#[test]
fn a_second_storage_gives_the_same_cascade_levels_and_renumbering() {
    let a = scenario(IncAig::new(3));
    let b = scenario(Plain::new(3));
    assert_eq!(a, b);
    // the merge happened: g1 (node 4) is gone, g2 (5) reads g3 (6) and z
    assert!(a.contains(&"unhashed [5, 4]".to_string()), "{a:#?}");
    assert!(a.contains(&"4: 1 readers 0".to_string()), "{a:#?}");
    // after the renumbering the inputs are nodes 1 to 3 in both and the gates follow the walk
    // from the outputs: g2 reads g3 (now node 4) and z, in node order
    assert!(
        a.contains(
            &"4: And([LocalLit(2), LocalLit(6)]) fan [Out(OutSlot(1)), Gate(5)] lvl 1".to_string()
        ),
        "{a:#?}"
    );
    assert!(
        a.contains(&"5: And([LocalLit(6), LocalLit(8)]) fan [Out(OutSlot(0))] lvl 2".to_string()),
        "{a:#?}"
    );
}

#[test]
fn the_mffc_stops_at_the_boundary_and_forgets_it_after() {
    let mut a = IncAig::new(3);
    let g1 = a.and(input(0), input(1));
    let g2 = a.and(g1, input(2));
    a.push_output(g2);
    let mut m = MffcScratch::new();
    assert_eq!(m.label(&a, g2.node(), &[g1.node()]), 1);
    assert!(m.contains(g2.node()) && !m.contains(g1.node()));
    // the boundary leaves no trace: the whole cone is counted next
    assert_eq!(m.label(&a, g2.node(), &[]), 2);
    assert!(m.contains(g1.node()));
}

#[test]
fn outputs_are_not_ids_and_abc_counts_them_where_they_were_made() {
    let mut a = IncAig::new(2);
    let (x, y) = (a.input(0), a.input(1));
    let (s0, s1) = (AigOps::add_output(&mut a), AigOps::add_output(&mut a));
    assert_eq!((s0, s1), (OutSlot(0), OutSlot(1)));
    // slots take no id: the first gate is node 3, and ABC counts the two outputs before it
    let g1 = a.and(x, y);
    assert_eq!((g1.node(), a.num_ids()), (3, 4));
    assert_eq!((a.abc_id(2), a.abc_id(3)), (2, 5));
    a.set_output(s0, g1);
    // an output made after a gate sits after it in ABC's numbering
    let g2 = a.and(g1, x.not());
    a.push_output(g2);
    let g3 = a.and(g2, y);
    assert_eq!((g2.node(), g3.node()), (4, 5));
    assert_eq!((a.abc_id(4), a.abc_id(5)), (6, 8));
    assert_eq!(a.num_outputs(), 3);
    // `Abc_NtkReassignIds` puts the outputs right after the inputs
    a.set_output(s1, g3);
    a.renumber();
    assert_eq!((a.abc_id(2), a.abc_id(3)), (2, 6));
    // a storage that does not interleave has the id
    let p = Plain::new(2);
    assert_eq!((p.abc_id(2), p.abc_id(1)), (2, 1));
}

#[test]
fn a_reader_packs_into_one_u32_with_a_bit_for_the_slot() {
    for r in [
        Reader::Gate(0),
        Reader::Gate(5),
        Reader::Out(OutSlot(0)),
        Reader::Out(OutSlot(7)),
        Reader::Gate((1 << 31) - 1),
        Reader::Out(OutSlot((1 << 31) - 1)),
    ] {
        assert_eq!(Reader::unpack(r.pack()), r);
    }
    // a gate and a slot with the same number do not collide
    assert_ne!(Reader::Gate(3).pack(), Reader::Out(OutSlot(3)).pack());
    assert_eq!(Reader::Gate(3).pack(), 6);
    assert_eq!(Reader::Out(OutSlot(3)).pack(), 7);
}

#[test]
#[should_panic(expected = "31 bits")]
fn a_node_number_past_31_bits_is_refused_at_push() {
    let mut a = IncAig::new(1);
    a.fanout_push(0, Reader::Gate(1 << 31));
}
