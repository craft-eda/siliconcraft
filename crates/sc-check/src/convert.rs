//! The copy of the cones of a check into one graph of the proof engine.
//!
//! The first circuit is the first side and the second circuit the second, each in its
//! topological order. A paired input is one leaf that both sides read, numbered by its place in
//! the list of pairs. The copy is one pass over the nodes, linear in the cones.

use craft_api::diag::Diagnostic;
use craft_bit::{BitIr, NodeId};
use craft_prove::{Cone, ConeError, Lit};

use crate::codes::CHK0103;
use crate::cut::{Pair, Pairs};
use crate::index::LocalIndex;
use crate::sim::{CONST, SRC, Topo, XOR_BIT, cut_order};
use crate::sweep::{Hint, cuts, is_gate};

/// The cones of a check as the engine reads them.
pub(crate) struct Copied {
    pub(crate) cone: Cone,
    /// The two literals of each output pair, in the order of the pairs.
    pub(crate) outputs: Vec<(Lit, Lit)>,
    /// The hints whose first literal is a node of the first cone and whose second is a gate of
    /// the second.
    pub(crate) hints: Vec<craft_prove::Hint>,
}

fn refused(e: ConeError) -> Diagnostic {
    let text = match e {
        ConeError::TooLarge => "the check has more nodes than it can index".to_owned(),
        e => format!("the pairs do not describe the two modules: {e}"),
    };
    Diagnostic::new(CHK0103, text)
}

/// The literals of one circuit in the cone, by local number.
struct Side<'a> {
    ix: &'a LocalIndex,
    lits: Vec<Option<Lit>>,
}

impl Side<'_> {
    fn node(&self, n: NodeId) -> Option<Lit> {
        self.lits.get(self.ix.get(n)?).copied().flatten()
    }

    fn lit(&self, l: craft_bit::Lit) -> Option<Lit> {
        Some(self.node(l.node())?.flip(l.is_compl()))
    }
}

/// Adds the gates of the module of `ix` to `cone` in the order `topo`. `lits` holds the literals
/// of its inputs by local number; `leaf` gives the literal of a source that is not among them.
fn add<'a>(
    cone: &mut Cone,
    ix: &'a LocalIndex,
    topo: &Topo,
    mut lits: Vec<Option<Lit>>,
    leaf: impl Fn(&mut Cone, usize) -> Option<Result<Lit, ConeError>>,
) -> Result<Side<'a>, Diagnostic> {
    lits[0] = Some(Lit::FALSE);
    for k in topo.locals() {
        if lits[k].is_some() {
            continue;
        }
        let l = match topo.edges()[k] {
            [CONST, _] => Lit::FALSE,
            [SRC, _] => leaf(cone, k)
                .ok_or_else(|| {
                    Diagnostic::new(
                        CHK0103,
                        format!(
                            "{} is a source of the logic and is not a cut input",
                            ix.node(k)
                        ),
                    )
                })?
                .map_err(refused)?,
            [e0, e1] => {
                // Every fanin comes before its gate in the order.
                let edge = |e: u32| {
                    let l = lits[(e >> 1) as usize].unwrap_or(Lit::FALSE);
                    l.flip(e & 1 == 1)
                };
                let (x, y) = (edge(e0), edge(e1 & !XOR_BIT));
                if e1 & XOR_BIT == 0 {
                    cone.and(x, y)
                } else {
                    cone.xor(x, y)
                }
                .map_err(refused)?
            }
        };
        lits[k] = Some(l);
    }
    Ok(Side { ix, lits })
}

impl Copied {
    /// Copies the modules of `ix_a` and `ix_b` (the nodes in the indices) with the inputs and
    /// outputs of `pairs`.
    ///
    /// # Errors
    /// As [`crate::sim::simulate`], the first circuit before the second.
    pub(crate) fn new(
        (ira, ix_a): (&BitIr, &LocalIndex),
        (irb, ix_b): (&BitIr, &LocalIndex),
        pairs: &Pairs,
        hints: &[Hint],
    ) -> Result<Copied, Diagnostic> {
        let (cut_a, cut_b) = cuts(pairs);
        let leaves = u32::try_from(pairs.inputs.len()).map_err(|_| refused(ConeError::TooLarge))?;
        let mut cone = Cone::new(leaves, ix_a.len() + ix_b.len());
        let topo = cut_order(ira, ix_a, &cut_a)?;
        let mut input_of: Vec<Option<(u32, bool)>> = vec![None; ix_a.len()];
        for (i, p) in (0..).zip(&pairs.inputs) {
            if let Some(k) = ix_a.get(p.a.1.node()) {
                input_of[k] = Some((i, p.a.1.is_compl()));
            }
        }
        // The leaf is the value of the point, so a complemented input node is its complement.
        let a = add(&mut cone, ix_a, &topo, vec![None; ix_a.len()], |cone, k| {
            let (i, c) = input_of[k]?;
            Some(cone.leaf(i).map(|l| l.flip(c)))
        })?;
        drop((topo, input_of));
        cone.second_side();
        let topo = cut_order(irb, ix_b, &cut_b)?;
        let mut lits = vec![None; ix_b.len()];
        for Pair { a: pa, b: pb, .. } in &pairs.inputs {
            if let Some(k) = ix_b.get(pb.1.node()) {
                lits[k] = a.lit(pa.1).map(|l| l.flip(pb.1.is_compl()));
            }
        }
        let b = add(&mut cone, ix_b, &topo, lits, |_, _| None)?;
        let outputs = pairs
            .outputs
            .iter()
            .map(|p| {
                a.lit(p.a.1).zip(b.lit(p.b.1)).ok_or_else(|| {
                    Diagnostic::new(CHK0103, format!("output `{}` is in no cone", p.key))
                })
            })
            .collect::<Result<_, _>>()?;
        let hints = hints
            .iter()
            .filter_map(|h| {
                let a = a.lit(h.a)?;
                let b = b.lit(h.b)?;
                is_gate(irb, h.b.node()).then_some(craft_prove::Hint { a, b })
            })
            .collect();
        Ok(Copied {
            cone,
            outputs,
            hints,
        })
    }
}
