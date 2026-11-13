//! The AIGER model: what a file holds, before it is a Bit IR module.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// The two file forms: ASCII (`aag`) and binary (`aig`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// The text form, header `aag`.
    Ascii,
    /// The binary form, header `aig`.
    Binary,
}

/// What a latch holds before the first clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    /// The file field `0`, or no field.
    Zero,
    /// The file field `1`.
    One,
    /// The file field is the latch literal itself.
    Uninit,
}

/// A latch: its literal, the literal of its next state and its reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AigLatch {
    /// The (even) literal of the latch output.
    pub lit: u32,
    /// The literal of the next state.
    pub next: u32,
    /// The state before the first clock.
    pub reset: Reset,
}

/// An AND gate `lhs = rhs0 & rhs1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AigAnd {
    /// The (even) literal defined by the gate.
    pub lhs: u32,
    /// The first operand literal.
    pub rhs0: u32,
    /// The second operand literal.
    pub rhs1: u32,
}

/// The kind of a symbol, in the order of the symbol table: `i l o b c j f`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SymKind {
    /// `i`: an input.
    Input,
    /// `l`: a latch.
    Latch,
    /// `o`: an output.
    Output,
    /// `b`: a bad state property.
    Bad,
    /// `c`: an invariant constraint.
    Constraint,
    /// `j`: a justice property.
    Justice,
    /// `f`: a fairness constraint.
    Fairness,
}

impl SymKind {
    /// The letter of the kind in a symbol line.
    #[must_use]
    pub const fn letter(self) -> u8 {
        match self {
            SymKind::Input => b'i',
            SymKind::Latch => b'l',
            SymKind::Output => b'o',
            SymKind::Bad => b'b',
            SymKind::Constraint => b'c',
            SymKind::Justice => b'j',
            SymKind::Fairness => b'f',
        }
    }

    /// The kind of a letter, or `None`.
    #[must_use]
    pub const fn from_letter(letter: u8) -> Option<SymKind> {
        Some(match letter {
            b'i' => SymKind::Input,
            b'l' => SymKind::Latch,
            b'o' => SymKind::Output,
            b'b' => SymKind::Bad,
            b'c' => SymKind::Constraint,
            b'j' => SymKind::Justice,
            b'f' => SymKind::Fairness,
            _ => return None,
        })
    }
}

/// A symbol: the name of the input, latch, output or property at a position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// What the symbol names.
    pub kind: SymKind,
    /// The position in the list of that kind.
    pub pos: u32,
    /// The name: not empty, no line break.
    pub name: String,
}

/// An And-Inverter Graph as an AIGER file holds it (version 1.9).
///
/// A literal is `2 * variable + complement`; 0 is false and 1 is true. `symbols` is sorted by
/// `(kind, pos)` with no repeats.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Aig {
    /// The maximum variable index `M`.
    pub max_var: u32,
    /// The input literals, in file order.
    pub inputs: Vec<u32>,
    /// The latches, in file order.
    pub latches: Vec<AigLatch>,
    /// The output literals.
    pub outputs: Vec<u32>,
    /// The bad state literals.
    pub bad: Vec<u32>,
    /// The invariant constraint literals.
    pub constraints: Vec<u32>,
    /// The justice properties: the fairness literals of each.
    pub justice: Vec<Vec<u32>>,
    /// The global fairness literals.
    pub fairness: Vec<u32>,
    /// The AND gates, in file order.
    pub ands: Vec<AigAnd>,
    /// The symbols, sorted by `(kind, pos)`, unique.
    pub symbols: Vec<Symbol>,
    /// The bytes after the `c` line of the comment section, if there is one.
    pub comment: Option<Vec<u8>>,
}

/// A count as `u32`; counts of a value that exists in memory fit, and the saturated value
/// only keeps a hand-built value from panicking.
fn n32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Aig {
    /// The longest path of AND gates, from the inputs and latches to the outputs and the
    /// next-state literals of the latches: 0 for an AIG without a gate. The cost is linear in
    /// the gates (a copy in binary order first when the numbering is another).
    #[must_use]
    pub fn levels(&self) -> u32 {
        let sorted;
        let aig = if self.is_binary_order() {
            self
        } else {
            sorted = self.reencode();
            &sorted
        };
        let mut lvl = vec![0u32; aig.max_var as usize + 1];
        let at = |lvl: &[u32], lit: u32| lvl.get((lit >> 1) as usize).copied().unwrap_or(0);
        for g in &aig.ands {
            let v = 1 + at(&lvl, g.rhs0).max(at(&lvl, g.rhs1));
            if let Some(slot) = lvl.get_mut((g.lhs >> 1) as usize) {
                *slot = v;
            }
        }
        aig.outputs
            .iter()
            .copied()
            .chain(aig.latches.iter().map(|l| l.next))
            .map(|l| at(&lvl, l))
            .max()
            .unwrap_or(0)
    }

    /// Whether the numbering is the one the binary form needs: inputs `2..=2I`, latches
    /// next, then the ANDs in file order, with `max_var = I + L + A` and `lhs > rhs0 >=
    /// rhs1`.
    #[must_use]
    pub fn is_binary_order(&self) -> bool {
        let (i, l, a) = (
            self.inputs.len() as u64,
            self.latches.len() as u64,
            self.ands.len() as u64,
        );
        u64::from(self.max_var) == i + l + a
            && self
                .inputs
                .iter()
                .zip(1u64..)
                .all(|(&lit, k)| u64::from(lit) == 2 * k)
            && self
                .latches
                .iter()
                .zip(1u64..)
                .all(|(x, k)| u64::from(x.lit) == 2 * (i + k))
            && self.ands.iter().zip(1u64..).all(|(g, k)| {
                u64::from(g.lhs) == 2 * (i + l + k) && g.lhs > g.rhs0 && g.rhs0 >= g.rhs1
            })
    }

    /// The same circuit in binary order. Inputs and latches keep their positions. The ANDs
    /// go in a topological order, and among ANDs that are ready the one that came first
    /// goes first (Kahn's algorithm with a min-heap on the original index; `O(A log A)` for
    /// `A` gates). Each AND gets its operands sorted, larger first. Symbols follow the positions. `max_var` becomes
    /// `I + L + A`.
    ///
    /// The input is assumed to be a value that [`read`](crate::read()) accepts: acyclic, every
    /// used literal defined. ANDs that are in a cycle go last, in their old order, and the
    /// result is then not in binary order.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "i, l, a, k, j, p are the counts and indices of the format"
    )]
    pub fn reencode(&self) -> Aig {
        let (i, l, a) = (self.inputs.len(), self.latches.len(), self.ands.len());
        let mut and_of: HashMap<u32, usize> = HashMap::with_capacity(a);
        for (k, g) in self.ands.iter().enumerate() {
            and_of.insert(g.lhs >> 1, k);
        }
        // Edges `dependency -> dependent`, in compressed rows.
        let mut indeg = vec![0u32; a];
        let mut out_count = vec![0u32; a + 1];
        for (j, g) in self.ands.iter().enumerate() {
            for rhs in [g.rhs0, g.rhs1] {
                if let Some(&d) = and_of.get(&(rhs >> 1)) {
                    indeg[j] += 1;
                    out_count[d] += 1;
                }
            }
        }
        let mut start = vec![0usize; a + 1];
        for k in 0..a {
            start[k + 1] = start[k] + out_count[k] as usize;
        }
        let mut fill = start.clone();
        let mut dependents = vec![0u32; start[a]];
        for (j, g) in self.ands.iter().enumerate() {
            for rhs in [g.rhs0, g.rhs1] {
                if let Some(&d) = and_of.get(&(rhs >> 1)) {
                    dependents[fill[d]] = n32(j);
                    fill[d] += 1;
                }
            }
        }
        let mut heap: BinaryHeap<Reverse<usize>> =
            (0..a).filter(|&k| indeg[k] == 0).map(Reverse).collect();
        let mut order: Vec<usize> = Vec::with_capacity(a);
        while let Some(Reverse(k)) = heap.pop() {
            order.push(k);
            for &j in &dependents[start[k]..start[k + 1]] {
                let j = j as usize;
                indeg[j] -= 1;
                if indeg[j] == 0 {
                    heap.push(Reverse(j));
                }
            }
        }
        if order.len() < a {
            let mut placed = vec![false; a];
            for &k in &order {
                placed[k] = true;
            }
            order.extend((0..a).filter(|&k| !placed[k]));
        }

        let mut map: HashMap<u32, u32> = HashMap::with_capacity(i + l + a);
        for (k, &lit) in self.inputs.iter().enumerate() {
            map.insert(lit >> 1, 2 * n32(k + 1));
        }
        for (k, x) in self.latches.iter().enumerate() {
            map.insert(x.lit >> 1, 2 * n32(i + k + 1));
        }
        for (p, &k) in order.iter().enumerate() {
            map.insert(self.ands[k].lhs >> 1, 2 * n32(i + l + p + 1));
        }
        let m = |lit: u32| map.get(&(lit >> 1)).map_or(lit, |&n| n | (lit & 1));
        let ms = |v: &[u32]| v.iter().map(|&x| m(x)).collect::<Vec<u32>>();
        Aig {
            max_var: n32(i + l + a),
            inputs: (1..=n32(i)).map(|k| 2 * k).collect(),
            latches: self
                .latches
                .iter()
                .enumerate()
                .map(|(k, x)| AigLatch {
                    lit: 2 * n32(i + k + 1),
                    next: m(x.next),
                    reset: x.reset,
                })
                .collect(),
            outputs: ms(&self.outputs),
            bad: ms(&self.bad),
            constraints: ms(&self.constraints),
            justice: self.justice.iter().map(|j| ms(j)).collect(),
            fairness: ms(&self.fairness),
            ands: order
                .iter()
                .enumerate()
                .map(|(p, &k)| {
                    let g = self.ands[k];
                    let (x, y) = (m(g.rhs0), m(g.rhs1));
                    AigAnd {
                        lhs: 2 * n32(i + l + p + 1),
                        rhs0: x.max(y),
                        rhs1: x.min(y),
                    }
                })
                .collect(),
            symbols: self.symbols.clone(),
            comment: self.comment.clone(),
        }
    }
}
