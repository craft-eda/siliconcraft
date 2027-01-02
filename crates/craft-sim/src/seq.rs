//! A sequential model on the graph: inputs, registers and a next-state function.
//!
//! The graph is combinational. The row of a register is an input row that [`Seq::step`] fills
//! from the state, and the next state is read from the row of the register's next-state edge
//! after the evaluation. Every lane is an independent run (a pattern), so a lane never reads
//! another lane. Rows of the inputs come first (slot `i` is input `i`), then the rows of the
//! registers (slot `inputs + r`), so one contiguous block of rows is filled per step, in
//! parallel by chunks.
//!
//! Memory of a [`Seq`]: the graph (24 bytes per node with its cost prefix, plus the fanins and
//! programs of the tables), 16 bytes per input and 24 per register. A run adds `nodes x W x 8`
//! bytes of values and `registers x W x 8` of state ([`crate::Values`]).

use craft_kernel::for_chunks_mut;

use crate::eval::Values;
use crate::graph::{BuildError, Builder, Edge, Graph, Id, Spec};

/// Registers or inputs per task of the fill and the copy of a step.
const ROWS_PER_TASK: usize = 512;

/// What an input is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// A free input: random.
    Free,
    /// A reset input, `active` is the value that resets.
    Reset {
        /// The value that resets.
        active: bool,
    },
}

/// The initial value of a register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Init {
    /// 0 in every lane.
    Zero,
    /// 1 in every lane.
    One,
    /// Random per lane (a source word).
    Free,
}

/// An input of a [`Seq`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Input {
    /// The key of its words in a [`crate::Source`].
    pub key: u64,
    /// What it is for.
    pub role: Role,
}

/// A register of a [`Seq`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reg {
    /// The key of its initial words in a [`crate::Source`].
    pub key: u64,
    /// Its initial value.
    pub init: Init,
    /// The slot of the row that holds its next state.
    pub next: usize,
    /// Whether the next state is the complement of that row.
    pub inv: bool,
}

/// A sequential model: a [`Graph`], its inputs and its registers.
#[derive(Clone, Debug)]
pub struct Seq {
    graph: Graph,
    inputs: Vec<Input>,
    regs: Vec<Reg>,
}

impl Seq {
    fn from_graph(graph: Graph, inputs: Vec<Input>, regs: &[(u64, Init)], next: &[Edge]) -> Seq {
        let regs = regs
            .iter()
            .zip(next)
            .map(|(&(key, init), e)| Reg {
                key,
                init,
                next: graph.slot(e.id()),
                inv: e.inv(),
            })
            .collect();
        Seq {
            graph,
            inputs,
            regs,
        }
    }

    /// A model on a graph made by [`Graph::placed`]: level 0 starts with `inputs.len()` input
    /// rows, then `regs.len()` register rows (both `Spec::Input`); `next[r]` is an edge to a
    /// slot, the next state of register `r`.
    ///
    /// # Errors
    /// Those of [`Graph::placed`]; [`BuildError::NotBefore`] when level 0 is too small for the
    /// inputs and registers.
    ///
    /// # Panics
    /// When `next` has not one edge per register.
    pub fn placed(
        counts: &[u32],
        spec: impl Fn(usize) -> Spec + Sync,
        inputs: Vec<Input>,
        regs: &[(u64, Init)],
        next: &[Edge],
    ) -> Result<Seq, BuildError> {
        assert_eq!(regs.len(), next.len(), "one next-state edge per register");
        let rows = inputs.len() + regs.len();
        if counts.first().is_none_or(|&c| (c as usize) < rows) {
            return Err(BuildError::NotBefore(0));
        }
        let graph = Graph::placed(counts, spec)?;
        Ok(Seq::from_graph(graph, inputs, regs, next))
    }

    /// A model on the nodes `specs`, given in an order where every fanin comes first: the `inputs.len()`
    /// inputs, then the `regs.len()` registers (both `Spec::Input`), then the zero node and the
    /// gates, as [`SeqBuilder`] takes them. `specs[i]` is node `i` with its fanins as edges to
    /// node numbers (`Edge::new(Id::of_slot(i), inv)`), `next[r]` the next-state edge of register
    /// `r` in node numbers. The nodes are sorted by level and made in parallel
    /// ([`Graph::levelled_specs`], which takes the specs, so none are copied); the graph is the one [`SeqBuilder`] makes from the same nodes.
    /// Returns the model and the slot of every node: row `slot[i]` holds node `i`.
    ///
    /// Serial part, once per model: the pass of [`Graph::levelled`] that gives each node its
    /// level and slot. Memory: the graph, the specs the caller gives (40 bytes per node, borrowed), and 12 bytes per node
    /// (levels, slots, nodes by slot) while the graph is made.
    ///
    /// # Errors
    /// Those of [`Graph::levelled_specs`]; [`BuildError::NotBefore`] when the first nodes are not the
    /// inputs and registers.
    ///
    /// # Panics
    /// When `next` has not one edge per register.
    pub fn levelled(
        specs: &[Spec],
        inputs: Vec<Input>,
        regs: &[(u64, Init)],
        next: &[Edge],
    ) -> Result<(Seq, Vec<u32>), BuildError> {
        assert_eq!(regs.len(), next.len(), "one next-state edge per register");
        let (graph, slot) = Graph::levelled_specs(specs)?;
        let rows = inputs.len() + regs.len();
        if slot.len() < rows
            || slot[..rows]
                .iter()
                .enumerate()
                .any(|(i, &s)| s as usize != i)
        {
            return Err(BuildError::NotBefore(0));
        }
        let at = |e: &Edge| Edge::new(Id::of_slot(slot[e.id().index()] as usize), e.inv());
        let next: Vec<Edge> = next.iter().map(at).collect();
        Ok((Seq::from_graph(graph, inputs, regs, &next), slot))
    }

    /// The graph; the row of input `i` is slot `i`, the row of register `r` slot
    /// `inputs().len() + r`.
    #[must_use]
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The inputs.
    #[must_use]
    pub fn inputs(&self) -> &[Input] {
        &self.inputs
    }

    /// The registers.
    #[must_use]
    pub fn regs(&self) -> &[Reg] {
        &self.regs
    }

    /// The row of register `r` (its current state during an evaluation).
    #[must_use]
    pub fn reg_slot(&self, r: usize) -> usize {
        self.inputs.len() + r
    }

    /// Sets `state` (`regs x words`, register after register) to the initial words:
    /// `init(r, w)` for register `r` and word `w`.
    ///
    /// # Panics
    /// When `state` does not hold a whole number of words per register.
    pub fn init_state(&self, state: &mut [u64], init: impl Fn(usize, usize) -> u64 + Sync) {
        let n = self.regs.len();
        if n == 0 {
            return;
        }
        let words = state.len() / n;
        assert_eq!(words * n, state.len(), "state is regs x words");
        if words == 0 {
            return;
        }
        for_chunks_mut(state, ROWS_PER_TASK * words, |start, chunk| {
            for (k, row) in chunk.chunks_mut(words).enumerate() {
                let r = start / words + k;
                for (w, x) in row.iter_mut().enumerate() {
                    *x = init(r, w);
                }
            }
        });
    }

    /// One step: fills the input rows with `input(i, row)` and the register rows from `state`,
    /// evaluates the graph, and replaces `state` by the next state. The values after the
    /// call are those of this step. Parallel by chunks of rows; the result does not depend on
    /// the thread count.
    ///
    /// # Panics
    /// When `values` is not of this graph or `state` is not `regs x values.words()`.
    pub fn step(
        &self,
        values: &mut Values,
        state: &mut [u64],
        input: impl Fn(usize, &mut [u64]) + Sync,
    ) {
        let words = values.words();
        let ni = self.inputs.len();
        assert_eq!(values.rows(), self.graph.len(), "values of another graph");
        assert_eq!(
            state.len(),
            self.regs.len() * words,
            "state is regs x words"
        );
        if words == 0 {
            return;
        }
        {
            let head = &mut values.as_mut_slice()[..(ni + self.regs.len()) * words];
            let state: &[u64] = state;
            for_chunks_mut(head, ROWS_PER_TASK * words, |start, chunk| {
                for (k, row) in chunk.chunks_mut(words).enumerate() {
                    let at = start / words + k;
                    if at < ni {
                        input(at, row);
                    } else {
                        row.copy_from_slice(&state[(at - ni) * words..(at - ni + 1) * words]);
                    }
                }
            });
        }
        self.graph.evaluate(values);
        let vals = values.as_slice();
        for_chunks_mut(state, ROWS_PER_TASK * words, |start, chunk| {
            for (k, row) in chunk.chunks_mut(words).enumerate() {
                let reg = &self.regs[start / words + k];
                let src = &vals[reg.next * words..(reg.next + 1) * words];
                let flip = if reg.inv { !0 } else { 0 };
                for (d, s) in row.iter_mut().zip(src) {
                    *d = s ^ flip;
                }
            }
        });
    }
}

/// Builds a [`Seq`] on a [`Builder`]: declare the inputs and registers, add gates, then give the
/// next-state edges. The sort of [`Builder::build`] is one serial pass, made once per model.
#[derive(Debug)]
pub struct SeqBuilder {
    b: Builder,
    inputs: Vec<Input>,
    regs: Vec<(u64, Init)>,
    zero: Id,
}

impl SeqBuilder {
    /// A builder with `inputs` and `regs` declared (in this order, so that their rows come
    /// first), and a constant-zero node. `nodes` is the number of nodes the caller will add in
    /// all (inputs, registers and gates), so the tables are allocated once: the build peak is
    /// the graph (24 bytes per node) plus the sort of [`Builder::build`] (about 24 bytes per node
    /// while it runs), not more.
    ///
    /// # Errors
    /// [`BuildError::TooManyNodes`].
    pub fn new(
        inputs: Vec<Input>,
        regs: Vec<(u64, Init)>,
        nodes: usize,
    ) -> Result<SeqBuilder, BuildError> {
        let mut b = Builder::with_capacity(nodes.max(inputs.len() + regs.len() + 1));
        for _ in 0..inputs.len() + regs.len() {
            b.input()?;
        }
        let zero = b.zero()?;
        Ok(SeqBuilder {
            b,
            inputs,
            regs,
            zero,
        })
    }

    /// The edge of input `i`.
    #[must_use]
    pub fn input(&self, i: usize) -> Edge {
        Edge::new(Id::of_slot(i), false)
    }

    /// The edge of the current value of register `r`.
    #[must_use]
    pub fn reg(&self, r: usize) -> Edge {
        Edge::new(Id::of_slot(self.inputs.len() + r), false)
    }

    /// The constant 0.
    #[must_use]
    pub fn zero(&self) -> Edge {
        Edge::new(self.zero, false)
    }

    /// `a & b`.
    ///
    /// # Errors
    /// As [`Builder::and`].
    pub fn and(&mut self, a: Edge, b: Edge) -> Result<Edge, BuildError> {
        self.b.and(a, b).map(|i| Edge::new(i, false))
    }

    /// `a ^ b`.
    ///
    /// # Errors
    /// As [`Builder::xor`].
    pub fn xor(&mut self, a: Edge, b: Edge) -> Result<Edge, BuildError> {
        self.b.xor(a, b).map(|i| Edge::new(i, false))
    }

    /// `s ? a : b`.
    ///
    /// # Errors
    /// As [`Builder::mux`].
    pub fn mux(&mut self, s: Edge, a: Edge, b: Edge) -> Result<Edge, BuildError> {
        self.b.mux(s, a, b).map(|i| Edge::new(i, false))
    }

    /// A truth table.
    ///
    /// # Errors
    /// As [`Builder::table`].
    pub fn table(&mut self, tt: u64, inputs: &[Edge]) -> Result<Edge, BuildError> {
        self.b.table(tt, inputs).map(|i| Edge::new(i, false))
    }

    /// The model, with `next[r]` the next-state edge of register `r`.
    ///
    /// # Panics
    /// When `next` has not one edge per register.
    #[must_use]
    pub fn finish(self, next: &[Edge]) -> Seq {
        assert_eq!(
            self.regs.len(),
            next.len(),
            "one next-state edge per register"
        );
        let graph = self.b.build();
        debug_assert!(
            (0..self.inputs.len() + self.regs.len()).all(|i| graph.slot(Id::of_slot(i)) == i),
            "inputs and registers come first"
        );
        Seq::from_graph(graph, self.inputs, &self.regs, next)
    }
}
