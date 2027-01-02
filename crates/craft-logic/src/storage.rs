//! What a mutable network stores: the one trait ([`Storage`]) that the algorithms of
//! [`crate::algo`] are written over, and the per-node state they keep beside it ([`Aux`]).
//!
//! A storage owns the gates, the ordered fanout lists, the table of the gates, the output slots
//! and the inputs. It does not know any algorithm: hashed creation, replace, delete, levels,
//! MFFC, traversal ids, renumbering, rebuilds and the Aig package are written once over this
//! trait. The arrays of levels, marks, traversal ids and the worklists are the [`Aux`] that the
//! storage holds and hands out.
//!
//! The ids are dense and the storage's own: the constant is id 0, the inputs and the gates have
//! the others. Outputs are not ids; they are slots ([`OutSlot`]) that read a literal and are
//! readers in the fanout lists ([`Reader::Out`]). Where the inputs sit is the storage's choice
//! ([`Storage::input_node`]); an `IncAig` keeps them at ids `1..=n`, a
//! session of the Bit IR has them where its cut points are.
//!
//! The states of a node that only the Aig package makes ([`Special`]: buffer, floating, dead) are
//! rare.
//!
//! Source of the semantics: ABC `src/base/abc/abcAig.c`, `abcFanio.c`, `src/aig/aig` (see
//! [`crate::algo`]), `YosysHQ/abc` at `6c5104934c90eb3cdef9ea063318f7588908a185` and
//! `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.

use crate::frozen::Frozen;
use crate::net::Kind;
use crate::network::{Fanouts, Hashed, LocalLit, OutSlot, Reader};
use crate::strash::StrashKey;

/// What a node is, as the algorithms read it. The algorithms of [`crate::algo`] work on AND
/// networks: a gate of another kind is not an [`Obj::And`] and they leave it alone.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Obj {
    /// The constant 0 (id 0).
    Const,
    /// An input.
    Input,
    /// An AND node with its fanins, `fanin0` the lower node.
    And([LocalLit; 2]),
    /// A buffer of the Aig package mode (`AIG_OBJ_BUF`): it stands for its driver until the
    /// buffers are propagated.
    Buf(LocalLit),
    /// An object that lost its fanins and waits to be connected again or deleted (the old node
    /// in `Aig_ObjReplace`); `buf` says whether it was a buffer.
    Float {
        /// Whether the object was a buffer.
        buf: bool,
    },
    /// A deleted node.
    Dead,
}

/// A state of a node that is not a gate: set by [`Storage::set_state`]. A node of a session that
/// is in one of these states has it in its entry.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Special {
    /// A buffer of its driver.
    Buf(LocalLit),
    /// Disconnected, waiting; `buf` says whether it was a buffer.
    Float {
        /// Whether the node was a buffer.
        buf: bool,
    },
    /// Deleted.
    Dead,
}

/// Where a gate comes from and which region it hashes in.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Prov {
    /// The region tag: gates with different tags never merge.
    pub tag: u32,
    /// What the node stands for in the network it was made from (a row of the Bit IR); 0 for none.
    pub origin: u32,
    /// The frozen classes of the node this one stands for ([`crate::frozen`]): a gate made with
    /// them is made fresh (no fold, no lookup), is not put in the table, and is frozen itself.
    pub frozen: u8,
}

/// Faults for the tests of the invariants of the edits: a test turns one on and sees its checks
/// fail. All are off by default; each costs one read of a flag where it is checked.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each fault is its own independent switch of the tests"
)]
pub struct Faults {
    /// A node that holds a role reference ([`Storage::pinned`]) is deleted like any other (only the
    /// guards of the delete paths are off; the references still move with a replacement).
    pub ignore_pins: bool,
    /// A replacement leaves the role references on the old node (`note_replace` of a session).
    pub pins_not_moved: bool,
    /// `replace` leaves the readers that are not ANDs (XOR rows) as they are, as before
    /// [`Storage::replace_in_other`].
    pub xor_readers_skipped: bool,
    /// An XOR reader that hits a gate in the table takes the gate without the complement of the
    /// fold ([`Storage::replace_in_other`]).
    pub xor_hit_flip_lost: bool,
    /// An XOR reader whose new key is not in the table and has a complement gets a fresh row
    /// without that complement ([`Storage::replace_in_other`]).
    pub xor_fresh_flip_lost: bool,
    /// The cuts of a session expand an XOR row like an AND ([`crate::network::Network::cut_gate`] returns it), so
    /// a cut goes through it and its operands are leaves.
    pub cuts_through_xor: bool,
    /// [`CutStore::compute_recursive_in`](crate::cut::CutStore::compute_recursive_in) does not give
    /// an XOR row (an input in the AND view) the cut of itself, so the cuts of its readers lack it.
    pub xor_leaf_unseeded: bool,
    /// The cuts of a session ignore the region tags ([`crate::network::Network::cut_tag`] gives 0
    /// for every node), so a cut crosses a region and [`crate::cut::reconv_cut`] expands a node of
    /// another region: both rules of the cuts are off.
    pub cut_across_tags: bool,
    /// [`crate::dec::count_new`] and [`crate::dec::build`] look up and make gates in tag 0 instead
    /// of the tag of the root.
    pub build_in_tag0: bool,
    /// [`crate::window::MffcScratch::label`] counts and frees a pinned fanin whose references drop to
    /// 0, as if no role held it.
    pub pins_not_counted: bool,
    /// [`crate::algo::AigOps::renumber`] numbers only the cone of the outputs, so an unread
    /// pinned node is dropped with its role.
    pub renumber_drops_pins: bool,
    /// The root loops of the node ports visit a pinned node that nothing reads
    /// ([`crate::dec::skips_root`] says no).
    pub visit_unread_roots: bool,
    /// [`crate::dec::may_take_over`] lets a node of another region tag take over a root that holds
    /// a role.
    pub pinned_root_across_tags: bool,
    /// An XOR row is an input of the level rules, as before it was a gate there: the check of the
    /// `topo` flag ([`Storage::topological_in`], `note_operands`), the reverse levels
    /// ([`crate::algo::AigOps::start_reverse_levels`]) and the update of the levels and reverse
    /// levels in `replace` leave it out.
    pub xor_levels_stale: bool,
    /// [`crate::dec::count_new`] accepts a graph whose gate is the root itself (the lookup finds
    /// the root), so the replacement of a node by a graph that reads it makes a loop.
    pub root_not_refused: bool,
    /// [`crate::window::collect_divisors`] takes a fanout of another region tag as a divisor.
    pub divisor_across_tags: bool,
    /// [`crate::resub::Candidate::price`] does not look at the level rule: the new root may be
    /// above the required level of the root as it is when the decision is applied.
    pub resub_level_unchecked: bool,
    /// A rebuild in place ([`crate::algo::Edit::finish_rebuild`]) leaves the role references on
    /// the old nodes, which die with the commit.
    pub rebuild_roles_not_moved: bool,
    /// [`crate::algo::Edit::cleanup`] leaves the XOR rows that nothing reads.
    pub cleanup_skips_xor: bool,
    /// A rebuild in place gives no image to a pinned node that nothing reads (the pinned nodes
    /// are not roots of the duplication).
    pub rebuild_pins_not_roots: bool,
    /// A rebuild in place makes the gates it builds in tag 0 with no origin, whatever the tag of
    /// the root they stand for.
    pub rebuild_tag_lost: bool,
    /// [`crate::expand_xor::expand_xor_in`] makes the complement of the XOR, not the XOR, from
    /// its three ANDs.
    pub expand_xor_polarity_lost: bool,
    /// [`crate::balance::balance_in`] collects a supergate through a pinned node, as if no role
    /// held it.
    pub balance_pins_not_boundary: bool,
    /// [`crate::sop_balance::sop_balance_in`] reads every leaf of a cut at level 0, so the delay
    /// of a cut does not follow the arrivals.
    pub sop_arrivals_ignored: bool,
    /// [`crate::sop_balance::sop_balance_in`] tries the cover of the function only, never the
    /// cover of its complement.
    pub sop_function_only: bool,
    /// [`crate::sop_balance::sop_balance_in`] leaves the cut of the two fanins of a node out of
    /// its candidates, so no node keeps its structure.
    pub sop_no_structural: bool,
    /// [`crate::sop_balance::sop_balance_in`] gives every node its candidate of least arrival,
    /// whatever its required level.
    pub sop_no_required: bool,
    /// [`crate::sop_balance::sop_balance_in`] takes cuts through a pinned node, as if no role
    /// held it.
    pub sop_pins_not_boundary: bool,
    /// [`crate::sop_balance::sop_balance_in`] holds each output to its own required level, also
    /// when another output misses its level.
    pub sop_lateness_not_shared: bool,
    /// [`crate::sop_balance::sop_balance_in`] gives a frozen gate cuts and a form like any other
    /// AND gate, so a frozen gate is built again as a sum of products.
    pub sop_frozen_not_boundary: bool,
    /// [`crate::cofactor::cofactor_in`] swaps the cofactors under the select: the select signal
    /// at 1 picks the cofactor made with it at 0.
    pub cofactor_polarity_swapped: bool,
    /// [`crate::cofactor::cofactor_in`] replaces a root by its best select also when the select
    /// is not at a lower level than the root.
    pub cofactor_no_gain: bool,
    /// [`crate::cofactor::cofactor_in`] builds the cofactors of a window of any size.
    pub cofactor_window_unbounded: bool,
    /// [`crate::cofactor::cofactor_in`] takes the first candidate whose select is at a lower
    /// level, not the one of the lowest level.
    pub cofactor_earliest: bool,
    /// [`crate::late_cofactor::late_cofactor_in`] puts a gate without an arrival of the caller
    /// at level 0, not one above its latest fanin.
    pub late_unfixed_at_zero: bool,
    /// [`crate::late_cofactor::late_cofactor_in`] charges a root the gates of its trial, not
    /// the gates its commit made, so the cofactors two roots share are paid twice.
    pub late_made_per_trial: bool,
    /// [`crate::late_cofactor::late_cofactor_in`] commits every root with a gain, whatever the
    /// budget of gates.
    pub late_budget_ignored: bool,
    /// [`crate::late_cofactor::late_cofactor_in`] ranks a root by its arrival gain, not capped
    /// at its negative slack.
    pub late_gain_uncapped: bool,
    /// [`crate::late_cofactor::late_cofactor_in`] charges a select signal nothing for its
    /// readers: a root is judged on its unit levels alone.
    pub late_fanout_free: bool,
    /// [`crate::late_cofactor::late_cofactor_in`] counts only the select gates of the root as
    /// the readers of its select signal: not the gates of the roots committed before, nor the
    /// readers the signal had.
    pub late_fanout_per_root: bool,
    /// A sweep ([`crate::fraig::fraig_in`]) merges a node with its representative on the strength
    /// of the simulation alone: a pair is taken as proved without a SAT call.
    pub sweep_unproved: bool,
    /// The CNF of the sweeps makes the clause `a & b -> o` of an AND gate one literal shorter
    /// (`a -> o`): the encoding says more than the gate, so a proof can hold for a pair that
    /// differs. (A clause left out would say less and only cost proofs.)
    pub sweep_encoder_shortens_clause: bool,
    /// The parallel sweep ([`crate::par_sweep::par_fraig_in`]) gives the calls of its first shard
    /// of every round a budget of 0 conflicts, not the budget of the command: a pair that needs
    /// a conflict is left open.
    pub par_sweep_first_shard_unbudgeted: bool,
    /// `dc2` by units ([`crate::dc2_units`]) writes the answers back in the order the units finish
    /// (the small ones first), not in unit order.
    pub dc2_units_completion_order: bool,
    /// A unit of `dc2` may hold gates of several region tags.
    pub dc2_unit_crosses_tag: bool,
    /// `dc2` by units does not ask [`crate::dec::may_take_over`] before it replaces an output of a
    /// unit.
    pub dc2_ignores_take_over: bool,
    /// `dc2` by units drops a unit whose input or output an earlier write killed, instead of
    /// running it again.
    pub dc2_stale_not_retried: bool,
    /// `dc2` by units does not read the new literal of an output again at its turn (through the
    /// replacements of the write, and for being alive).
    pub dc2_new_not_resolved: bool,
    /// `dc2` by units has no guard against a loop: a forwarded output is written, and so is an
    /// output whose new literal reads a changed output.
    pub dc2_loop_guards_off: bool,
    /// The area cover (`area_cover.rs`) gives every node the first cut of its set, with no
    /// ranking by area flow and no area recovery.
    pub area_cover_first_cut: bool,
    /// The extraction (`fx.rs`) takes the divisor with the smallest saving above 0 each
    /// time, not the one with the largest.
    pub fx_least_divisor: bool,
    /// The command `fx` ([`crate::area_extract`]) keeps a round that does not have fewer AND
    /// gates than the job it started from.
    pub fx_keeps_any_round: bool,
    /// A unit of the command `fx` ([`crate::area_extract`]) may hold gates with a region tag.
    pub fx_in_regions: bool,
    /// The resubstitution with don't cares of `fx` (`dc_resub.rs`) keeps a candidate that the
    /// solver refuted with a counter-example.
    pub fx_dc_takes_refuted: bool,
    /// The resubstitution with don't cares of `fx` keeps a candidate whose proof the conflict
    /// budget left open.
    pub fx_dc_takes_open: bool,
    /// The resubstitution with don't cares of `fx` does not prove a candidate again when an
    /// earlier commit of its batch changed its window.
    pub fx_dc_stale_not_checked: bool,
    /// The resubstitution with don't cares of `fx` keeps a candidate whatever its literals and
    /// replaces a fanin that other nodes read.
    pub fx_dc_keeps_any: bool,
    /// The proofs of the parallel sweep read the network as it was, not reduced by the merges
    /// of the earlier rounds.
    pub par_sweep_plain_view: bool,
    /// The parallel sweep does not merge a node whose value in the new network is the value of
    /// its representative: the pair is called.
    pub par_sweep_no_structural: bool,
    /// The parallel sweep calls a pair whatever is pending in the cones of its nodes.
    pub par_sweep_all_pairs_ready: bool,
    /// A change of the value of a representative does not settle the members of its class again.
    pub par_sweep_no_class_push: bool,
    /// A change of a node does not settle the nodes merged into it again.
    pub par_sweep_no_merged_push: bool,
    /// A whole simulation that changed the representative of a node does not settle it again.
    pub par_sweep_no_moved_push: bool,
    /// A call knows only the open nodes of its own shard, not those of the earlier rounds.
    pub par_sweep_failed_in_shard_only: bool,
    /// A frozen gate gets a new value each time it is settled, so every gate above it gets a
    /// new key too (the sweep keeps one value for it).
    pub par_sweep_frozen_fresh: bool,
    /// A node that a counter-example disproved keeps its pair and is called again (the sweep
    /// calls a node once, as `Cec4_ManPerformSweeping` does).
    pub par_sweep_retry_disproved: bool,
    /// The patterns are applied to the classes after every counter-example, by a whole
    /// simulation, not when the pattern words are full.
    pub par_sweep_flush_every_cex: bool,
    /// A ready node is not checked against the counter-examples since the last whole simulation:
    /// its pair is called with the representative it had.
    pub par_sweep_no_local_check: bool,
    /// No pair is taken as ready (the sweep ends in the error `Stalled`).
    pub par_sweep_never_ready: bool,
    /// The parallel sweep gives every call the whole budget, also next to an open pair (the
    /// serial sweep gives a tenth of it).
    pub par_sweep_full_budget_near_open: bool,
    /// [`crate::AigPackage::aig_dup_dfs`] sets the outputs after the last cone, so a driver's
    /// output reader comes after the gate readers of the cones that follow it (ABC makes each
    /// output right after its cone).
    pub dup_outputs_at_end: bool,
    /// A rebuild in place forgets the objects it deleted (`Aux::ghosts`), so the numbering of
    /// the objects of ABC's AIG ([`Storage::abc_id`]) closes the gaps.
    pub ghosts_not_kept: bool,
    /// The buffers of the Aig package are replaced by gates in tag 0 and without origin
    /// (`Aig_NodeFixBufferFanins`), whatever the region of the reader.
    pub buffer_gate_in_tag0: bool,
    /// The cut sets of the `dar` rewriting cross a region: a fanin of another tag gets its cuts
    /// merged like any other.
    pub dar_cuts_across_tags: bool,
    /// [`crate::AigPackage::aig_replace`] merges a node of another region tag into the node it
    /// replaces, so the content, and the role it holds, move into the region of the old node.
    pub merge_across_tags: bool,
    /// The scan of [`crate::algo::Edit::cleanup`] leaves out the last 64 ids of each block of the
    /// parallel filter (and of the scan), so an unread gate there stays.
    pub cleanup_scan_drops_block_end: bool,
    /// The scan of [`crate::algo::Edit::commit_rebuild`] for the made nodes that nothing reads
    /// leaves out the last 64 ids of each block of the parallel filter.
    pub commit_scan_drops_block_end: bool,
    /// [`Aux::permute`] does not move the arrays of the last new id of each block of its parallel
    /// gather: the level, reverse level and phase of that node are 0.
    pub permute_gather_skips_block_end: bool,
    /// The parallel reverse levels ([`crate::algo::AigOps::start_reverse_levels`]) leave the last
    /// node of each chunk of a wave at reverse level 0.
    pub reverse_levels_skip_chunk_end: bool,
    /// The open merges the ties and duplicates through the cascade of `replace`, one at a time,
    /// not by the folding pass (`BitNet::open`): the reference of the tests.
    pub open_by_cascade: bool,
    /// The folding pass of the open does not fold `x & !x` (the gate stays).
    pub open_complement_not_folded: bool,
    /// The cone walks of `Aig_NodeMffcLabel` and `Aig_NodeMffcSupp` go through a node of another
    /// region tag, as if no region held it.
    pub mffc_across_tags: bool,
    /// The cone walks of `Aig_NodeMffcLabel` and `Aig_NodeMffcSupp` go through a pinned node, as if
    /// no role held it.
    pub mffc_through_pins: bool,
    /// The refactoring of `dc2` (`dar_refactor.rs`) marks the nodes a replacement frees by the
    /// cone alone (`Aig_NodeMffcLabelCut`) also in a window of 12 leaves or fewer, which has the
    /// cone and the support it visited (`Aig_NodeMffcSupp`).
    pub dar_refactor_marks_mffc_only: bool,
    /// [`crate::recipe::script_in`] runs the sweep on the network as the script left it, with no
    /// `&get -n` (`Aig_ManDupDfs`) before it: the sweep reads the nodes in the order of the
    /// last command, not in the order of a walk from the outputs.
    pub skip_get_n: bool,
    /// [`crate::plain::aig_of`] writes the two operands of a gate in the other order.
    pub aig_of_swaps_operands: bool,
    /// [`crate::plain::aig_of`] makes every gate without looking for an equal one.
    pub aig_of_no_rehash: bool,
    /// [`crate::dec::skips_root`] does not skip a frozen node: the root loops visit it.
    pub frozen_root_visited: bool,
    /// The cuts of a session go through a frozen node ([`crate::network::Network::cut_barrier`]
    /// says no).
    pub frozen_cut_through: bool,
    /// The supergates of `balance` and of `dc2` go through a frozen node (it is no boundary).
    pub frozen_supergate_through: bool,
    /// The walks of the MFFC count a frozen node that its root alone reads.
    pub frozen_in_mffc: bool,
    /// [`crate::dec::may_take_over`] lets a frozen node take over a root.
    pub frozen_taken_over: bool,
    /// A frozen gate keeps its entry in the table of gates (freezing and the renumbering do not take
    /// it out), so hashed creation finds it and merges into it.
    pub frozen_strash_merge: bool,
    /// The cascade of `replace` merges a reader into a frozen gate, and a frozen reader into
    /// another gate.
    pub frozen_cascade_merge: bool,
    /// A rebuild (`balance`, `aig_dup_dfs`, the copies of `dc2`) makes the image of a frozen gate
    /// like any other: folded, looked up and put in the table.
    pub frozen_rebuild_merge: bool,
    /// The copy of a sweep gives a frozen gate its region tag, so it is in the classes of the
    /// simulation and the sweep may merge it.
    pub frozen_sweep_merge: bool,
    /// [`Aux::permute`] does not move the frozen set with the nodes: it is empty after it.
    pub frozen_not_moved: bool,
    /// The cuts of `dc2` (`dar_cut.rs`) go through a frozen node.
    pub frozen_dar_cut_through: bool,
    /// The supergates of `dc2` (`dar_balance.rs`) go through a frozen node: it is no boundary.
    pub frozen_dar_boundary_through: bool,
    /// The walks of `Aig_NodeMffcLabel` and `Aig_NodeMffcSupp` (`aigpkg.rs`) go through a frozen
    /// node.
    pub frozen_mffc_label_through: bool,
    /// The simulation of a sweep keeps a frozen node in the classes (the copy gives it a tag of
    /// its own, but the node is a member), so a frozen lowest member blocks its class.
    pub frozen_in_classes: bool,
    /// `functional_reduction_in` replaces a frozen node, or by a frozen node.
    pub frozen_functional_merge: bool,
    /// The highest reverse level among the readers of a node with many readers is scanned again
    /// for each update (the reference of [`Aux::reverse_scan_work`]), and not counted.
    pub reader_max_scanned: bool,
    /// The counted maximum does not follow a reader that is removed.
    pub reader_max_keeps_removed: bool,
}

/// The state the algorithms keep for each node and between calls: levels, reverse levels, the
/// phase, traversal ids, temporary reference changes, marks and worklists. Arrays are indexed by
/// node id and grow with [`Aux::push`]; a storage calls it for every node it makes.
#[derive(Clone, Debug)]
pub struct Aux {
    pub(crate) level: Vec<u32>,
    pub(crate) rlevel: Lazy<u32>,
    /// The value of each node when all inputs are 0 (`fPhase`).
    pub(crate) phase: Vec<bool>,
    /// The traversal ids of the reference MFFC walks of the Aig package (tests only).
    #[cfg(any(test, feature = "testing"))]
    pub(crate) trav: Vec<u32>,
    pub(crate) delta: Lazy<i32>,
    pub(crate) mark_a: Lazy<bool>,
    pub(crate) mark_b: Lazy<bool>,
    // worklists of `replace`
    pub(crate) levels_a: Vec<Vec<Option<u32>>>,
    pub(crate) levels_b: Vec<Vec<Option<u32>>>,
    /// The entries popped from the stacks of `replace` (the probe of the cost tests).
    pub(crate) pops: u64,
    /// The reader entries and rows the folding pass of the open touched, and the entries each
    /// `fanout_remove` may scan (the probe of its cost).
    pub(crate) open_work: u64,
    pub(crate) stack_old: Vec<u32>,
    pub(crate) stack_new: Vec<LocalLit>,
    /// The buffers waiting to be propagated (`vBufs`); empty between calls of the Aig package.
    pub(crate) bufs: Vec<u32>,
    /// The nodes that left the hash table in `replace`, in order.
    pub(crate) unhashed: Vec<u32>,
    /// Whether `replace` logs every replacement it makes, the cascade's included (the unit write
    /// back of `dc2` reads it to forward the nodes that a merge killed).
    pub(crate) log_replaced: bool,
    /// The replacements logged while [`Aux::log_replaced`] is on: old node, new literal.
    pub(crate) replaced: Vec<(u32, LocalLit)>,
    pub(crate) reverse: bool,
    pub(crate) level_max: u32,
    #[cfg(any(test, feature = "testing"))]
    pub(crate) trav_id: u32,
    /// Whether the ids are topological: every AND node has a greater id than each of its
    /// operands that is a gate. It is set when a storage opens or renumbers and cleared by the
    /// edit that gives a node an operand with a greater id.
    pub(crate) topo: bool,
    /// The objects of ABC's AIG that were made by a rebuild and deleted before its end: each entry
    /// is the number of ids at the place the object sat, so [`Storage::abc_id`] counts it like an
    /// output slot. Empty after [`Aux::permute`] (`Abc_NtkReassignIds` closes the gaps).
    pub(crate) ghosts: Vec<u32>,
    /// For a node with many readers, the highest reverse level among its readers and how many
    /// readers have it, kept while readers are added, removed and change their reverse level
    /// (`reader_max` of `algo.rs`); made when the first update asks, so the update of a node with
    /// a million readers costs the edit and not the fan-out. Empty after [`Aux::permute`].
    pub(crate) reader_max: std::collections::BTreeMap<u32, (u32, u32)>,
    /// The reader entries the reverse-level update read ([`Aux::reverse_scan_work`]).
    pub(crate) scan_work: u64,
    /// The frozen nodes ([`crate::frozen`]); they follow the nodes through [`Aux::permute`].
    pub frozen: Frozen,
    /// The faults of the tests (see [`Faults`]); kept by [`Aux::permute`].
    pub faults: Faults,
}

/// A per-node column that is allocated by the first write: a column nothing wrote reads as the
/// default value of its type for every node and costs no memory. The passes that never use the
/// column (balance never reads the reverse levels, the marks or the reference deltas) never pay
/// the bytes for each node. `Index` of a node past the made part reads the default; `IndexMut`
/// makes the column at the full node count.
#[derive(Clone, Debug, Default)]
pub struct Lazy<T> {
    made: Vec<T>,
    /// The number of nodes the column is for.
    n: usize,
    zero: T,
}

impl<T: Copy + Default> Lazy<T> {
    /// A column of `n` nodes, none made.
    #[must_use]
    pub fn new(n: usize) -> Lazy<T> {
        Lazy {
            made: Vec::new(),
            n,
            zero: T::default(),
        }
    }

    /// A made column with these values.
    #[must_use]
    pub fn from_vec(v: Vec<T>) -> Lazy<T> {
        Lazy {
            n: v.len(),
            made: v,
            zero: T::default(),
        }
    }

    /// Whether a write has made the column.
    #[must_use]
    pub fn is_made(&self) -> bool {
        !self.made.is_empty()
    }

    /// One more node, with the default value.
    #[inline]
    pub fn push(&mut self) {
        self.n += 1;
        if self.is_made() {
            self.made.push(self.zero);
        }
    }

    /// Room for `n` nodes at once.
    pub fn grow_to(&mut self, n: usize) {
        self.n = n;
        if self.is_made() {
            self.made.resize(n, self.zero);
        }
    }

    /// The bytes of the column.
    #[must_use]
    pub fn footprint(&self) -> craft_bit::Bytes {
        craft_bit::Bytes::of_vec(&self.made)
    }
}

impl<T: Copy + Default> std::ops::Index<usize> for Lazy<T> {
    type Output = T;
    #[inline]
    fn index(&self, i: usize) -> &T {
        debug_assert!(
            i < self.n,
            "node {i} is past the {} nodes of the column",
            self.n
        );
        self.made.get(i).unwrap_or(&self.zero)
    }
}

impl<T: Copy + Default> std::ops::IndexMut<usize> for Lazy<T> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        debug_assert!(
            i < self.n,
            "node {i} is past the {} nodes of the column",
            self.n
        );
        if self.made.len() < self.n {
            self.made.resize(self.n, self.zero);
        }
        &mut self.made[i]
    }
}

impl Default for Aux {
    fn default() -> Aux {
        Aux {
            level: Vec::new(),
            rlevel: Lazy::default(),
            phase: Vec::new(),
            #[cfg(any(test, feature = "testing"))]
            trav: Vec::new(),
            delta: Lazy::default(),
            mark_a: Lazy::default(),
            mark_b: Lazy::default(),
            levels_a: Vec::new(),
            levels_b: Vec::new(),
            pops: 0,
            open_work: 0,
            reader_max: std::collections::BTreeMap::new(),
            scan_work: 0,
            stack_old: Vec::new(),
            stack_new: Vec::new(),
            bufs: Vec::new(),
            unhashed: Vec::new(),
            log_replaced: false,
            replaced: Vec::new(),
            reverse: false,
            level_max: 0,
            #[cfg(any(test, feature = "testing"))]
            trav_id: 0,
            // a network without nodes is in order
            topo: true,
            ghosts: Vec::new(),
            frozen: Frozen::default(),
            faults: Faults::default(),
        }
    }
}

impl Aux {
    /// The bytes of the per-node arrays and the worklists, for the measurements of peak memory.
    #[must_use]
    pub fn footprint(&self) -> craft_bit::Bytes {
        use craft_bit::Bytes;
        let mut b = Bytes::of_vec(&self.level)
            + self.rlevel.footprint()
            + Bytes::of_vec(&self.phase)
            + self.delta.footprint()
            + self.mark_a.footprint()
            + self.mark_b.footprint()
            + Bytes::of_vec(&self.levels_a)
            + Bytes::of_vec(&self.levels_b)
            + Bytes::of_vec(&self.stack_old)
            + Bytes::of_vec(&self.stack_new)
            + Bytes::of_vec(&self.bufs)
            + Bytes::of_vec(&self.unhashed)
            + Bytes::of_vec(&self.ghosts)
            + self.frozen.footprint();
        #[cfg(any(test, feature = "testing"))]
        {
            b += Bytes::of_vec(&self.trav);
        }
        for v in self.levels_a.iter().chain(&self.levels_b) {
            b += Bytes::of_vec(v);
        }
        b
    }

    /// The state of a network without nodes.
    #[must_use]
    pub fn new() -> Aux {
        Aux::default()
    }

    /// How many deleted objects of a rebuild sit at or before id `id` (see the field `ghosts`).
    #[must_use]
    pub fn ghosts_before(&self, id: u32) -> u32 {
        u32::try_from(self.ghosts.partition_point(|&p| p <= id)).unwrap_or(u32::MAX)
    }

    /// Whether the ids are topological (operands before the nodes that read them).
    #[must_use]
    pub fn topo(&self) -> bool {
        self.topo
    }

    /// Sets the `topo` flag; a storage calls it after it checked its ids (open, [`Storage::permute`]).
    pub fn set_topo(&mut self, topo: bool) {
        self.topo = topo;
    }

    /// The entries `replace` popped from its stacks: the work of the cascade.
    #[must_use]
    pub fn cascade_pops(&self) -> u64 {
        self.pops
    }

    /// The reader entries and rows the folding pass of the open touched.
    #[must_use]
    pub fn open_work(&self) -> u64 {
        self.open_work
    }

    /// The level of `node`.
    #[must_use]
    pub fn level(&self, node: u32) -> u32 {
        self.level[node as usize]
    }

    /// The reverse level of `node`.
    #[must_use]
    pub fn reverse_level(&self, node: u32) -> u32 {
        self.rlevel[node as usize]
    }

    /// The reader entries the update of the reverse levels read.
    #[must_use]
    pub fn reverse_scan_work(&self) -> u64 {
        self.scan_work
    }

    /// Readers from which a node keeps its highest reverse level counted.
    pub(crate) const MANY_READERS: usize = 256;

    /// A reader entry of `of` is added (`add`) or removed: the counted maximum follows it.
    #[inline]
    pub(crate) fn reader_noted(&mut self, of: u32, r: Reader, add: bool) {
        if self.reader_max.is_empty() {
            return;
        }
        let v = match r {
            Reader::Gate(g) => self.rlevel[g as usize],
            Reader::Out(_) => 0,
        };
        self.reader_max_moved(of, None, v, add);
    }

    /// The entry of a reader of `of` goes from `old` to `new` (`old` is `None` for a reader that
    /// is added or removed, with `new` its level).
    fn reader_max_moved(&mut self, of: u32, old: Option<u32>, new: u32, add: bool) {
        let keep_removed = self.faults.reader_max_keeps_removed;
        let Some(e) = self.reader_max.get_mut(&of) else {
            return;
        };
        let drop_level = |e: &mut (u32, u32), v: u32| {
            if v == e.0 {
                e.1 = e.1.saturating_sub(1);
            }
        };
        let gain = |e: &mut (u32, u32), v: u32| {
            if v > e.0 {
                *e = (v, 1);
            } else if v == e.0 {
                e.1 += 1;
            }
        };
        match old {
            Some(o) => {
                drop_level(e, o);
                gain(e, new);
            }
            None if add => gain(e, new),
            None if keep_removed => {}
            None => drop_level(e, new),
        }
        if e.1 == 0 {
            // the highest reader left: the next update counts again
            self.reader_max.remove(&of);
        }
    }

    /// The reverse level of a gate row changes: the counted maximum of each of its fanins follows.
    #[inline]
    pub(crate) fn rlevel_moved(&mut self, id: u32, fanins: Option<[LocalLit; 2]>, new: u32) {
        let old = self.rlevel[id as usize];
        if old != new && !self.reader_max.is_empty() {
            for f in fanins.into_iter().flatten() {
                self.reader_max_moved(f.node(), Some(old), new, false);
            }
        }
        self.rlevel[id as usize] = new;
    }

    /// Makes room for `n` nodes at once, each at level 0 (a storage that opens on `n` nodes).
    pub fn grow_to(&mut self, n: usize) {
        self.level.resize(n, 0);
        self.rlevel.grow_to(n);
        self.mark_a.grow_to(n);
        self.mark_b.grow_to(n);
        #[cfg(any(test, feature = "testing"))]
        self.trav.resize(n, 0);
        self.delta.grow_to(n);
        self.phase.resize(n, false);
    }

    /// Makes room for one more node at level 0. Every node a storage makes calls this once, in
    /// the order of its ids: the arrays are indexed by id and the algorithms index them without
    /// a check of their own.
    #[inline]
    pub fn push(&mut self) {
        self.level.push(0);
        self.rlevel.push();
        self.mark_a.push();
        self.mark_b.push();
        #[cfg(any(test, feature = "testing"))]
        self.trav.push(0);
        self.delta.push();
        // the value of the node with all inputs 0: the constant 0 included
        self.phase.push(false);
    }

    /// The state after [`Storage::permute`]: node `o` is node `new_of[o]` (`u32::MAX`: gone) of a
    /// network of `bound` ids. Levels, reverse levels and the phase move with the node; marks,
    /// traversal ids and the worklists start again, and the nodes taken out of the table are
    /// forgotten.
    pub fn permute(&mut self, new_of: &[u32], bound: u32) {
        let n = bound as usize;
        let mut fresh = Aux::new();
        // The inverse map, then one gather for each array: every new id has one writer and the
        // arrays are read at the old id, so the result is the same at any thread count. Nothing
        // here is serial. Memory: the inverse map and the arrays being made, one entry for each
        // id; the cost of an id is one read, so a block is a count of ids.
        let old_of = craft_kernel::scatter(n, u32::MAX, new_of.len(), |o| {
            (new_of[o] != u32::MAX).then(|| (new_of[o], u32::try_from(o).unwrap_or(u32::MAX)))
        });
        let skip_end = self.faults.permute_gather_skips_block_end;
        let gather = |get: &(dyn Fn(usize) -> u32 + Sync)| -> Vec<u32> {
            craft_kernel::map_range(n, |nw| {
                let lost = skip_end && ((nw + 1) % craft_kernel::GRAIN == 0 || nw + 1 == n);
                if old_of[nw] == u32::MAX || lost {
                    0
                } else {
                    get(old_of[nw] as usize)
                }
            })
        };
        fresh.level = gather(&|o| self.level[o]);
        fresh.rlevel = if self.rlevel.is_made() {
            Lazy::from_vec(gather(&|o| self.rlevel[o]))
        } else {
            Lazy::new(n)
        };
        fresh.phase = craft_kernel::map_range(n, |nw| {
            let lost = skip_end && ((nw + 1) % craft_kernel::GRAIN == 0 || nw + 1 == n);
            old_of[nw] != u32::MAX && !lost && self.phase[old_of[nw] as usize]
        });
        // zeroed memory from the allocator, no write
        #[cfg(any(test, feature = "testing"))]
        {
            fresh.trav = vec![0; n];
        }
        fresh.delta = Lazy::new(n);
        fresh.mark_a = Lazy::new(n);
        fresh.mark_b = Lazy::new(n);
        fresh.level_max = self.level_max;
        fresh.faults = self.faults;
        if self.faults.frozen_not_moved {
            fresh.frozen.set_active(self.frozen.active());
        } else {
            fresh.frozen = self.frozen.moved(new_of, bound);
        }
        // the storage checks its new ids and sets the flag
        fresh.topo = false;
        *self = fresh;
    }
}

/// The fanins of the gate row `id`: an AND node, or an XOR row of a session (an input of the AND
/// view that still reads its operands). Under [`Faults::xor_levels_stale`] only the AND nodes.
pub(crate) fn row_fanins<S: Storage + ?Sized>(s: &S, id: u32) -> Option<[LocalLit; 2]> {
    match s.obj(id) {
        Obj::And(f) => Some(f),
        Obj::Input if !s.aux().faults.xor_levels_stale => s.gate_of(id).map(|g| g.fanins),
        _ => None,
    }
}

/// Whether `n` is an input of the level rules: the constant or an input that is no gate row.
/// Exactly the XOR rows are not (a buffer, a floating or a dead node keep their treatment).
pub(crate) fn is_input_node<S: Storage + ?Sized>(s: &S, n: u32) -> bool {
    s.is_ci_or_const(n) && (s.aux().faults.xor_levels_stale || s.gate_of(n).is_none())
}

/// The read-only view a cut of the reconvergence-driven kind needs of a graph: the gate fanins,
/// the region tag, the barrier, the level and the fanout count of a node. Every [`Storage`] is
/// one (the blanket impl reads the AND view, the tag, the barrier, the level and the readers
/// of the storage), and a read-only graph that has no storage, such as [`crate::BitView`] over
/// a Bit IR, implements it directly. The names carry `view_` so that a type that is both does
/// not read two methods of one name.
pub trait FaninView {
    /// The fanins of `node` when it is a gate the walk expands; `None` for a leaf (the constant,
    /// an input, a node the view does not expand).
    fn view_fanins(&self, node: u32) -> Option<[LocalLit; 2]>;

    /// The region tag of `node`; a walk never expands a node of another tag than its root.
    fn view_tag(&self, node: u32) -> u32;

    /// Whether the walk stops at `node` whatever its tag.
    fn view_barrier(&self, node: u32) -> bool;

    /// The level of `node`, the tie break of the walk.
    fn view_level(&self, node: u32) -> u32;

    /// The number of readers of `node`, for the fanout stop of the walk.
    fn view_fanouts(&self, node: u32) -> usize;

    /// Whether the gate `node` (one with fanins in the view) is an XOR, not an AND. A session
    /// has no such gate in its AND view.
    fn view_is_xor(&self, _node: u32) -> bool {
        false
    }
}

impl<S: Storage + ?Sized> FaninView for S {
    #[inline]
    fn view_fanins(&self, node: u32) -> Option<[LocalLit; 2]> {
        self.and_fanins(node)
    }

    #[inline]
    fn view_tag(&self, node: u32) -> u32 {
        self.cut_tag(node)
    }

    #[inline]
    fn view_barrier(&self, node: u32) -> bool {
        self.cut_barrier(node)
    }

    #[inline]
    fn view_level(&self, node: u32) -> u32 {
        self.level(node)
    }

    #[inline]
    fn view_fanouts(&self, node: u32) -> usize {
        self.num_fanouts(node)
    }
}

/// The storage of a mutable AIG. A `Storage` is also a [`Network`](crate::Network) (the reads),
/// [`Fanouts`] (readers and levels) and [`Hashed`] (the table of the gates); this trait adds the
/// writes. The algorithms of [`crate::algo`] are written over it and nothing else.
///
/// What an implementation keeps true:
/// - Ids are never reused; a deleted node stays as [`Obj::Dead`].
/// - [`Storage::push_gate`] and the constructor call [`Aux::push`] once per node, so every array
///   of [`Aux`] is as long as [`Network::num_ids`](crate::Network::num_ids).
/// - The fanins of an [`Obj::And`] are in node order (fanin 0 the lower node), and a gate is in the
///   table under the [`StrashKey`] of its fanins and tag once the algorithms put it there; the
///   storage never changes the table by itself, except in [`Storage::permute`].
pub trait Storage: Fanouts + Hashed + Sync {
    /// The per-node state.
    fn aux(&self) -> &Aux;

    /// The per-node state, to change.
    fn aux_mut(&mut self) -> &mut Aux;

    /// The node of input `i`.
    fn input_node(&self, i: u32) -> u32;

    /// The node `id`; [`Obj::Dead`] past the last id.
    fn obj(&self, id: u32) -> Obj;

    /// The number of node `id` among the objects of ABC's AIG, where the outputs are objects too
    /// and sit between the nodes in the order they were made (`Aig_ObjId`). The signature of a cut
    /// in the `dar` passes hashes it, so a pass that must give the nodes of ABC takes the cut
    /// signature from this number and not from the id. A storage without that interleaving has
    /// the id itself.
    fn abc_id(&self, id: u32) -> u32 {
        id
    }

    /// The origin and tag of the gate `id`.
    fn prov(&self, id: u32) -> Prov;

    /// The region tag of the gate `id`. A storage with a cheaper read of the tag than of the
    /// whole [`Prov`] overrides it; the algorithms that need only the tag call this.
    #[inline]
    fn tag(&self, id: u32) -> u32 {
        self.prov(id).tag
    }

    /// Makes a gate with an empty fanout list at the next id, at level 0; its id. A storage that
    /// has only AND gates in tag 0 asserts that.
    fn push_gate(&mut self, kind: Kind, fanins: [LocalLit; 2], prov: Prov) -> u32;

    /// Makes `id` an AND node over `fanins` (a node that floats, or a gate that changes its
    /// fanins in place). Fanout lists and the table are not touched.
    fn set_gate(&mut self, id: u32, fanins: [LocalLit; 2]);

    /// Puts `id` in a state that is not a gate (the fanout lists and the table are not touched).
    fn set_state(&mut self, id: u32, state: Special);

    /// Adds `reader` to the end of the readers of `of`.
    fn fanout_push(&mut self, of: u32, reader: Reader);

    /// Removes the first entry `reader` from the readers of `of`; the order of the rest is kept.
    fn fanout_remove(&mut self, of: u32, reader: Reader);

    /// Records `id` under `key`.
    fn hash_insert(&mut self, key: &StrashKey, id: u32);

    /// Forgets `key`.
    fn hash_remove(&mut self, key: &StrashKey);

    /// Adds an output slot that reads `driver`; the fanout lists are not touched.
    fn push_slot(&mut self, driver: LocalLit) -> OutSlot;

    /// Makes the slot read `driver`; the fanout lists are not touched.
    fn set_driver(&mut self, slot: OutSlot, driver: LocalLit);

    /// Says that the slot was made when the network had `at` ids, which is where ABC's AIG numbers
    /// it among the nodes ([`Storage::abc_id`]). A storage that has no such numbering ignores it.
    #[inline]
    fn set_slot_at(&mut self, _slot: OutSlot, _at: u32) {}

    /// Renumbers in place: node `o` becomes node `new_of[o]` (`u32::MAX`: the node is dropped,
    /// with its entries in the fanout lists of the others) in a network of `bound` ids. Fanins,
    /// the drivers of the slots and the inputs follow, a gate whose fanins are no longer in node
    /// order swaps them, the order of every fanout list is kept, the table is made again from the
    /// gates and [`Aux::permute`] moves the arrays of [`Aux`].
    fn permute(&mut self, new_of: &[u32], bound: u32);

    /// Forgets every key of the table of the gates (the start of a rebuild in place,
    /// [`Edit::begin_rebuild`](crate::algo::Edit::begin_rebuild)): the gates made after it are
    /// the only ones it holds.
    fn hash_clear(&mut self);

    /// Called by `replace` for every node it replaces (the one asked for and the ones the
    /// cascade merges), before the readers move. A session on the Bit IR moves the roles of the
    /// arithmetic regions and counts the edit; the default does nothing.
    #[inline]
    fn note_replace(&mut self, _old: u32, _new: LocalLit) {}

    /// The replacement of `old` by `new` in the reader `fo` of `old` that is not an AND (an XOR
    /// row of a session on the Bit IR); `replace` calls it for every such reader, with the
    /// operand of `fo` that is `old` still in place. It is the analogue of mockturtle
    /// `xag_network::replace_in_node` under `substitute_node` (`include/mockturtle/networks/xag.hpp`,
    /// `a3f817de`), with the normalisation of the complements of `create_xor`: the gate takes the
    /// new operand and the parity of the complements moves to its output. The answer is the entry
    /// `(fo, literal)` for the replacement stack of `replace` (`fo` keeps its function until it is
    /// popped, so no entry waits for a row that changed), or `None` when `fo` was changed in
    /// place (no complement) or is not a reader this storage handles:
    /// - the gate over the new operands is in the table as `h` (with the complement `c`): `h ^ c`;
    /// - the operands are equal or a constant: `const ^ c`, the value the XOR folds to;
    /// - the gate is not in the table and has a complement `c`: a fresh row `r` is made and
    ///   hashed, `r ^ c`.
    ///
    /// The default handles nothing.
    #[inline]
    fn replace_in_other(&mut self, _fo: u32, _old: u32, _new: LocalLit) -> Option<(u32, LocalLit)> {
        None
    }

    /// Whether `id` holds a reference that is not a reader: a role of an arithmetic region
    /// names it. No edit of the network deletes a pinned node: the delete paths leave it (and the
    /// cone it reads) in place, and a replacement moves the reference to the node that takes
    /// over ([`Storage::note_replace`]). A storage without roles has none.
    #[inline]
    fn pinned(&self, _id: u32) -> bool {
        false
    }

    /// Whether `id` is frozen for the running command ([`crate::frozen`]): never a root, a leaf of
    /// the cuts and supergates, never merged. One load; false when nothing is frozen.
    #[inline]
    fn frozen(&self, id: u32) -> bool {
        self.aux().frozen.is(id)
    }

    /// Whether the AND nodes `lo..hi` (clipped to the ids) have only operands that are not gates
    /// or have a lower id: the check behind [`Aux::topo`]. A range can be checked on its own, so
    /// a storage can check blocks of ids in parallel.
    fn topological_in(&self, lo: u32, hi: u32) -> bool {
        (lo..hi.min(self.num_ids())).all(|id| match row_fanins(self, id) {
            Some(f) => f
                .iter()
                .all(|l| l.node() < id || is_input_node(self, l.node())),
            None => true,
        })
    }

    /// The nodes that hold a role, in the order of their ids (the order of the pins). A storage
    /// without roles has none.
    fn pinned_nodes(&self) -> Vec<u32> {
        Vec::new()
    }

    /// The fanins of `id` when it is a live AND node: the AND view of the network. An XOR row of
    /// a session is not an AND node here, so a walk of the AND algorithms stops at it; this is
    /// the read of the node ports, never [`crate::network::Network::fanins`].
    #[inline]
    fn and_fanins(&self, id: u32) -> Option<[LocalLit; 2]> {
        match self.obj(id) {
            Obj::And(f) => Some(f),
            _ => None,
        }
    }

    /// Whether `id` is a live AND node.
    fn is_and(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::And(_))
    }

    /// Whether `id` is a live node.
    fn is_live(&self, id: u32) -> bool {
        !matches!(self.obj(id), Obj::Dead)
    }

    /// The number of live AND nodes.
    fn num_ands(&self) -> u32 {
        let n = (0..self.num_ids()).filter(|&i| self.is_and(i)).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// The literal of input `i`.
    fn input(&self, i: u32) -> LocalLit {
        LocalLit::new(self.input_node(i), false)
    }

    /// Whether `id` is the constant or an input.
    fn is_ci_or_const(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::Const | Obj::Input)
    }

    /// Whether `id` is a live buffer.
    fn is_buf(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::Buf(_))
    }

    /// The phase of a literal (`Aig_ObjPhaseReal`): the value of the edge when all inputs are 0.
    fn phase_real(&self, l: LocalLit) -> bool {
        self.aux().phase[l.node() as usize] ^ l.is_compl()
    }

    /// The references of `id`: its readers, outputs included, with the temporary changes of the
    /// walks over the maximum fanout-free cone.
    fn refs(&self, id: u32) -> i64 {
        i64::try_from(self.fanouts(id).len()).unwrap_or(i64::MAX)
            + i64::from(self.aux().delta[id as usize])
    }

    /// Whether the reverse levels are kept (`vLevelR` exists).
    fn has_reverse_levels(&self) -> bool {
        self.aux().reverse
    }

    /// Whether `id` carries the current traversal id (the reference walks of the tests).
    #[cfg(any(test, feature = "testing"))]
    fn is_trav_current(&self, id: u32) -> bool {
        self.aux().trav[id as usize] == self.aux().trav_id
    }

    /// The reverse level of what reads a node: that of a gate, 0 for an output.
    fn rlevel_of(&self, r: Reader) -> u32 {
        match r {
            Reader::Gate(g) => self.aux().rlevel[g as usize],
            Reader::Out(_) => 0,
        }
    }
}

#[cfg(test)]
mod lazy_tests {
    use super::Lazy;

    #[test]
    fn an_unwritten_column_reads_zero_and_holds_no_memory() {
        let mut c: Lazy<u32> = Lazy::new(0);
        for _ in 0..100 {
            c.push();
        }
        assert!(!c.is_made());
        assert_eq!(c[99], 0);
        assert_eq!(c.footprint().cap, 0);
    }

    #[test]
    fn the_first_write_makes_the_column_at_the_full_count() {
        let mut c: Lazy<i32> = Lazy::new(0);
        c.grow_to(10);
        c[3] -= 2;
        assert!(c.is_made());
        assert_eq!(c[3], -2);
        assert_eq!(c[9], 0);
        // a node pushed after the write is made too
        c.push();
        c[10] += 5;
        assert_eq!((c[10], c[3]), (5, -2));
    }

    #[test]
    fn grow_keeps_the_values() {
        let mut c: Lazy<bool> = Lazy::new(4);
        c[1] = true;
        c.grow_to(8);
        assert!(c[1]);
        assert!(!c[7]);
    }
}
