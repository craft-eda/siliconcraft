//! The result of an extraction from a wire model: networks with their coupling capacitors.
//!
//! Each net has its own view of its couplings: the capacitance of its wires to each other net,
//! at its own nodes. The two views of a pair come from two questions to the model (each wire
//! with its own neighbourhood), so they are close but not equal. [`Extraction::folded`] takes the
//! views as they are; [`Extraction::pairs`] and [`Extraction::coupled`] give a pair one value,
//! the mean of the two views, or the one view there is.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::id::{LayerId, NetId};
use craft_db::{Csr, Design, RcNet, RcNode};
use craft_kernel::{csr_from_pairs, try_map, try_map_costed};

use crate::codes::EXT0132;
use crate::{Issue, IssueKind};

/// A capacitor from a node of a net to another net.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coupling {
    /// The node of the net that has the coupling.
    pub node: u32,
    /// The other net: a signal net or a supply net, never the net itself.
    pub net: NetId,
    /// The capacitance in fF, at least 1e-9; a smaller one is in the ground of the node.
    pub ff: f64,
}

/// What an extraction keeps of the couplings of a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// Each one with its node, as a SPEF file needs them. A supply net can have very many.
    Nodes,
    /// Their sums by other net and by node. All values that need no more are the same.
    Nets,
}

/// The couplings of a net as its own wires see them.
#[derive(Clone, Debug, PartialEq)]
pub enum Couplings {
    /// By node, then by the other net.
    ByNode(Vec<Coupling>),
    /// The sums alone ([`Keep::Nets`]).
    Summed {
        /// By other net, in their order.
        nets: Vec<(NetId, f64)>,
        /// By node of the net.
        nodes: Vec<f64>,
    },
}

impl Couplings {
    /// The couplings of a net with `count` nodes, as `keep` says.
    pub(crate) fn new(all: Vec<Coupling>, count: usize, keep: Keep) -> Self {
        match keep {
            Keep::Nodes => Self::ByNode(all),
            Keep::Nets => {
                let (nets, nodes) = sums(&all, count);
                Self::Summed { nets, nodes }
            }
        }
    }

    /// Each coupling with its node.
    ///
    /// # Errors
    /// `EXT0132` when the extraction kept the sums alone.
    pub fn by_node(&self) -> Result<&[Coupling], Diagnostic> {
        match self {
            Self::ByNode(all) => Ok(all),
            Self::Summed { .. } => Err(Diagnostic::new(
                EXT0132,
                "the extraction kept the couplings by net and not by node; run `route.extract` with `spef` to have them by node",
            )),
        }
    }

    /// The sum to each other net, in their order.
    #[must_use]
    pub fn by_net(&self) -> Vec<(NetId, f64)> {
        match self {
            Self::ByNode(all) => sums(all, 0).0,
            Self::Summed { nets, .. } => nets.clone(),
        }
    }

    /// The sum at each of the `count` nodes of the net.
    fn at_nodes(&self, count: usize) -> Vec<f64> {
        match self {
            Self::ByNode(all) => sums(all, count).1,
            Self::Summed { nodes, .. } => nodes.clone(),
        }
    }
}

/// The sums by other net and by node. Both are in the order of the nodes, whoever asks.
fn sums(all: &[Coupling], count: usize) -> (Vec<(NetId, f64)>, Vec<f64>) {
    let mut nets: BTreeMap<NetId, f64> = BTreeMap::new();
    let mut nodes = vec![0.0; count];
    for c in all {
        *nets.entry(c.net).or_insert(0.0) += c.ff;
        if let Some(sum) = nodes.get_mut(c.node as usize) {
            *sum += c.ff;
        }
    }
    (nets.into_iter().collect(), nodes)
}

/// The network of one net.
#[derive(Clone, Debug, PartialEq)]
pub struct CoupledNet {
    /// The net.
    pub net: NetId,
    /// Nodes, resistors and the capacitance to ground alone; `couple` is empty.
    pub rc: RcNet,
    /// The couplings of the net as its own wires see them.
    pub couplings: Couplings,
}

/// How much of the wire of the extracted nets on one layer the model covers, in um. The other
/// capacitance and resistance of the length without an answer is missing or replaced, as the
/// diagnostics `EXT0118` and `EXT0119` say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coverage {
    /// The layer.
    pub layer: LayerId,
    /// The length of the metal: wires and pads as strips, each spot once.
    pub length_um: f64,
    /// The length without a capacitance.
    pub no_cap_um: f64,
    /// The length of wires without a resistance.
    pub no_res_um: f64,
    /// The length beside a neighbour that acts past its end and is taken at the least gap there,
    /// because it lies closer to the line of the wire (`EXT0125`).
    pub least_gap_um: f64,
    /// The length under or over which the metal of the next layer, below and above, has a size that the model does not
    /// have, so that the nearest one counts (`EXT0135`).
    pub nearest_um: [f64; 2],
}

/// The places of the extracted nets where the model had no answer, beside the lengths of [`Coverage`]. Each but
/// the last makes the capacitance of its net too low, and all have a warning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lacks {
    /// The ends of wires that add no capacitance (`EXT0124`).
    pub ends: u64,
    /// The ends of wires that are taken as if nothing were ahead of them (`EXT0133`).
    pub ahead: u64,
    /// The ends of neighbours that act only as far as they are drawn (`EXT0138`).
    pub neighbours: u64,
    /// The ends of metal, of every net with wires, that have no number for how much longer than drawn they are (`EXT0136`).
    /// They end as drawn, with the charge that the model has for the end.
    pub lengths: u64,
    /// The vias whose cuts add no capacitance (`EXT0131`).
    pub cuts: u64,
    /// The vias whose cuts have the value for a pin of another length (`EXT0134`), which can also be too high.
    pub other_pins: u64,
}

/// Whether something of a net has no value and counts as 0.
pub(crate) fn is_too_small(issues: &[Issue]) -> bool {
    issues.iter().any(|i| {
        matches!(
            i.kind,
            IssueKind::ModelNoCap
                | IssueKind::ModelNoEnd
                | IssueKind::ModelNoLength
                | IssueKind::ModelNoFront
                | IssueKind::ModelNoCut
        )
    })
}

impl Lacks {
    /// Those of one net.
    pub(crate) fn of(issues: &[Issue]) -> Self {
        let sum = |kind: IssueKind| {
            let same = issues.iter().filter(|i| i.kind == kind);
            same.map(|i| u64::try_from(i.length).unwrap_or(0)).sum()
        };
        Self {
            ends: sum(IssueKind::ModelNoEnd),
            ahead: sum(IssueKind::ModelNoFront),
            neighbours: sum(IssueKind::ModelNoPast),
            lengths: sum(IssueKind::ModelNoLength),
            cuts: sum(IssueKind::ModelNoCut),
            other_pins: sum(IssueKind::ModelOtherPin),
        }
    }

    pub(crate) fn add(&mut self, of: &Self) {
        self.ends += of.ends;
        self.ahead += of.ahead;
        self.neighbours += of.neighbours;
        self.lengths += of.lengths;
        self.cuts += of.cuts;
        self.other_pins += of.other_pins;
    }
}

/// The coupling between two nets as one value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PairCap {
    /// The net with the lower ID.
    pub a: NetId,
    /// The other net.
    pub b: NetId,
    /// The value: the mean of the views, or the only one.
    pub ff: f64,
    /// The sum of the couplings of `a` to `b`; `None` when `a` has none, as a supply net.
    pub from_a: Option<f64>,
    /// The sum of the couplings of `b` to `a`.
    pub from_b: Option<f64>,
}

/// The result of [`crate::extract_model`].
#[derive(Clone, Debug)]
pub struct Extraction {
    /// The networks in net order.
    pub nets: Vec<CoupledNet>,
    /// The covered length of each layer with wires, in layer order.
    pub coverage: Vec<Coverage>,
    /// What the model had no answer for, beside lengths of wire.
    pub lacks: Lacks,
    /// The nets whose total is too small, because a piece of wire, an end, its length, the metal ahead of it or a cut has
    /// no value and counts as 0 (`EXT0137`).
    pub too_small: u64,
    /// The diagnostics, folded, in the order of the first net they occur on.
    pub diags: Vec<Diagnostic>,
}

/// The least coupling in fF; the extraction adds a smaller one to the ground of its node.
pub(crate) const LEAST: f64 = 1e-9;
/// A capacitance in fF that is taken for rounding, the least value of a SPEF file.
const ROUNDING: f64 = 1e-12;

/// A coupling of a pair of nets, in the row of the net with the lower ID.
#[derive(Clone, Copy)]
struct View {
    /// The net with the higher ID.
    other: NetId,
    /// True when `node` is on `other`.
    from_other: bool,
    node: u32,
    ff: f64,
}

/// A capacitor of a coupled network: this node, the other net, its node and the value.
type Capacitor = (u32, NetId, u32, f64);

/// The name of a net as text: a bus bit has its bit in brackets after the name.
#[must_use]
pub fn net_label(d: &Design, net: NetId) -> String {
    match d.nets.bit_of(net) {
        Some(bit) => format!("{}[{bit}]", d.net_name(net)),
        None => d.net_name(net).to_string(),
    }
}

fn sum(views: &[View]) -> Option<f64> {
    let s: f64 = views.iter().map(|v| v.ff).sum();
    (s > 0.0).then_some(s)
}

fn pair_value(a: Option<f64>, b: Option<f64>) -> f64 {
    match (a, b) {
        (Some(a), Some(b)) => f64::midpoint(a, b),
        (a, b) => a.or(b).unwrap_or(0.0),
    }
}

impl Extraction {
    /// The networks with every coupling added to the ground capacitance of its node: what the
    /// database stores (`Txn::set_parasitics`) and the timer reads. The capacitance of a net is
    /// its own view, so nothing depends on the other nets.
    #[must_use]
    pub fn folded(self) -> Vec<(NetId, RcNet)> {
        self.nets
            .into_iter()
            .map(|mut n| {
                let more = n.couplings.at_nodes(n.rc.gnd.len());
                n.rc.gnd.iter_mut().zip(more).for_each(|(g, c)| *g += c);
                (n.net, n.rc)
            })
            .collect()
    }

    /// The couplings by the lower net of the pair.
    fn views(&self) -> Result<Csr<View>, Diagnostic> {
        let mut rows = 0;
        let mut all: Vec<(u32, View)> = Vec::new();
        for n in &self.nets {
            for c in n.couplings.by_node()? {
                let from_other = c.net < n.net;
                let (row, other) = if from_other {
                    (c.net, n.net)
                } else {
                    (n.net, c.net)
                };
                rows = rows.max(row.index() + 1);
                all.push((
                    row.raw(),
                    View {
                        other,
                        from_other,
                        node: c.node,
                        ff: c.ff,
                    },
                ));
            }
        }
        csr_from_pairs(rows, &all)
    }

    /// Runs `f` for every pair of nets, in the order of the pairs: the lower net, the other and
    /// the couplings from the lower net and from the other. In parallel over the lower nets;
    /// memory is the couplings of the design once more.
    fn each_pair<T: Send>(
        &self,
        f: impl Fn(NetId, NetId, &[View], &[View]) -> T + Sync,
    ) -> Result<Vec<T>, Diagnostic> {
        let views = self.views()?;
        let rows: Vec<u32> = (0..views.rows())
            .filter(|&i| !views.row(i).is_empty())
            .filter_map(|i| u32::try_from(i).ok())
            .collect();
        let made = try_map_costed(
            &rows,
            |&r| views.row(r as usize).len() as u64,
            |_, &r| {
                let mut row = views.row(r as usize).to_vec();
                row.sort_by_key(|v| (v.other, v.from_other, v.node));
                Ok(row
                    .chunk_by(|x, y| x.other == y.other)
                    .map(|pair| {
                        let (a, b) = pair.split_at(pair.partition_point(|v| !v.from_other));
                        f(NetId::new(r), pair[0].other, a, b)
                    })
                    .collect::<Vec<T>>())
            },
        )?;
        Ok(made.into_iter().flatten().collect())
    }

    /// The coupling of each pair of nets, ordered by the two nets. Each net is summed by other net first, so the
    /// memory is that of the pairs and not that of the couplings of every node.
    ///
    /// # Errors
    /// The diagnostic of a cancelled job.
    pub fn pairs(&self) -> Result<Vec<PairCap>, Diagnostic> {
        /// The lower and the higher net, whether it is the view of the higher one, and the sum.
        type One = (NetId, NetId, bool, f64);
        let made = try_map_costed(
            &self.nets,
            |n| n.rc.nodes.len() as u64,
            |_, n| {
                let one = |(other, ff): (NetId, f64)| -> One {
                    let from_other = other < n.net;
                    let (low, high) = if from_other {
                        (other, n.net)
                    } else {
                        (n.net, other)
                    };
                    (low, high, from_other, ff)
                };
                Ok(n.couplings
                    .by_net()
                    .into_iter()
                    .map(one)
                    .collect::<Vec<One>>())
            },
        )?;
        let mut all: Vec<One> = made.into_iter().flatten().collect();
        all.sort_unstable_by_key(|o| (o.0, o.1, o.2));
        let pair = |views: &[One]| {
            let of = |from_other: bool| {
                let view = views.iter().find(|v| v.2 == from_other);
                view.map(|v| v.3).filter(|ff| *ff > 0.0)
            };
            let (from_a, from_b) = (of(false), of(true));
            PairCap {
                a: views[0].0,
                b: views[0].1,
                ff: pair_value(from_a, from_b),
                from_a,
                from_b,
            }
        };
        let pairs = all.chunk_by(|x, y| (x.0, x.1) == (y.0, y.1));
        Ok(pairs.map(pair).collect())
    }

    /// [`Extraction::pairs`] as tab-separated text: the header `net`, `net`, `ff`, then one
    /// line per pair.
    ///
    /// # Errors
    /// As [`Extraction::pairs`].
    pub fn pairs_text(&self, d: &Design) -> Result<String, Diagnostic> {
        use std::fmt::Write as _;
        const LINES: usize = 4096;
        let pairs = self.pairs()?;
        let mut names: BTreeMap<NetId, String> = BTreeMap::new();
        for net in pairs.iter().flat_map(|p| [p.a, p.b]) {
            names.entry(net).or_insert_with(|| net_label(d, net));
        }
        let parts: Vec<&[PairCap]> = pairs.chunks(LINES).collect();
        let made = try_map(&parts, |_, part| {
            let mut text = String::new();
            for p in *part {
                let _ = writeln!(text, "{}\t{}\t{}", names[&p.a], names[&p.b], p.ff);
            }
            Ok(text)
        })?;
        Ok(std::iter::once("net\tnet\tff\n".to_owned())
            .chain(made)
            .collect())
    }

    /// The networks with their coupling capacitors in [`RcNet::couple`], the form of a SPEF
    /// file: each capacitor has a node on both nets and the same value in both networks. The
    /// database does not store this form.
    ///
    /// The value of a pair is that of [`Extraction::pairs`]. It is spread over the nodes of each
    /// net as the view of that net has it; the nodes of the two nets are matched in the order of
    /// their place (x, then y), which gives at most one capacitor per node of the pair. For a net
    /// without a view the node nearest to that of the other is taken. A coupling to a net without
    /// a network, as a supply net, is added to ground, because it has no node. A ground
    /// capacitance below 1e-12 fF, which is rounding, is 0.
    ///
    /// # Errors
    /// `EXT0132` when the couplings by node were not kept, and `KRN0007` for more than `u32::MAX` of them.
    pub fn coupled(&self) -> Result<Vec<(NetId, RcNet)>, Diagnostic> {
        let at = |net: NetId| self.nets.binary_search_by_key(&net, |n| n.net).ok();
        let made = self.each_pair(|a, b, va, vb| {
            let ff = pair_value(sum(va), sum(vb));
            let (na, nb) = (at(a), at(b));
            let caps = match (na, nb) {
                (Some(ia), Some(ib)) => {
                    let (ra, rb) = (&self.nets[ia].rc.nodes, &self.nets[ib].rc.nodes);
                    match (va.is_empty(), vb.is_empty()) {
                        (false, false) => matched(&spread(va, ra, ff), &spread(vb, rb, ff)),
                        (_, true) => va
                            .iter()
                            .map(|v| (v.node, nearest(ra, v.node, rb), v.ff))
                            .collect(),
                        (true, _) => vb
                            .iter()
                            .map(|v| (nearest(rb, v.node, ra), v.node, v.ff))
                            .collect(),
                    }
                }
                // Only one net has a network, so there is one view: to ground, below.
                (Some(_), None) => va.iter().map(|v| (v.node, 0, v.ff)).collect(),
                _ => vb.iter().map(|v| (0, v.node, v.ff)).collect(),
            };
            ((a, na), (b, nb), caps)
        })?;
        let mut rows: Vec<(u32, Capacitor)> = Vec::new();
        let mut out: Vec<(NetId, RcNet)> =
            self.nets.iter().map(|n| (n.net, n.rc.clone())).collect();
        for ((a, ia), (b, ib), caps) in made {
            for (x, y, ff) in caps {
                match (ia, ib) {
                    (Some(ia), Some(ib)) => {
                        rows.push((u32::try_from(ia).unwrap_or(u32::MAX), (x, b, y, ff)));
                        rows.push((u32::try_from(ib).unwrap_or(u32::MAX), (y, a, x, ff)));
                    }
                    (Some(i), None) => out[i].1.gnd[x as usize] += ff,
                    (None, Some(i)) => out[i].1.gnd[y as usize] += ff,
                    (None, None) => {}
                }
            }
        }
        let rows = csr_from_pairs(out.len(), &rows)?;
        for (i, (_, rc)) in out.iter_mut().enumerate() {
            rc.couple = rows.row(i).to_vec();
            rc.couple.sort_by_key(|c| (c.0, c.1, c.2));
            for g in rc.gnd.iter_mut().filter(|g| **g < ROUNDING) {
                *g = 0.0;
            }
        }
        Ok(out)
    }
}

/// The nodes of a view in the order of their place, scaled so that they add up to `ff`.
fn spread(views: &[View], nodes: &[RcNode], ff: f64) -> Vec<(u32, f64)> {
    let scale = sum(views).map_or(0.0, |s| ff / s);
    let mut v: Vec<(u32, f64)> = views.iter().map(|v| (v.node, v.ff * scale)).collect();
    v.sort_by_key(|&(n, _)| (nodes[n as usize].at, n));
    v
}

/// Capacitors between two lists of nodes in order, so that each node has its value: the list
/// with less left at its node moves on (the north-west corner rule), and both do when what is left
/// differs by rounding only.
fn matched(a: &[(u32, f64)], b: &[(u32, f64)]) -> Vec<(u32, u32, f64)> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let rounding = ROUNDING * (1.0 + a.iter().map(|n| n.1).sum::<f64>());
    let (mut from_a, mut from_b) = (a.iter().copied(), b.iter().copied());
    let (mut at_a, mut at_b) = (from_a.next(), from_b.next());
    while let (Some((na, left_a)), Some((nb, left_b))) = (at_a, at_b) {
        out.push((na, nb, left_a.min(left_b)));
        let rest = left_b - left_a;
        if rest > rounding {
            at_b = Some((nb, rest));
        } else {
            at_b = from_b.next();
        }
        if rest < -rounding {
            at_a = Some((na, -rest));
        } else {
            at_a = from_a.next();
        }
    }
    out
}

/// The node of `to` nearest to the node `node` of `from`, the first of equal ones.
fn nearest(from: &[RcNode], node: u32, to: &[RcNode]) -> u32 {
    let at = from[node as usize].at;
    to.iter()
        .enumerate()
        .min_by_key(|(_, n)| craft_core::geom::manhattan(n.at, at))
        .and_then(|(i, _)| u32::try_from(i).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks when a node loses its value, or rounding makes a capacitor of its own.
    #[test]
    fn matched_nodes_keep_their_sums() {
        // Ten times 0.1 is a rounding below 1.
        let tenths: Vec<(u32, f64)> = (0..10).map(|n| (n, 0.1)).collect();
        let caps = matched(&tenths, &[(0, 1.0), (1, 0.3)]);
        assert_eq!(caps.len(), 10, "{caps:?}");
        let caps = matched(&[(0, 0.5), (1, 0.75)], &[(5, 0.25), (6, 1.0)]);
        assert_eq!(caps, [(0, 5, 0.25), (0, 6, 0.25), (1, 6, 0.75)]);
        let both = matched(&[(0, 0.3), (1, 0.7)], &[(5, 0.1 + 0.2), (6, 0.7)]);
        assert_eq!(both.len(), 2, "{both:?}");
    }
}
