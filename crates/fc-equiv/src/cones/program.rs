//! The step of the two designs as a list of gates, for the runs of the search for a difference
//! ([`super::hunt`]).
//!
//! The graph of a step has many variables that no unproved claim reads. A run takes thousands of steps, so
//! the gates that it reads are numbered without gaps, the registers and inputs first, and a gate soon after
//! its operands. One evaluation is one pass over the gates in their order.
//!
//! Memory: 12 bytes for each gate, and in the hands of the caller for each thread a value for each leaf and
//! for each gate that is still read at the same time.

use craft_model::step::Step;
use craft_model_aig::Lit;
use craft_model_aig::aig::Node;

use super::map::RegisterMap;
use super::points::Point;
use super::view::{Logic, get, next_of, reached};

/// The registers of both sides, by position.
#[derive(Clone)]
pub(super) struct State<V> {
    pub(super) imp: Vec<V>,
    pub(super) gold: Vec<V>,
    /// The level of each clock port with both edges. [`super::hunt`] has them; a step here gives none.
    pub(super) levels: Vec<V>,
}

/// What a step gives.
pub(super) struct Taken<V> {
    /// For each point of the search whether it is violated.
    pub(super) wrong: Vec<V>,
    pub(super) next: State<V>,
}

/// What a value that is no gate is, by position.
#[derive(Clone, Copy)]
enum Leaf {
    Gold(u32),
    Imp(u32),
    Input(u32),
    /// An undefined bit of gold.
    Undefined,
}

/// The gates of a step, with literals over the values: 0 is the constant, then the leaves and the gates.
pub(super) struct Program {
    leaves: Vec<Leaf>,
    gates: Vec<Gate>,
    /// The places of values: a place is taken again after the last gate that reads its value.
    places: usize,
    points: Vec<[Lit; 3]>,
    /// The next value of each flop of the netlist that something reads, with its position.
    imp: Vec<(u32, Lit)>,
    /// The next value of each gold register bit that something reads: its position, the value, where it is
    /// undefined, and what the netlist has there when the bit has an entry.
    gold: Vec<(u32, Lit, Lit, Option<Lit>)>,
    /// The register bits of both sides.
    bits: (usize, usize),
}

/// The two operands of a gate and the place of its value.
struct Gate(Lit, Lit, u32);

/// The positions plus one of the flops of the netlist and of the inputs, by variable.
pub(super) struct Places<'a> {
    pub(super) imp: &'a [u32],
    pub(super) input: &'a [u32],
}

impl Program {
    /// The program of the variables `live` with the claims `points`.
    pub(super) fn new(
        step: &Step,
        map: &RegisterMap,
        (live, points): (&[bool], &[Point]),
        at: &Places<'_>,
    ) -> Program {
        let mut to = vec![0u32; live.len()];
        let mut leaves = Vec::new();
        let is_gate = |v: u32| matches!(step.aig.node(v), Some(Node::And(..)));
        let vars = || (1..=step.aig.num_vars()).filter(|v| live[*v as usize]);
        let mut next = 0;
        for v in vars().filter(|v| !is_gate(*v)) {
            next += 1;
            to[v as usize] = next;
            leaves.push(if let Some(k) = map.bit(v) {
                Leaf::Gold(u32::try_from(k).unwrap_or(u32::MAX))
            } else if let Some(k) = at.imp[v as usize].checked_sub(1) {
                Leaf::Imp(k)
            } else if let Some(k) = at.input[v as usize].checked_sub(1) {
                Leaf::Input(k)
            } else {
                Leaf::Undefined
            });
        }
        let roots = || {
            let own = points.iter().flat_map(Point::lits);
            let flops = step.imp.iter().filter_map(|l| next_of(&step.aig, l.var()));
            let gold = { step.gold.iter() }.flat_map(|g| {
                let next = next_of(&step.aig, g.latch.var()).unwrap_or(Lit::FALSE);
                [next, g.any_undefined]
            });
            own.chain(gold).chain(flops)
        };
        let gates = depth_first(step, live, roots(), (&mut to, next));
        let first = leaves.len() + 1;
        let (gates, places) = assign(step, (&gates, first), &mut to, roots().map(Lit::var));
        let of = |l: Lit| Lit::new(to[l.var() as usize], l.is_negated());
        let points = points.iter().map(|p| p.lits().map(of)).collect();
        let is_live = |l: Lit| live[l.var() as usize];
        let imp = step.imp.iter().zip(0..).filter(|(l, _)| is_live(**l));
        let imp = imp.filter_map(|(l, k)| Some((k, of(next_of(&step.aig, l.var())?))));
        let gold = step.gold.iter().enumerate();
        let gold = gold.filter(|(_, g)| is_live(g.latch)).map(|(k, g)| {
            let own = Point::any(step, map, k).map(|p| of(p.imp));
            let at = u32::try_from(k).unwrap_or(u32::MAX);
            let next = next_of(&step.aig, g.latch.var()).unwrap_or(Lit::FALSE);
            (at, of(next), of(g.any_undefined), own)
        });
        Program {
            leaves,
            imp: imp.collect(),
            gold: gold.collect(),
            gates,
            places,
            points,
            bits: (step.imp.len(), step.gold.len()),
        }
    }

    /// The gates and leaves of one evaluation.
    pub(super) fn len(&self) -> usize {
        self.leaves.len() + self.gates.len()
    }

    /// One step from `state` with the inputs that `input` gives by position. `vals` is the memory of the
    /// values.
    pub(super) fn take<L: Logic>(
        &self,
        g: &mut L,
        vals: &mut Vec<L::V>,
        state: &State<L::V>,
        input: &mut dyn FnMut(&mut L, usize) -> L::V,
    ) -> Taken<L::V> {
        let zero = g.constant(false);
        vals.resize(self.places, zero.clone());
        vals[0] = zero.clone();
        for (l, x) in self.leaves.iter().zip(&mut vals[1..]) {
            *x = match l {
                Leaf::Gold(k) => state.gold[*k as usize].clone(),
                Leaf::Imp(k) => state.imp[*k as usize].clone(),
                Leaf::Input(k) => input(g, *k as usize),
                Leaf::Undefined => g.undefined(),
            };
        }
        for Gate(a, b, to) in &self.gates {
            let of = |l: &Lit| (&vals[l.var() as usize], l.is_negated());
            vals[*to as usize] = g.gate(of(a), of(b));
        }
        let wrong = self.points.iter().map(|p| {
            let [gold, undefined, imp] = p.map(|l| get(g, vals, l));
            // `gold ? !imp : imp`, where gold is defined.
            let not = g.not(&imp);
            let differ = g.mux(&gold, &not, &imp);
            let defined = g.not(&undefined);
            g.and(&defined, &differ)
        });
        let wrong = wrong.collect();
        let mut next = State {
            imp: vec![zero.clone(); self.bits.0],
            gold: vec![zero; self.bits.1],
            levels: Vec::new(),
        };
        for (k, n) in &self.imp {
            next.imp[*k as usize] = get(g, vals, *n);
        }
        for (k, n, undefined, imp) in &self.gold {
            let n = get(g, vals, *n);
            let undefined = get(g, vals, *undefined);
            // Without an entry nothing says what the netlist has there: gold keeps its own value.
            let imp = imp.map_or_else(|| n.clone(), |i| get(g, vals, i));
            next.gold[*k as usize] = g.where_undefined(&undefined, &imp, &n);
        }
        Taken { wrong, next }
    }
}

/// The logic that some literals read inside a step, for a few evaluations of the whole of it by the search for
/// the register map. It has the order and the places of a [`Program`].
pub(super) struct Part {
    /// The variables of the registers and inputs. Their values come after the constant.
    leaves: Vec<u32>,
    gates: Vec<Gate>,
    places: usize,
    roots: Vec<Lit>,
}

impl Part {
    pub(super) fn new(step: &Step, roots: impl Iterator<Item = Lit>) -> Part {
        let roots: Vec<Lit> = roots.collect();
        let live = reached(step, roots.iter().copied());
        let is_leaf = |v: &u32| {
            live[*v as usize] && *v != 0 && !matches!(step.aig.node(*v), Some(Node::And(..)))
        };
        let leaves: Vec<u32> = (1..=step.aig.num_vars()).filter(is_leaf).collect();
        let mut to = vec![0u32; live.len()];
        let mut next = 0;
        for v in &leaves {
            next += 1;
            to[*v as usize] = next;
        }
        let gates = depth_first(step, &live, roots.iter().copied(), (&mut to, next));
        let kept = roots.iter().map(|l| l.var());
        let (gates, places) = assign(step, (&gates, leaves.len() + 1), &mut to, kept);
        let of = |l: &Lit| Lit::new(to[l.var() as usize], l.is_negated());
        Part {
            roots: roots.iter().map(of).collect(),
            leaves,
            gates,
            places,
        }
    }

    /// The values of the literals that it was made for. `leaf` gives the value of the variable of a
    /// register or an input.
    pub(super) fn run<L: Logic>(
        &self,
        g: &mut L,
        leaf: &mut dyn FnMut(&mut L, u32) -> L::V,
    ) -> Vec<L::V> {
        let mut vals = vec![g.constant(false); self.places];
        for (v, x) in self.leaves.iter().zip(&mut vals[1..]) {
            *x = leaf(g, *v);
        }
        for Gate(a, b, to) in &self.gates {
            let of = |l: &Lit| (&vals[l.var() as usize], l.is_negated());
            vals[*to as usize] = g.gate(of(a), of(b));
        }
        self.roots.iter().map(|l| get(g, &vals, *l)).collect()
    }
}

/// The gates that `roots` read among the variables `live`, each after its operands. Depth first: a gate comes
/// soon after its operands, so most of them are still in the cache. Those with a number in `to` are left out,
/// and the others get the numbers after `next`.
fn depth_first(
    step: &Step,
    live: &[bool],
    roots: impl Iterator<Item = Lit>,
    (to, mut next): (&mut [u32], u32),
) -> Vec<u32> {
    let mut gates = Vec::new();
    let mut stack = Vec::new();
    for root in roots {
        stack.push((root.var(), false));
        while let Some((v, done)) = stack.pop() {
            let Some(Node::And(a, b)) = step.aig.node(v) else {
                continue;
            };
            if !live[v as usize] || to[v as usize] != 0 {
                continue;
            }
            if done {
                next += 1;
                to[v as usize] = next;
                gates.push(v);
            } else {
                stack.extend([(v, true), (b.var(), false), (a.var(), false)]);
            }
        }
    }
    gates
}

/// Gives each of the gates of the variables `order` a place for its value, from `first` on, and writes it to
/// `to`. The value of a gate that `kept` names keeps its place to the end. Returns the gates and the number
/// of places.
fn assign(
    step: &Step,
    (order, first): (&[u32], usize),
    to: &mut [u32],
    kept: impl Iterator<Item = u32>,
) -> (Vec<Gate>, usize) {
    // The gates that still read each value.
    let mut readers = vec![0u32; to.len()];
    let operands = |v: u32| match step.aig.node(v) {
        Some(Node::And(a, b)) => [a, b],
        _ => [Lit::FALSE; 2],
    };
    for l in order.iter().flat_map(|v| operands(*v)) {
        readers[l.var() as usize] += 1;
    }
    for v in kept {
        readers[v as usize] += 1;
    }
    let mut free: Vec<u32> = Vec::new();
    let mut places = u32::try_from(first).unwrap_or(u32::MAX);
    let mut gates = Vec::with_capacity(order.len());
    let is_gate = |v: u32| matches!(step.aig.node(v), Some(Node::And(..)));
    for v in order {
        let [a, b] = operands(*v);
        let own = [a, b].map(|l| Lit::new(to[l.var() as usize], l.is_negated()));
        for l in [a, b] {
            let left = &mut readers[l.var() as usize];
            *left -= 1;
            if *left == 0 && is_gate(l.var()) {
                free.push(to[l.var() as usize]);
            }
        }
        let place = free.pop().unwrap_or_else(|| {
            places += 1;
            places - 1
        });
        to[*v as usize] = place;
        gates.push(Gate(own[0], own[1], place));
    }
    (gates, places as usize)
}
