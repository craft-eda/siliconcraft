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
    /// By the other net, then by node, so that a pair of nets has its couplings in one place.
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
    pub(crate) fn new(mut all: Vec<Coupling>, count: usize, keep: Keep) -> Self {
        match keep {
            Keep::Nodes => {
                all.sort_unstable_by_key(|c| (c.net, c.node));
                all.shrink_to_fit();
                Self::ByNode(all)
            }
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

/// The name of a net as text: a bus bit has its bit in brackets after the name.
#[must_use]
pub fn net_label(d: &Design, net: NetId) -> String {
    match d.nets.bit_of(net) {
        Some(bit) => format!("{}[{bit}]", d.net_name(net)),
        None => d.net_name(net).to_string(),
    }
}

fn sum(view: &[Coupling]) -> Option<f64> {
    let s: f64 = view.iter().map(|v| v.ff).sum();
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
    /// This holds all networks at once. A writer takes them from [`Extraction::coupled_nets`] one after the other.
    ///
    /// # Errors
    /// As [`Extraction::coupled_nets`].
    pub fn coupled(&self) -> Result<Vec<(NetId, RcNet)>, Diagnostic> {
        let of = self.coupled_nets()?;
        try_map_costed(
            &self.nets,
            |n| n.rc.nodes.len() as u64,
            |i, n| Ok((n.net, of.net(i))),
        )
    }

    /// The same networks, each made when it is asked for. Beside the extraction this keeps 4 bytes for each
    /// coupling of a net to another one that has a network, and 12 while it is made.
    ///
    /// # Errors
    /// `EXT0132` when the couplings by node were not kept, and `KRN0007` when the nets have more than
    /// `u32::MAX` couplings to other nets, each net counted once for each other.
    pub fn coupled_nets(&self) -> Result<CoupledNets<'_>, Diagnostic> {
        let lists = self
            .nets
            .iter()
            .map(|n| n.couplings.by_node())
            .collect::<Result<Vec<_>, _>>()?;
        let parts = |n: &CoupledNet| n.rc.nodes.len() + n.rc.res.len() + n.rc.gnd.len();
        let mut costs: Vec<u64> = self.nets.iter().map(|n| parts(n) as u64).collect();
        let mut all = Vec::new();
        for (i, list) in (0_u32..).zip(&lists) {
            costs[i as usize] += list.len() as u64;
            for same in list.chunk_by(|x, y| x.net == y.net) {
                if let Some(other) = self.at(same[0].net) {
                    costs[other] += same.len() as u64;
                    all.push((u32::try_from(other).unwrap_or(u32::MAX), i));
                }
            }
        }
        Ok(CoupledNets {
            of: self,
            lists,
            costs,
            seen_by: csr_from_pairs(self.nets.len(), &all)?,
        })
    }

    /// Where a net is in the list, if it has a network.
    fn at(&self, net: NetId) -> Option<usize> {
        self.nets.binary_search_by_key(&net, |n| n.net).ok()
    }
}

/// The networks with their coupling capacitors, one at a time ([`Extraction::coupled_nets`]).
pub struct CoupledNets<'a> {
    of: &'a Extraction,
    /// The couplings of each net as its own wires see them, by other net.
    lists: Vec<&'a [Coupling]>,
    /// See [`CoupledNets::cost`].
    costs: Vec<u64>,
    /// For each net those that have a coupling to it, in order.
    seen_by: Csr<u32>,
}

impl CoupledNets<'_> {
    /// At most how many nodes, resistors and capacitors the network of the net with this index has: two views of a pair
    /// of nets give as many capacitors as both have nodes, at most.
    #[must_use]
    pub fn cost(&self, i: usize) -> u64 {
        self.costs[i]
    }

    /// The network of the net with this index in [`Extraction::nets`].
    ///
    /// A pair of nets is worked out for each of the two by itself, and both have the same capacitors to the last
    /// bit: they come from the two views in the same roles, the lower net first, whichever of the two is asked
    /// for, and from nothing else. So it does not matter in which order or on which thread the nets are made.
    #[must_use]
    pub fn net(&self, i: usize) -> RcNet {
        let (own, nets) = (&self.of.nets[i], &self.of.nets);
        let mut rc = own.rc.clone();
        let mut couple = Vec::new();
        // All nets that the net sees, or that see it, each once and in order.
        let seen = self.lists[i].chunk_by(|x, y| x.net == y.net);
        let mut others: Vec<NetId> = seen.map(|c| c[0].net).collect();
        others.extend(self.seen_by.row(i).iter().map(|&k| nets[k as usize].net));
        others.sort_unstable();
        others.dedup();
        for other in others {
            let k = self.of.at(other);
            let is_lower = own.net < other;
            let (low, high) = if is_lower {
                ((own.net, Some(i)), (other, k))
            } else {
                ((other, k), (own.net, Some(i)))
            };
            for (a, b, ff) in self.pair(low, high) {
                let (here, there) = if is_lower { (a, b) } else { (b, a) };
                if k.is_some() {
                    couple.push((here, other, there, ff));
                } else {
                    rc.gnd[here as usize] += ff;
                }
            }
        }
        couple.sort_by_key(|c| (c.0, c.1, c.2));
        rc.couple = couple;
        for g in rc.gnd.iter_mut().filter(|g| **g < ROUNDING) {
            *g = 0.0;
        }
        rc
    }

    /// What one net has to another, by node.
    fn view(&self, from: Option<usize>, to: NetId) -> &[Coupling] {
        let Some(list) = from.map(|i| self.lists[i]) else {
            return &[];
        };
        let begin = list.partition_point(|c| c.net < to);
        let count = list[begin..].partition_point(|c| c.net == to);
        &list[begin..begin + count]
    }

    /// The capacitors of a pair of nets, the lower one first: a node on each of them and the value. A net without a
    /// network has the node 0.
    fn pair(
        &self,
        (a, ia): (NetId, Option<usize>),
        (b, ib): (NetId, Option<usize>),
    ) -> Vec<(u32, u32, f64)> {
        let (va, vb) = (self.view(ia, b), self.view(ib, a));
        let (Some(ia), Some(ib)) = (ia, ib) else {
            // Only one net has a network, so there is one view.
            let only = va.iter().map(|c| (c.node, 0, c.ff));
            return only.chain(vb.iter().map(|c| (0, c.node, c.ff))).collect();
        };
        let ff = pair_value(sum(va), sum(vb));
        let [ra, rb] = [ia, ib].map(|i| self.of.nets[i].rc.nodes.as_slice());
        match (va.is_empty(), vb.is_empty()) {
            (false, false) => matched(&spread(va, ra, ff), &spread(vb, rb, ff)),
            (_, true) => va
                .iter()
                .map(|c| (c.node, nearest(ra, c.node, rb), c.ff))
                .collect(),
            (true, _) => vb
                .iter()
                .map(|c| (nearest(rb, c.node, ra), c.node, c.ff))
                .collect(),
        }
    }
}

/// The nodes of a view in the order of their place, scaled so that they add up to `ff`.
fn spread(view: &[Coupling], nodes: &[RcNode], ff: f64) -> Vec<(u32, f64)> {
    let scale = sum(view).map_or(0.0, |s| ff / s);
    let mut v: Vec<(u32, f64)> = view.iter().map(|c| (c.node, c.ff * scale)).collect();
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
    /// A design's worth of made-up networks: each net has nodes on a small grid, so that some lie at one place, and couplings
    /// to nets before and after it, to itself never, and to supply nets without a network. Some are seen from one side only.
    fn made_up(count: u32, mut state: u32) -> Extraction {
        let mut next = |n: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) % n
        };
        let mut nets = Vec::new();
        for i in 0..count {
            let nodes: Vec<RcNode> = (0..=next(5))
                .map(|_| RcNode {
                    at: craft_core::geom::Point {
                        x: i32::try_from(next(4)).unwrap(),
                        y: i32::try_from(next(3)).unwrap(),
                    },
                    layer: None,
                    pin: None,
                })
                .collect();
            let mut all: BTreeMap<(u32, NetId), f64> = BTreeMap::new();
            for _ in 0..next(12) {
                // Even nets have a network, the others are supplies.
                let other = NetId::new(next(2 * count));
                if other != NetId::new(2 * i) {
                    let node = next(u32::try_from(nodes.len()).unwrap());
                    all.insert((node, other), f64::from(1 + next(1000)) * 0.001_37);
                }
            }
            let gnd = nodes.iter().map(|_| f64::from(next(3)) * 3e-13).collect();
            let all = all
                .into_iter()
                .map(|((node, net), ff)| Coupling { node, net, ff });
            nets.push(CoupledNet {
                net: NetId::new(2 * i),
                couplings: Couplings::new(all.collect(), nodes.len(), Keep::Nodes),
                rc: RcNet {
                    gnd,
                    nodes,
                    ..RcNet::default()
                },
            });
        }
        Extraction {
            nets,
            coverage: Vec::new(),
            lacks: Lacks::default(),
            too_small: 0,
            diags: Vec::new(),
        }
    }

    /// The plain way: every pair of nets once, its capacitors put into both networks, and then each network in order.
    fn plain(e: &Extraction) -> Vec<(NetId, RcNet)> {
        let mut pairs: BTreeMap<(NetId, NetId), [Vec<Coupling>; 2]> = BTreeMap::new();
        for n in &e.nets {
            for c in n.couplings.by_node().unwrap() {
                let is_high = c.net < n.net;
                let key = (c.net.min(n.net), c.net.max(n.net));
                pairs.entry(key).or_default()[usize::from(is_high)].push(*c);
            }
        }
        let mut out: Vec<(NetId, RcNet)> = e.nets.iter().map(|n| (n.net, n.rc.clone())).collect();
        for ((a, b), [va, vb]) in pairs {
            let ff = pair_value(sum(&va), sum(&vb));
            let (Some(ia), Some(ib)) = (e.at(a), e.at(b)) else {
                for (i, view) in [(e.at(a), va), (e.at(b), vb)] {
                    for c in view {
                        out[i.unwrap()].1.gnd[c.node as usize] += c.ff;
                    }
                }
                continue;
            };
            let (ra, rb) = (&e.nets[ia].rc.nodes, &e.nets[ib].rc.nodes);
            let caps = if vb.is_empty() {
                va.iter()
                    .map(|c| (c.node, nearest(ra, c.node, rb), c.ff))
                    .collect()
            } else if va.is_empty() {
                vb.iter()
                    .map(|c| (nearest(rb, c.node, ra), c.node, c.ff))
                    .collect()
            } else {
                matched(&spread(&va, ra, ff), &spread(&vb, rb, ff))
            };
            for (x, y, ff) in caps {
                out[ia].1.couple.push((x, b, y, ff));
                out[ib].1.couple.push((y, a, x, ff));
            }
        }
        for (_, rc) in &mut out {
            rc.couple.sort_by_key(|c| (c.0, c.1, c.2));
            for g in rc.gnd.iter_mut().filter(|g| **g < ROUNDING) {
                *g = 0.0;
            }
        }
        out
    }

    /// A network that is made by itself has the bits of one that is made with all others, and both nets of a pair have
    /// the same capacitors.
    #[test]
    fn a_net_by_itself_is_that_of_the_whole() {
        let mut count = 0;
        for seed in 0..200 {
            let e = made_up(12, seed);
            let wanted = plain(&e);
            let of = e.coupled_nets().unwrap();
            // In no order, as the threads take them.
            for i in (0..e.nets.len()).rev() {
                let rc = of.net(i);
                let parts = rc.nodes.len() + rc.res.len() + rc.gnd.len() + rc.couple.len();
                assert!(of.cost(i) >= parts as u64, "{seed} {i}: {parts}");
                assert_eq!(
                    format!("{rc:?}"),
                    format!("{:?}", wanted[i].1),
                    "{seed} {i}"
                );
            }
            assert_eq!(format!("{:?}", e.coupled().unwrap()), format!("{wanted:?}"));
            for (net, rc) in &wanted {
                for &(node, other, there, ff) in &rc.couple {
                    let back = &wanted[e.at(other).unwrap()].1.couple;
                    assert!(
                        back.contains(&(there, *net, node, ff)),
                        "{seed} {net:?} {other:?}"
                    );
                    count += 1;
                }
            }
        }
        assert!(count > 5000, "{count}");
    }
}
