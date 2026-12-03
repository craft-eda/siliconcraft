//! Arrival-driven balancing of AND and XOR supergates (BO4).
//!
//! A supergate is the tree of same-kind gates under a root: it goes down through uncomplemented
//! edges (AND) or any edge (XOR) to gates of the same kind and tag that one reader reads, and
//! stops at the other gates, at inputs, at shared gates and, for AND, at complemented edges. Its
//! leaves are combined again, the two earliest first, so the root is as early as the leaves
//! allow. The network is built anew from the outputs, so the old cone never competes with the
//! new one.
//!
//! Sources:
//! - AND supergates: `Abc_NtkBalance`, `Abc_NodeBalance_rec`, `Abc_NodeBalanceCone_rec`,
//!   `Abc_NodeBalanceFindLeft`, `Abc_NodeBalancePermute` of `src/base/abci/abcBalance.c`,
//!   `Abc_VecObjPushUniqueOrderByLevel` and `Abc_NodeCompareLevelsDecrease` of
//!   `src/base/abc/abcUtil.c`, with the defaults of `Abc_CommandBalance` (`balance`: no
//!   duplication, not selective, levels updated) in `src/base/abcc/abcRewrite.c`; repository
//!   `berkeley-abc/abc`, commit `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69` (the nix pin).
//! - XOR supergates: `collect_leaves_xor_rec`, `insert_node_sorted_xor`, `pick_nodes_xor_fast`
//!   and `find_left_most_at_level` of `include/mockturtle/algorithms/xag_balancing.hpp`;
//!   repository `lsils/mockturtle`, commit `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`.
//!
//! Where ABC and mockturtle agree (sorting by level, the left bound of the equal-level leaves,
//! the search for a gate that exists already, the sorted insertion) one function serves both.
//!
//! Against the recorded rows of `xag_balance` (`tests/data/mt_xag_balance`, AND-only inputs)
//! the port has the same function, size and depth on 9 of 11 rows. Where both references
//! disagree the port follows ABC: `and_heavy_a` has one gate more and `rand_a` one level more
//! than mockturtle, which reads the fanout of the network it changes (see the departures).
//!
//! Departures, each stated:
//! - Arrival times are an input. ABC reads them from a timing manager and the library delay of
//!   a NAND; here they are the levels of the inputs, unit delay when absent
//!   (`Abc_NtkSetNodeLevelsArrival`).
//! - A gate with a nonzero tag is not balanced by the `Xag` entry point ([`balance`]): it is
//!   copied with its operands in order, and no supergate crosses a tag border (a marked region
//!   is left as it is). On a session ([`balance_in`]) the rule is the one of `rewrite` and
//!   `refactor`: balance works inside a region and never across one. A supergate is made of the
//!   gates of one tag, a gate of another tag (or a node a role holds, or an XOR row) is a leaf,
//!   and the gates made keep the tag and the origin of their root, so the region mark is kept.
//!   The recorded rows of the `Xag` path (`tests/it/balance.rs`, a marked region copied as it
//!   is) would change under that rule, so the two entry points differ.
//! - ABC's `-d` (duplicate) and `-s` (selective) are not ported; `update_level` is its `-l`.
//! - The XOR supergate counts the occurrences of a leaf by parity. `xag_balancing.hpp` drops the
//!   third occurrence of a leaf, which changes the function.
//! - Fanouts are those of the input network, as in ABC; mockturtle balances in place and reads
//!   the fanout of the changing network, and guards against a gate of its own cone.
//! - The sort of a tied pair of leaves is stable. ABC's `qsort` need not be.
//!
//! The pass is serial and one walk over the network (a supergate costs its leaves); it keeps
//! arrays of the size of the network because it is a whole-network pass of the reference mode.

use crate::algo::{AigOps, Edit};
use crate::inc::IncAig;
use crate::net::{Gate, Kind, NetError, Xag};
use crate::network::LocalLit;
use crate::network::Network;
use crate::storage::{Prov, Storage};
use crate::strash::{Fold, fold_xor};

/// What the pass reads of the network it balances and builds the new one in: the gates with the
/// operands in the order stored, the readers of each node and the outputs, and the hashed
/// creation of the gates of the result. The network of a result is another one ([`XagNet`]) or
/// the same one ([`InPlace`]: the gates are made above the old ones and the old ones die at the
/// commit).
trait Rebuild {
    fn num_inputs(&self) -> u32;
    /// The node of input `i` in the network that is read.
    fn input_node(&self, i: u32) -> u32;
    /// The literal of input `i` in the network that is made.
    fn input_lit(&self, i: u32) -> LocalLit;
    /// The nodes of the network that is read.
    fn num_nodes(&self) -> usize;
    /// The AND or XOR gate `node` of the network that is read, with its tag.
    fn gate(&self, node: u32) -> Option<Gate>;
    /// The tag and the origin of the gates made for the old node.
    fn prov(&self, node: u32) -> Prov;
    /// A node that a supergate does not go through: a role holds it.
    fn is_boundary(&self, node: u32) -> bool;
    /// A gate that is copied with its operands in order and not balanced.
    fn frozen(&self, g: &Gate) -> bool;
    fn outputs(&self) -> Vec<LocalLit>;
    /// The readers of each node: gate operands and outputs, one per edge.
    fn reads(&self) -> Vec<u32>;
    fn and(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit;
    fn xor(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit;
    fn has_and(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit>;
    fn has_xor(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit>;
    /// The level of a node of the network that is made (an input at its arrival).
    fn level(&self, l: LocalLit) -> u32;
}

/// The balance of an [`Xag`] into a new one: a gate of a marked region (a tag) is copied.
struct XagNet<'a> {
    src: &'a Xag,
    out: Xag,
    /// The level of each node of `out`.
    lvl: Vec<u32>,
}

impl<'a> XagNet<'a> {
    fn new(src: &'a Xag, arrivals: &[u32]) -> XagNet<'a> {
        let mut lvl = vec![0u32];
        lvl.extend_from_slice(arrivals);
        XagNet {
            src,
            out: Xag::new(src.num_inputs()),
            lvl,
        }
    }

    /// Levels of the gates made since the last call.
    fn sync(&mut self) {
        while self.lvl.len() < self.out.num_nodes() as usize {
            let n = u32::try_from(self.lvl.len()).unwrap_or(u32::MAX);
            let l = self.out.gate(n).map_or(0, |g| {
                1 + g
                    .fanins
                    .iter()
                    .map(|f| self.lvl[f.node() as usize])
                    .max()
                    .unwrap_or(0)
            });
            self.lvl.push(l);
        }
    }
}

impl Rebuild for XagNet<'_> {
    fn num_inputs(&self) -> u32 {
        Xag::num_inputs(self.src)
    }
    fn input_node(&self, i: u32) -> u32 {
        1 + i
    }
    fn input_lit(&self, i: u32) -> LocalLit {
        self.out.input(i)
    }
    fn num_nodes(&self) -> usize {
        Xag::num_nodes(self.src) as usize
    }
    fn gate(&self, node: u32) -> Option<Gate> {
        Xag::gate(self.src, node).copied()
    }
    fn prov(&self, node: u32) -> Prov {
        Prov {
            tag: self.gate(node).map_or(0, |g| g.tag),
            origin: 0,
        }
    }
    fn is_boundary(&self, _node: u32) -> bool {
        false
    }
    fn frozen(&self, g: &Gate) -> bool {
        g.tag != 0
    }
    fn outputs(&self) -> Vec<LocalLit> {
        Xag::outputs(self.src).to_vec()
    }
    fn reads(&self) -> Vec<u32> {
        let mut reads = vec![0u32; Xag::num_nodes(self.src) as usize];
        for (_, g) in self.src.gates() {
            for f in g.fanins {
                reads[f.node() as usize] += 1;
            }
        }
        for o in Xag::outputs(self.src) {
            reads[o.node() as usize] += 1;
        }
        reads
    }
    fn and(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        let l = self.out.and_tagged(a, b, prov.tag);
        self.sync();
        l
    }
    fn xor(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        let l = self.out.xor_tagged(a, b, prov.tag);
        self.sync();
        l
    }
    fn has_and(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        self.out.has_and(a, b, tag)
    }
    fn has_xor(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        self.out.has_xor(a, b, tag)
    }
    fn level(&self, l: LocalLit) -> u32 {
        self.lvl[l.node() as usize]
    }
}

/// The balance of a [`Storage`] in the one network ([`Edit::begin_rebuild`]): the operands are
/// read in the order stored, the readers of a node are its fanouts, the gates are made above
/// the old ones, in the tag and with the origin of the root they stand for, and an XOR row of a
/// session is copied (its operands are balanced, the row is made again over their images).
struct InPlace<'a, S: Storage> {
    s: &'a mut S,
    /// The readers of each old node, taken before the outputs leave the lists.
    reads: Vec<u32>,
    outs: Vec<LocalLit>,
    /// The first node the rebuild makes.
    first: u32,
}

impl<'a, S: Storage> InPlace<'a, S> {
    fn start(s: &'a mut S) -> InPlace<'a, S> {
        let reads = (0..s.num_ids())
            .map(|n| u32::try_from(s.num_fanouts(n)).unwrap_or(u32::MAX))
            .collect();
        let outs = (0..s.num_outputs()).map(|k| s.output(k)).collect();
        let first = s.begin_rebuild();
        InPlace {
            s,
            reads,
            outs,
            first,
        }
    }
}

impl<S: Storage> Rebuild for InPlace<'_, S> {
    fn num_inputs(&self) -> u32 {
        Network::num_inputs(self.s)
    }
    fn input_node(&self, i: u32) -> u32 {
        Storage::input_node(self.s, i)
    }
    fn input_lit(&self, i: u32) -> LocalLit {
        self.s.input(i)
    }
    fn num_nodes(&self) -> usize {
        self.first as usize
    }
    fn gate(&self, node: u32) -> Option<Gate> {
        self.s.gate_of(node)
    }
    fn prov(&self, node: u32) -> Prov {
        if self.s.aux().faults.rebuild_tag_lost {
            return Prov::default();
        }
        self.s.prov(node)
    }
    fn is_boundary(&self, node: u32) -> bool {
        !self.s.aux().faults.balance_pins_not_boundary && crate::algo::is_pinned(self.s, node)
    }
    fn frozen(&self, g: &Gate) -> bool {
        g.kind == Kind::Xor
    }
    fn outputs(&self) -> Vec<LocalLit> {
        self.outs.clone()
    }
    fn reads(&self) -> Vec<u32> {
        self.reads.clone()
    }
    fn and(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        self.s.and_prov(a, b, prov)
    }
    fn xor(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        self.s.xor_prov(a, b, prov)
    }
    fn has_and(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        self.s.and_lookup_in(a, b, tag)
    }
    fn has_xor(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        match fold_xor(a, b, tag) {
            Fold::Lit(l) => Some(l),
            Fold::Gate { key, flip } => self.s.hash_lookup(&key).map(|l| l.not_if(flip)),
        }
    }
    fn level(&self, l: LocalLit) -> u32 {
        self.s.level(l.node())
    }
}

/// The parameters of [`balance`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BalanceParams {
    /// Pair a leaf only with leaves of its own level, which keeps the level of the root (`-l`
    /// of ABC `balance`, on by default; `minimize_levels` of mockturtle). Off, the last two
    /// leaves are paired unless a gate that exists already can be shared with any other leaf.
    pub update_level: bool,
}

impl Default for BalanceParams {
    fn default() -> BalanceParams {
        BalanceParams { update_level: true }
    }
}

/// The most leaves of an AND supergate (`Vec_PtrSize(vSuper) > 10000` of ABC).
const MAX_AND_LEAVES: usize = 10_000;

fn check_arrivals(xag: &Xag, arrivals: Option<&[u32]>) -> Result<Vec<u32>, NetError> {
    match arrivals {
        None => Ok(vec![0; xag.num_inputs() as usize]),
        Some(a) if a.len() == xag.num_inputs() as usize => Ok(a.to_vec()),
        Some(a) => Err(NetError(format!(
            "{} arrival times for {} inputs",
            a.len(),
            xag.num_inputs()
        ))),
    }
}

/// The level of every node: the constant 0, an input its arrival (0 when `arrivals` is `None`),
/// a gate one more than its latest operand.
///
/// # Errors
/// An arrival list that is not one entry per input.
pub fn levels(xag: &Xag, arrivals: Option<&[u32]>) -> Result<Vec<u32>, NetError> {
    let mut lvl = vec![0u32];
    lvl.extend(check_arrivals(xag, arrivals)?);
    for (_, g) in xag.gates() {
        let l = g.fanins.iter().map(|f| lvl[f.node() as usize]).max();
        lvl.push(1 + l.unwrap_or(0));
    }
    Ok(lvl)
}

/// The level of the latest output.
///
/// # Errors
/// As [`levels`].
pub fn depth(xag: &Xag, arrivals: Option<&[u32]>) -> Result<u32, NetError> {
    let lvl = levels(xag, arrivals)?;
    Ok(xag
        .outputs()
        .iter()
        .map(|o| lvl[o.node() as usize])
        .max()
        .unwrap_or(0))
}

/// Balances every AND and XOR supergate of `src` by arrival (see the module text). `arrivals`
/// is one level per input, `None` for unit delay with every input at 0. The result holds only
/// what an output reads.
///
/// # Errors
/// An arrival list that is not one entry per input.
pub fn balance(
    src: &Xag,
    arrivals: Option<&[u32]>,
    params: BalanceParams,
) -> Result<Xag, NetError> {
    let arrivals = check_arrivals(src, arrivals)?;
    let src = src.cleanup_dangling();
    Ok(balanced(&src, &arrivals, params).cleanup_dangling())
}

/// [`balance_in`] on a copy of the network of ABC in memory, as `Abc_NtkBalance` runs it: the
/// operands are read in the order stored, the readers of a node are its fanouts, and the result
/// keeps the order in which its nodes were made (the nodes no output reads are left out, the
/// others keep their relative order, as after `Abc_AigCleanup`).
#[must_use]
pub fn balance_net(src: &IncAig, params: BalanceParams) -> IncAig {
    let mut a = src.clone();
    balance_in(&mut a, params);
    a
}

/// `Abc_NtkBalance` on any [`Storage`], in place: the one copy of the port, run on an `IncAig` or
/// on the session of a Bit IR module ([`crate::BitNet`]). The first step is `Abc_AigCleanup` as
/// in the other commands of the node ports; then the network is rebuilt in the one body
/// ([`Edit::begin_rebuild`]): the duplication starts at the outputs, then the nodes a role
/// holds in the order of the pins, so an unread pinned node gets an image too. A supergate does
/// not go through a pinned node or a node of another region tag (they are its leaves), the gates
/// made take the tag and the origin of their root, an XOR row is a leaf that is copied over the
/// images of its operands, and the role of a pinned node moves to its image. The ids that
/// result are the gates in the order they were made ([`Edit::commit_rebuild`]), as
/// `Abc_NtkBalance` hands them on. On an `IncAig` there are no roles, tags or XOR rows, so none
/// of this changes its result.
///
/// The walk is serial and one pass over the nodes (a supergate costs its leaves); the arrays are
/// of the size of the network that is read.
pub fn balance_in<S: Storage>(s: &mut S, params: BalanceParams) {
    // `Abc_AigCleanup`, the first step of the command
    s.cleanup();
    let pins: Vec<u32> = s
        .pinned_nodes()
        .into_iter()
        .filter(|&p| s.is_live(p))
        .collect();
    let pin_roots = !s.aux().faults.rebuild_pins_not_roots;
    let mut net = InPlace::start(s);
    let (first, outs) = (net.first, net.outputs());
    let image = {
        let mut run = Run::new(&mut net, params);
        for &o in &outs {
            run.balance_from(o.node());
        }
        if pin_roots {
            for &p in &pins {
                run.balance_from(p);
            }
        }
        run.copy
    };
    s.finish_rebuild(first, &image, &pins);
}

/// The balanced network as made, with the gates nothing reads still in it.
fn balanced(src: &Xag, arrivals: &[u32], params: BalanceParams) -> Xag {
    let mut net = XagNet::new(src, arrivals);
    let outs = net.outputs();
    let copy = {
        let mut run = Run::new(&mut net, params);
        for &o in &outs {
            run.balance_from(o.node());
        }
        run.copy
    };
    for &o in &outs {
        let l = copy[o.node() as usize].unwrap_or(LocalLit::FALSE);
        net.out.add_output(l.not_if(o.is_compl()));
    }
    net.out
}

/// A supergate waiting for the new literals of its leaves.
struct Frame {
    node: u32,
    kind: Kind,
    /// The tag and the origin of the gates made for it.
    prov: Prov,
    /// Copied as it is: a gate of a marked region, an XOR row of a session.
    frozen: bool,
    /// The leaves: old literals, each replaced by its new literal when it is done.
    leaves: Vec<LocalLit>,
    next: usize,
    /// The complement of the XOR cone.
    polarity: bool,
}

struct Run<'a, N: Rebuild> {
    net: &'a mut N,
    /// The readers of each node of the network that is read: gate operands and outputs.
    reads: Vec<u32>,
    /// The literal of each node of the network that is read, in the one that is made, once it is
    /// done.
    copy: Vec<Option<LocalLit>>,
    update_level: bool,
    /// Scratch of the leaf collection: the generation that visited a node, the polarity of the
    /// leaf and (XOR) the parity of its occurrences.
    stamp: Vec<u32>,
    seen_compl: Vec<bool>,
    odd: Vec<bool>,
    generation: u32,
}

impl<'a, N: Rebuild> Run<'a, N> {
    fn new(net: &'a mut N, params: BalanceParams) -> Run<'a, N> {
        let n = net.num_nodes();
        let mut copy = vec![None; n];
        copy[0] = Some(LocalLit::FALSE);
        for i in 0..net.num_inputs() {
            copy[net.input_node(i) as usize] = Some(net.input_lit(i));
        }
        let reads = net.reads();
        Run {
            net,
            reads,
            copy,
            update_level: params.update_level,
            stamp: vec![0; n],
            seen_compl: vec![false; n],
            odd: vec![false; n],
            generation: 0,
        }
    }

    /// `Abc_NodeBalance_rec` without the recursion: the leaves of a supergate are done in order,
    /// each before the next, so the gates are made in the order of ABC.
    fn balance_from(&mut self, root: u32) {
        if self.copy[root as usize].is_some() {
            return;
        }
        let mut stack: Vec<Frame> = Vec::new();
        match self.frame(root) {
            Ok(f) => stack.push(f),
            Err(l) => {
                self.copy[root as usize] = Some(l);
                return;
            }
        }
        while let Some(top) = stack.len().checked_sub(1) {
            let (next, len) = (stack[top].next, stack[top].leaves.len());
            if next < len {
                let leaf = stack[top].leaves[next];
                let child = leaf.node();
                if let Some(c) = self.copy[child as usize] {
                    stack[top].leaves[next] = c.not_if(leaf.is_compl());
                    stack[top].next += 1;
                } else {
                    match self.frame(child) {
                        Ok(f) => stack.push(f),
                        Err(l) => self.copy[child as usize] = Some(l),
                    }
                }
            } else if let Some(f) = stack.pop() {
                let l = self.finish(f.kind, f.prov, f.frozen, f.leaves, f.polarity);
                self.copy[f.node as usize] = Some(l);
            }
        }
    }

    /// The supergate of `n`, or the literal when it is a constant already.
    fn frame(&mut self, n: u32) -> Result<Frame, LocalLit> {
        let Some(g) = self.net.gate(n) else {
            return Err(LocalLit::new(n, false));
        };
        let mut frame = Frame {
            node: n,
            kind: g.kind,
            prov: self.net.prov(n),
            frozen: self.net.frozen(&g),
            leaves: g.fanins.to_vec(),
            next: 0,
            polarity: false,
        };
        if frame.frozen {
            return Ok(frame);
        }
        match g.kind {
            Kind::And => {
                frame.leaves = self.collect_and(n, g.tag).ok_or(LocalLit::FALSE)?;
            }
            Kind::Xor => {
                let (leaves, polarity) = self.collect_xor(n, g.tag);
                frame.leaves = leaves;
                frame.polarity = polarity;
            }
        }
        Ok(frame)
    }

    fn next_generation(&mut self) {
        self.generation += 1;
    }

    fn is_gate_of(&self, n: u32, kind: Kind, tag: u32) -> bool {
        self.net
            .gate(n)
            .is_some_and(|g| g.kind == kind && g.tag == tag)
    }

    /// `Abc_NodeBalanceCone_rec`: the leaves of the AND supergate of `root` in depth-first
    /// order, `None` when a leaf comes in both polarities (the constant 0). A leaf that comes
    /// twice in one polarity is kept once.
    fn collect_and(&mut self, root: u32, tag: u32) -> Option<Vec<LocalLit>> {
        self.next_generation();
        let mut leaves: Vec<LocalLit> = Vec::new();
        let mut work = vec![(LocalLit::new(root, false), true)];
        while let Some((f, first)) = work.pop() {
            let n = f.node() as usize;
            if self.stamp[n] == self.generation {
                if self.seen_compl[n] == f.is_compl() {
                    continue;
                }
                return None;
            }
            let is_leaf = !first
                && (f.is_compl()
                    || !self.is_gate_of(f.node(), Kind::And, tag)
                    || self.reads[n] > 1
                    || self.net.is_boundary(f.node())
                    || leaves.len() > MAX_AND_LEAVES);
            if is_leaf {
                leaves.push(f);
                self.stamp[n] = self.generation;
                self.seen_compl[n] = f.is_compl();
                continue;
            }
            let Some(g) = self.net.gate(f.node()) else {
                continue;
            };
            work.push((g.fanins[1], false));
            work.push((g.fanins[0], false));
        }
        Some(leaves)
    }

    /// `collect_leaves_xor_rec`: the leaves of the XOR supergate of `root` as plain nodes in
    /// depth-first order, and the complement of the cone. A leaf that comes an even number of
    /// times is gone (`a ^ a = 0`).
    fn collect_xor(&mut self, root: u32, tag: u32) -> (Vec<LocalLit>, bool) {
        self.next_generation();
        let mut leaves: Vec<LocalLit> = Vec::new();
        let mut polarity = false;
        let mut work = vec![(LocalLit::new(root, false), true)];
        while let Some((f, first)) = work.pop() {
            let n = f.node() as usize;
            if !first {
                polarity ^= f.is_compl();
            }
            if self.stamp[n] == self.generation {
                self.odd[n] = !self.odd[n];
                continue;
            }
            let is_leaf =
                !first && (!self.is_gate_of(f.node(), Kind::Xor, tag) || self.reads[n] > 1);
            if is_leaf {
                leaves.push(LocalLit::new(f.node(), false));
                self.stamp[n] = self.generation;
                self.odd[n] = true;
                continue;
            }
            let Some(g) = self.net.gate(f.node()) else {
                continue;
            };
            work.push((g.fanins[1], false));
            work.push((g.fanins[0], false));
        }
        leaves.retain(|l| self.odd[l.node() as usize]);
        (leaves, polarity)
    }

    fn finish(
        &mut self,
        kind: Kind,
        prov: Prov,
        frozen: bool,
        leaves: Vec<LocalLit>,
        polarity: bool,
    ) -> LocalLit {
        if frozen {
            let (a, b) = (leaves[0], leaves[1]);
            match kind {
                Kind::And => self.net.and(a, b, prov),
                Kind::Xor => self.net.xor(a, b, prov),
            }
        } else {
            match kind {
                Kind::And => self.build_and(leaves, prov),
                Kind::Xor => self.build_xor(leaves, polarity, prov),
            }
        }
    }

    /// The level of a literal of the network that is made.
    fn level(&self, l: LocalLit) -> u32 {
        self.net.level(l)
    }

    /// `Abc_NodeBalanceFindLeft`: the first index of the leaves at the level of the one before
    /// the last (the leaves are in decreasing level).
    fn find_left(&self, v: &[LocalLit]) -> usize {
        if v.len() < 3 {
            return 0;
        }
        let mut c = v.len() - 2;
        let at = self.level(v[c]);
        while c > 0 && self.level(v[c - 1]) == at {
            c -= 1;
        }
        c
    }

    /// `Abc_NodeBalancePermute`, `pick_nodes_*_fast`: move to the second place from the end the
    /// first leaf (from the right, not left of `left`) that the last leaf already forms a gate
    /// with in the network that is made, so the gate is shared.
    fn permute(&self, v: &mut [LocalLit], left: usize, tag: u32, xor: bool) {
        let right = v.len() - 2;
        if left >= right {
            return;
        }
        let (n1, n2) = (v[right + 1], v[right]);
        for i in (left..=right).rev() {
            let n3 = v[i];
            let found = if xor {
                self.net.has_xor(n1, n3, tag)
            } else {
                self.net.has_and(n1, n3, tag)
            };
            if found.is_some() {
                if n3 != n2 {
                    v[i] = n2;
                    v[right] = n3;
                }
                return;
            }
        }
    }

    /// Moves the last leaf left past every leaf that is earlier than it
    /// (`Abc_VecObjPushUniqueOrderByLevel`, `insert_node_sorted_and`).
    fn bubble(&self, v: &mut [LocalLit]) {
        for i in (1..v.len()).rev() {
            if self.level(v[i]) <= self.level(v[i - 1]) {
                break;
            }
            v.swap(i, i - 1);
        }
    }

    fn build_and(&mut self, mut v: Vec<LocalLit>, prov: Prov) -> LocalLit {
        // Decreasing level, then decreasing node number (`Abc_NodeCompareLevelsDecrease`).
        v.sort_by_key(|a| std::cmp::Reverse((self.level(*a), a.node())));
        while v.len() > 1 {
            let left = if self.update_level {
                self.find_left(&v)
            } else {
                0
            };
            self.permute(&mut v, left, prov.tag, false);
            let (Some(p1), Some(p2)) = (v.pop(), v.pop()) else {
                break;
            };
            let n = self.net.and(p1, p2, prov);
            if !v.contains(&n) {
                v.push(n);
                self.bubble(&mut v);
            }
        }
        v.first().copied().unwrap_or(LocalLit::TRUE)
    }

    fn build_xor(&mut self, mut v: Vec<LocalLit>, mut polarity: bool, prov: Prov) -> LocalLit {
        // Decreasing level; equal levels keep the order of the walk (`std::stable_sort`).
        v.sort_by_key(|a| std::cmp::Reverse(self.level(*a)));
        while v.len() > 1 {
            let left = if self.update_level {
                self.find_left(&v)
            } else {
                0
            };
            self.permute(&mut v, left, prov.tag, true);
            let (Some(p1), Some(p2)) = (v.pop(), v.pop()) else {
                break;
            };
            let n = self.net.xor(p1, p2, prov);
            // `insert_node_sorted_xor`: a leaf of the same node cancels with it.
            if let Some(at) = v.iter().position(|l| l.node() == n.node()) {
                polarity ^= n.is_compl() ^ v[at].is_compl();
                v.remove(at);
            } else {
                v.push(n);
                self.bubble(&mut v);
            }
        }
        v.first().map_or(LocalLit::FALSE, |&l| l).not_if(polarity)
    }
}
