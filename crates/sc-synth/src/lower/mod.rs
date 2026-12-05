//! Lowering of the Word IR to the Bit IR.
//!
//! [`lower`] makes one Bit IR module for each live module of the Word IR that is not a
//! library module, with the same name and one port per bit. A module is lowered after the
//! modules it instantiates. Inside a module:
//!
//! 1. the input ports get their nodes;
//! 2. the other ops are lowered in an order where an op follows the ops it reads, the lowest
//!    op ID first. A register, latch, clock gate or instance may read a value that depends on
//!    its own result: when no op is ready, the lowest of them is lowered with a placeholder
//!    for each value it still waits for, and the placeholder is replaced when the value
//!    exists;
//! 3. the data inputs of registers and latches are set;
//! 4. the output ports get their drivers.
//!
//! Every node of an op carries the datapath region tag of the op. The module `logic`,
//! `bits`, `select`, `state`, `hier`, `tristate`, `arith` (`add` of two operands, `sub`, `neg`),
//! `cmp`, `shift`, `mul` (`mul`, `add` of more than two operands and the counter tree) and
//! `div` (divide and remainder) hold the rules by op family.
//!
//! [`check::self_check`] compares the result with the reference evaluator on random patterns.

mod arith;
mod bits;
mod builders;
pub mod casts;
pub mod check;
mod cmp;
pub use cmp::DecoderFault;
mod div;
mod hier;
mod logic;
mod macc;
mod mul;
pub(crate) use mul::Matrix;
pub mod prove;
pub mod scan;
mod select;
mod shift;
mod state;
mod tree;
mod tristate;
pub(crate) mod wires;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Lit};
use sc_db::LibSet;
use sc_word::{OpId, OpKind, StrId, ValueId, WModuleId, WordIr};

use crate::codes::{SYN0101, SYN0102, SYN0107, SYN0113, SYN0129};
use crate::knobs::DatapathKnobs;
use crate::matchlib::MatchLib;

pub(crate) type R<T> = Result<T, Diagnostic>;

/// What the lowering reads besides the circuit.
#[derive(Clone, Debug)]
pub struct LowerOpts {
    /// The knobs `datapath.*`. They steer the lowering of arithmetic.
    pub datapath: DatapathKnobs,
    /// The register controls that stay controls of the flops; `None` takes them from the usable
    /// flops of the library (`map::seq::carriers`).
    pub carriers: Option<crate::ff_extract::Carriers>,
    /// The first region ID that the lowering may take for the adders and carry chains it
    /// builds (the next free region of the design); `None` opens no regions. The regions are
    /// listed in [`Lowered::regions`] in ID order.
    pub arith_regions: Option<u32>,
    /// Open the regions of adders and carry chains (with `arith_regions`). Off with the array
    /// marks on opens only the array regions.
    pub adders: bool,
    /// Open a region for each `onehot_mux` that the frontend marked as the read of an array
    /// (with `arith_regions`).
    pub arrays: bool,
    /// Which sums are lowered as one counter tree and one final adder (`lower/tree.rs`): `All`
    /// (the default, which the flow and the golden side of `synth.check` use) or
    /// `WithProducts`, which gives the chained adders for plain sums (tests use it as the
    /// reference form that a proved tree must equal when it is lowered as chained).
    pub trees: Trees,
    /// With a budget the lowering logs every counter tree (`Lowered::tree_log`), so that the
    /// caller can prove it (`prove::prove_tree`); `None` (the flow of the stage `lower`) logs
    /// nothing and costs nothing.
    pub tree_proof: Option<prove::TreeProof>,
    /// Roots of addend trees that are lowered as chained adders although `trees` would make
    /// a tree of them (never a tree with a product): the trees the proof could not prove.
    pub chain_roots: BTreeSet<OpId>,
    /// A fault of the decoder sharing for the tests of `decoders`: never set by a flow.
    pub decoder_fault: Option<DecoderFault>,
    /// The work counters of the Bit IR the lowering builds; off by default. A test turns them on
    /// to read the rows the passes of the wires visited.
    pub probes: sc_bit::Probes,
    /// Lower an increment, a decrement and a negation as a prefix scan and an xor
    /// (`synth.word.lower_scans`, `lower/scan.rs`). Off for the golden side of `synth.check`,
    /// which keeps the adder form, so the two sides are built apart.
    pub scans: bool,
    /// A fault in the scan lowering, for the tests that must fail (`ScanFault::None` in every
    /// flow).
    #[doc(hidden)]
    pub scan_fault: scan::ScanFault,
    /// A fault in the cast lowering, for the tests that must fail (`CastFault::None` in every
    /// flow).
    #[doc(hidden)]
    pub cast_fault: casts::CastFault,
    /// The free values (`undef` ops) that the golden side of `synth.check` refines to a
    /// constant by a record (`golden_word`): the op lowers to the constant, not to the fill.
    /// Empty in every flow.
    pub undef_consts: std::sync::Arc<BTreeMap<OpId, sc_word::Bits>>,
}

/// Which sums [`LowerOpts::trees`] lowers as one counter tree.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Trees {
    /// Every tree of three addends or more, and every tree with a product.
    All,
    /// Only the trees with a product: a sum of plain addends is chained adders. It stays for the
    /// tests, which compare the chained form with the golden side of a tree that was not
    /// proved; no flow uses it.
    WithProducts,
}

impl Default for LowerOpts {
    fn default() -> LowerOpts {
        LowerOpts {
            datapath: DatapathKnobs::default(),
            carriers: None,
            arith_regions: None,
            adders: true,
            arrays: false,
            trees: Trees::All,
            tree_proof: None,
            chain_roots: BTreeSet::new(),
            decoder_fault: None,
            probes: sc_bit::Probes::default(),
            scans: false,
            scan_fault: scan::ScanFault::None,
            cast_fault: casts::CastFault::None,
            undef_consts: std::sync::Arc::default(),
        }
    }
}

impl LowerOpts {
    /// The options of the flow: with `gating` (`synth.clock_gating.enable`) every register enable
    /// stays on its flop. The stage `lower` and the golden side of `synth.check` and of the register
    /// correspondence take them from here, so all lower the Word IR the same way.
    #[must_use]
    pub fn for_flow(datapath: DatapathKnobs, gating: bool, lib: &MatchLib) -> Self {
        LowerOpts {
            datapath,
            carriers: gating.then(|| crate::map::seq::carriers_for_gating(lib)),
            arith_regions: None,
            adders: true,
            arrays: false,
            trees: Trees::All,
            tree_proof: None,
            chain_roots: BTreeSet::new(),
            decoder_fault: None,
            probes: sc_bit::Probes::default(),
            scans: false,
            scan_fault: scan::ScanFault::None,
            cast_fault: casts::CastFault::None,
            undef_consts: std::sync::Arc::default(),
        }
    }

    /// [`LowerOpts::for_flow`] as the stage `lower` of `synthesize` runs it: the regions of the
    /// adders (and of the array reads, with `datapath.array_marks`) go after the regions of the
    /// design, from `arith_base`, and `scans` is `synth.word.lower_scans`. The stage and the
    /// pass test of `datapath` build their options here.
    #[must_use]
    pub fn in_flow(
        datapath: DatapathKnobs,
        gating: bool,
        lib: &MatchLib,
        arith_base: u32,
        scans: bool,
    ) -> Self {
        let (marks, arrays) = (datapath.arith_marks, datapath.array_marks);
        LowerOpts {
            arith_regions: (marks || arrays).then_some(arith_base),
            adders: marks,
            arrays,
            scans,
            ..LowerOpts::for_flow(datapath, gating, lib)
        }
    }

    /// [`LowerOpts::for_flow`] for the golden side of `synth.check` and of the register
    /// correspondence: no regions, and the sums of plain addends as counter trees like the
    /// netlist, each proved equal to its Word IR sum when the golden side is made
    /// (`prove::prove_tree`, with the budgets `proof`); a tree that is not proved is lowered as
    /// chained adders.
    #[must_use]
    pub fn for_golden(
        datapath: DatapathKnobs,
        gating: bool,
        lib: &MatchLib,
        proof: prove::TreeProof,
    ) -> Self {
        LowerOpts {
            tree_proof: Some(proof),
            ..LowerOpts::for_flow(datapath, gating, lib)
        }
    }
}

/// The options of the golden side of `synth.check`: no regions, the sums of plain addends as
/// proved counter trees (`LowerOpts::for_golden`) with the default budgets of the knobs.
impl From<DatapathKnobs> for LowerOpts {
    fn from(datapath: DatapathKnobs) -> Self {
        LowerOpts {
            datapath,
            tree_proof: Some(prove::TreeProof::default()),
            ..LowerOpts::default()
        }
    }
}

/// The Bit IR literals of each value of a Word IR.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValueMap {
    lits: Vec<Option<Vec<Lit>>>,
    modules: BTreeMap<WModuleId, BModuleId>,
}

impl ValueMap {
    /// The literals of `v`, least significant bit first, or `None` for a value of a library
    /// module or a value that was not lowered.
    #[must_use]
    pub fn get(&self, v: ValueId) -> Option<&[Lit]> {
        self.lits.get(v.index())?.as_deref()
    }

    /// The Bit IR module of a Word IR module.
    #[must_use]
    pub fn module(&self, m: WModuleId) -> Option<BModuleId> {
        self.modules.get(&m).copied()
    }

    /// The Word IR modules that were lowered with their Bit IR modules, by Word IR module
    /// ID.
    pub fn modules(&self) -> impl Iterator<Item = (WModuleId, BModuleId)> + '_ {
        self.modules.iter().map(|(w, b)| (*w, *b))
    }
}

/// The result of [`lower`].
#[derive(Debug)]
pub struct Lowered {
    /// The Bit IR.
    pub bit: BitIr,
    /// The notes of the lowering.
    pub diags: Vec<Diagnostic>,
    /// The literals of each Word IR value.
    pub map: ValueMap,
    /// The arithmetic regions the lowering opened, as name and record; the region `k` has ID
    /// `LowerOpts::arith_regions + k`. The boundary literals are in the Bit IR.
    pub regions: Vec<(String, sc_db::ArithRecord)>,
    /// The addends of the counter tree that each of those regions closes, in the same order;
    /// empty for a region of no tree. Their boundary literals are roles in the Bit IR.
    pub region_addends: Vec<Vec<sc_db::Addend>>,
    /// The log of every counter tree, in lowering order; empty unless
    /// `LowerOpts::tree_proof` is set.
    pub tree_log: Vec<prove::TreeLog>,
}

/// The enable of one tri-state bit and the `tristate` value it comes from.
#[derive(Copy, Clone, Debug)]
pub(crate) struct TriBit {
    pub(crate) en: Lit,
    pub(crate) src: ValueId,
}

/// What is known about the module being lowered.
pub(crate) struct ModState {
    pub(crate) w: WModuleId,
    pub(crate) b: BModuleId,
    /// The bits of the `undef` ops of the module.
    pub(crate) undef_bits: u64,
    /// The bits where a `mux` took the other arm of a don't-care arm.
    pub(crate) dc_arm_bits: u64,
    /// The bits of divides by the constant 0 that were lowered to 0.
    pub(crate) div_zero_bits: u64,
    /// The don't-care bits of the values that have some: `undef`, the bit moves of those,
    /// and a `mux` whose two arms are don't care at a bit. A `mux` takes the other arm at such
    /// a bit; every other reader sees the literal 0. Only values with a don't-care bit are
    /// here, and a value is at most as wide as its op, so the map is bounded by the ops of the
    /// module that move bits of a don't care.
    pub(crate) dc: BTreeMap<ValueId, Vec<bool>>,
    /// The placeholders of values that an op read before it was lowered.
    holders: BTreeMap<ValueId, Vec<Lit>>,
    /// The placeholders whose value exists, with the literal that replaces each. They are
    /// resolved in one pass at the end of the module.
    pending: Vec<(sc_bit::NodeId, Lit)>,
    /// The data inputs that are set at the end.
    pub(crate) late: Vec<state::Late>,
    /// The tri-state bits of the values that have some.
    pub(crate) tri: BTreeMap<ValueId, Vec<Option<TriBit>>>,
    /// The `tristate` ops of the module, with their results.
    pub(crate) tri_ops: Vec<(OpId, ValueId)>,
    /// The `tristate` results that reached a port.
    pub(crate) tri_used: BTreeSet<ValueId>,
    /// The `tristate` results that have an error already.
    pub(crate) tri_reported: BTreeSet<ValueId>,
    /// The module has a tri-state port.
    pub(crate) has_tri: bool,
    /// The `inout` ports and the instances, for the wires.
    pub(crate) wires: wires::WireRefs,
}

/// The state of one lowering.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each option of the lowering"
)]
pub(crate) struct Lowerer<'a> {
    pub(crate) word: &'a WordIr,
    pub(crate) libs: &'a LibSet,
    pub(crate) lib: &'a MatchLib,
    /// The controls that the usable flops of `lib` can carry.
    pub(crate) carriers: crate::ff_extract::Carriers,
    pub(crate) bit: BitIr,
    /// The gates of the module being lowered by (is XOR, fanin, fanin, region): the gate
    /// helpers reuse a gate that exists. Only looked up, never iterated, so it cannot reach an
    /// output. It is empty between modules and while placeholders are resolved.
    pub(crate) strash: sc_bit::hash::HashTable,
    /// The AIG level of each gate the helpers made in the module being lowered, by node
    /// number (an AND is one level, an XOR two); a node that is not here (an input, a register
    /// output, a placeholder) is at level 0. Looked up only, and emptied with `strash`.
    pub(crate) levels: HashMap<u32, u32>,
    /// The live ops of each module, by module index, in ID order.
    pub(crate) ops_by_module: Vec<Vec<OpId>>,
    vals: Vec<Option<Vec<Lit>>>,
    pub(crate) bmods: BTreeMap<WModuleId, BModuleId>,
    /// The modules with a tri-state port.
    pub(crate) tri_modules: BTreeSet<WModuleId>,
    /// The modules with an error.
    pub(crate) bad_modules: BTreeSet<WModuleId>,
    pub(crate) diags: Vec<Diagnostic>,
    pub(crate) failed: bool,
    /// The first region ID for the arithmetic regions, if they are opened.
    pub(crate) arith_base: Option<u32>,
    /// Whether adders and carry chains open regions.
    pub(crate) adders: bool,
    /// Whether a marked array read opens a region.
    pub(crate) arrays: bool,
    /// The addend trees of the module being lowered, by root, and the ops inside them (their
    /// values are never made).
    pub(crate) trees: BTreeMap<OpId, tree::Tree>,
    /// Which trees are planned (`LowerOpts::trees`).
    pub(crate) trees_mode: Trees,
    pub(crate) tree_skip: BTreeSet<OpId>,
    /// The `eq` ops of the module that are built through shared predecoders (`lower/cmp.rs`).
    pub(crate) decoders: BTreeMap<OpId, cmp::DecoderPlan>,
    /// The fault of the decoder sharing, a test hook.
    pub(crate) decoder_fault: Option<DecoderFault>,
    /// Whether the decoders are built through shared predecoders (`datapath.decoder_sharing`).
    pub(crate) decoder_sharing: bool,
    /// The arithmetic regions opened so far.
    pub(crate) arith_new: Vec<(String, sc_db::ArithRecord)>,
    /// The addends of each of them, in the same order (empty for an adder of no tree).
    pub(crate) arith_addends: Vec<Vec<sc_db::Addend>>,
    /// The regions opened so far in each module, by kind: the number in the next name.
    pub(crate) arith_count: BTreeMap<(u32, sc_db::ArithKind), u32>,
    /// Whether the counter trees are logged (`LowerOpts::tree_proof`).
    pub(crate) log_trees: bool,
    /// The roots lowered as chained adders (`LowerOpts::chain_roots`).
    pub(crate) chain_roots: BTreeSet<OpId>,
    /// Whether increments, decrements and negations are lowered as scans.
    pub(crate) scans: bool,
    pub(crate) scan_fault: scan::ScanFault,
    pub(crate) cast_fault: casts::CastFault,
    /// The refined free values (`LowerOpts::undef_consts`).
    pub(crate) undef_consts: std::sync::Arc<BTreeMap<OpId, sc_word::Bits>>,
    /// Whether the adders of the Dadda stage are logged now: while the matrix of a logged tree
    /// is summed.
    pub(crate) log_cells: bool,
    /// The adders of the tree being summed, and its two rows.
    pub(crate) cell_log: Vec<prove::CellLog>,
    pub(crate) last_rows: Option<prove::Rows>,
    /// The logs of the trees lowered so far.
    pub(crate) tree_log: Vec<prove::TreeLog>,
}

/// Lowers the Word IR `word` to a Bit IR. `libs` and `lib` give the cells of the library
/// modules and the tri-state cell.
///
/// The Word IR should pass its verifier; this function does not panic on one that does not.
///
/// # Errors
/// All the diagnostics, notes included, when any is an error: `WRD0140` for an op that is not
/// legal at the expand stage (checked first, nothing is lowered), `SYN0101` for an op that has no
/// lowering, `SYN0103` and `SYN0105` for tri-state drivers, `SYN0106` for an instance of a
/// module with a tri-state port, `SYN0107` for ops that cannot be ordered, `SYN0108`,
/// `SYN0111` for a library module that does not match the library, and the
/// builder errors of the Bit IR.
pub fn lower(
    word: &WordIr,
    libs: &LibSet,
    lib: &MatchLib,
    opts: &LowerOpts,
) -> Result<Lowered, Vec<Diagnostic>> {
    lower_with(word, libs, lib, opts, &|_, _| {})
}

/// [`lower`] that reports `progress(done, total)` in modules after each module.
///
/// # Errors
/// As [`lower`].
pub fn lower_with(
    word: &WordIr,
    libs: &LibSet,
    lib: &MatchLib,
    opts: &LowerOpts,
    progress: &dyn Fn(u64, u64),
) -> Result<Lowered, Vec<Diagnostic>> {
    lower_live(word, libs, lib, opts, progress, &Live::none())
}

/// [`lower_with`] that opens a unit of `live` named after the module while it is lowered (one
/// at a time: the modules are lowered in order).
///
/// # Errors
/// As [`lower`].
pub fn lower_live(
    word: &WordIr,
    libs: &LibSet,
    lib: &MatchLib,
    opts: &LowerOpts,
    progress: &dyn Fn(u64, u64),
    live: &Live,
) -> Result<Lowered, Vec<Diagnostic>> {
    let illegal = sc_word::check_stage(word, sc_word::Stage::ExpandShiftx);
    if !illegal.is_empty() {
        return Err(illegal);
    }
    let top = tracing::info_span!(
        "lower",
        modules = tracing::field::Empty,
        ops = tracing::field::Empty,
        bit_nodes = tracing::field::Empty,
    );
    let _top = top.enter();
    let mut l = {
        let _s = tracing::info_span!("lower_setup").entered();
        let mut l = Lowerer::new(word, libs, lib);
        if let Some(c) = &opts.carriers {
            l.carriers = c.clone();
        }
        l.bit.set_probes(opts.probes.clone());
        l.arith_base = opts.arith_regions;
        l.adders = opts.adders;
        l.arrays = opts.arrays;
        l.trees_mode = opts.trees;
        l.decoder_fault = opts.decoder_fault;
        l.decoder_sharing = opts.datapath.decoder_sharing;
        l.log_trees = opts.tree_proof.is_some();
        l.chain_roots.clone_from(&opts.chain_roots);
        l.scans = opts.scans;
        l.scan_fault = opts.scan_fault;
        l.cast_fault = opts.cast_fault;
        l.undef_consts = std::sync::Arc::clone(&opts.undef_consts);
        l
    };
    let order = {
        let _s = tracing::info_span!("module_order").entered();
        l.module_order()
    };
    top.record("modules", order.len());
    top.record("ops", l.ops_by_module.iter().map(Vec::len).sum::<usize>());
    let total = order.len() as u64;
    progress(0, total);
    for (i, m) in order.into_iter().enumerate() {
        {
            let _unit = live.unit(word.module_name(m));
            l.lower_module(m);
        }
        progress(i as u64 + 1, total);
    }
    top.record("bit_nodes", l.bit.node_count());
    if l.failed {
        return Err(l.diags);
    }
    Ok(Lowered {
        bit: l.bit,
        diags: l.diags,
        map: ValueMap {
            lits: l.vals,
            modules: l.bmods,
        },
        regions: l.arith_new,
        region_addends: l.arith_addends,
        tree_log: l.tree_log,
    })
}

impl<'a> Lowerer<'a> {
    pub(crate) fn new(word: &'a WordIr, libs: &'a LibSet, lib: &'a MatchLib) -> Lowerer<'a> {
        let mut ops_by_module =
            vec![Vec::new(); word.modules().last().map_or(0, |m| m.index() + 1)];
        for i in 0..word.op_count() {
            let op = OpId::new(i);
            if word.is_alive(op) {
                let m = word.op_module(op).index();
                if m < ops_by_module.len() {
                    ops_by_module[m].push(op);
                }
            }
        }
        Lowerer {
            word,
            libs,
            lib,
            carriers: crate::map::seq::carriers(lib),
            bit: BitIr::new(),
            strash: sc_bit::hash::HashTable::new(),
            levels: HashMap::new(),
            ops_by_module,
            vals: vec![None; word.value_count() as usize],
            bmods: BTreeMap::new(),
            tri_modules: BTreeSet::new(),
            bad_modules: BTreeSet::new(),
            diags: Vec::new(),
            failed: false,
            arith_base: None,
            adders: true,
            arrays: false,
            trees: BTreeMap::new(),
            trees_mode: Trees::All,
            tree_skip: BTreeSet::new(),
            decoders: BTreeMap::new(),
            decoder_fault: None,
            decoder_sharing: true,
            arith_new: Vec::new(),
            arith_addends: Vec::new(),
            arith_count: BTreeMap::new(),
            log_trees: false,
            chain_roots: BTreeSet::new(),
            scans: false,
            scan_fault: scan::ScanFault::None,
            cast_fault: casts::CastFault::None,
            undef_consts: std::sync::Arc::default(),
            log_cells: false,
            cell_log: Vec::new(),
            last_rows: None,
            tree_log: Vec::new(),
        }
    }

    /// Records an error.
    pub(crate) fn error(&mut self, d: Diagnostic) {
        self.diags.push(d);
        self.failed = true;
    }

    /// The modules to lower, each after the modules it instantiates; otherwise in ID order.
    fn module_order(&self) -> Vec<WModuleId> {
        let mut order = Vec::new();
        let mut seen = BTreeSet::new();
        for root in self.word.modules() {
            if self.word.is_library(root) || !seen.insert(root) {
                continue;
            }
            // Each frame is a module and the position of the next op to look at.
            let mut stack = vec![(root, 0usize)];
            while let Some((m, at)) = stack.pop() {
                let ops = &self.ops_by_module[m.index()];
                let mut next = at;
                let mut descend = None;
                while next < ops.len() {
                    let op = ops[next];
                    next += 1;
                    if self.word.op_kind(op) == OpKind::Inst {
                        let callee = WModuleId::new(self.word.op_attr(op)[0]);
                        if !self.word.is_library(callee) && seen.insert(callee) {
                            descend = Some(callee);
                            break;
                        }
                    }
                }
                match descend {
                    Some(c) => {
                        stack.push((m, next));
                        stack.push((c, 0));
                    }
                    None => order.push(m),
                }
            }
        }
        order
    }

    /// The literals of `v`; a placeholder for each bit when `v` is not lowered yet.
    pub(crate) fn operand(&mut self, md: &mut ModState, v: ValueId) -> R<Vec<Lit>> {
        if let Some(l) = self.vals.get(v.index()).and_then(|l| l.as_ref()) {
            return Ok(l.clone());
        }
        if let Some(h) = md.holders.get(&v) {
            return Ok(h.clone());
        }
        let width = self.word.value_width(v);
        let mut holder = Vec::with_capacity(width as usize);
        for _ in 0..width {
            // A node that nothing else shares; `set` replaces its uses.
            holder.push(self.bit.and(md.b, Lit::TRUE, Lit::TRUE, None)?);
        }
        md.holders.insert(v, holder.clone());
        Ok(holder)
    }

    /// Records the literals of `v` and replaces its placeholders.
    fn set(&mut self, md: &mut ModState, v: ValueId, lits: Vec<Lit>) {
        if let Some(holder) = md.holders.remove(&v) {
            md.pending.extend(
                holder
                    .iter()
                    .zip(&lits)
                    .map(|(old, new)| (old.node(), *new)),
            );
        }
        if let Some(slot) = self.vals.get_mut(v.index()) {
            *slot = Some(lits);
        }
    }

    fn lower_module(&mut self, wm: WModuleId) {
        let span = tracing::info_span!(
            "lower_module",
            module = self.word.module_name(wm),
            ops = self.ops_by_module[wm.index()].len(),
            bit_nodes = tracing::field::Empty,
        );
        let _span = span.enter();
        let nodes_before = self.bit.node_count();
        let was_failed = self.failed;
        self.failed = false;
        let mark = self.bit.mark();
        self.strash.clear();
        self.levels.clear();
        let b = self.bit.add_module(self.word.module_name(wm));
        self.bmods.insert(wm, b);
        let mut md = ModState {
            w: wm,
            b,
            undef_bits: 0,
            dc_arm_bits: 0,
            div_zero_bits: 0,
            dc: BTreeMap::new(),
            holders: BTreeMap::new(),
            pending: Vec::new(),
            late: Vec::new(),
            tri: BTreeMap::new(),
            tri_ops: Vec::new(),
            tri_used: BTreeSet::new(),
            tri_reported: BTreeSet::new(),
            has_tri: false,
            wires: wires::WireRefs::default(),
        };
        self.lower_inouts(&mut md);
        let ops = self.ops_by_module[wm.index()].clone();
        {
            let _s = tracing::info_span!("lower_inputs").entered();
            for op in &ops {
                if self.word.op_kind(*op) == OpKind::Input {
                    self.lower_input(&mut md, *op);
                }
            }
        }
        let body: Vec<OpId> = ops
            .iter()
            .copied()
            .filter(|o| !matches!(self.word.op_kind(*o), OpKind::Input | OpKind::Output))
            .collect();
        {
            let _s = tracing::info_span!("lower_body", ops = body.len()).entered();
            self.lower_body(&mut md, &body);
        }
        {
            let _s = tracing::info_span!("set_data", registers = md.late.len()).entered();
            self.set_data(&mut md);
        }
        {
            let pending = std::mem::take(&mut md.pending);
            // Resolving rewrites fanins, so the keys would be stale.
            self.strash = sc_bit::hash::HashTable::new();
            let _s =
                tracing::info_span!("resolve_placeholders", placeholders = pending.len()).entered();
            if let Err(e) = self.bit.resolve_placeholders_since(mark, &pending) {
                self.error(e);
            }
        }
        {
            let _s = tracing::info_span!("lower_outputs").entered();
            for op in &ops {
                if self.word.op_kind(*op) == OpKind::Output {
                    self.lower_output(&mut md, *op);
                }
            }
        }
        self.lower_wires(&mut md);
        self.check_tri_unused(&mut md);
        self.module_notes(&md, wm);
        if md.has_tri {
            self.tri_modules.insert(wm);
        }
        if self.failed {
            self.bad_modules.insert(wm);
        }
        span.record("bit_nodes", self.bit.node_count() - nodes_before);
        self.failed |= was_failed;
    }

    /// The notes of a module about the bits that were lowered to a fixed value.
    fn module_notes(&mut self, md: &ModState, wm: WModuleId) {
        let name = self.word.module_name(wm);
        if md.undef_bits > 0 {
            self.diags.push(Diagnostic::new(
                SYN0102,
                format!(
                    "module {name}: {} bits of undef were lowered to 0",
                    md.undef_bits
                ),
            ));
        }
        if md.dc_arm_bits > 0 {
            self.diags.push(Diagnostic::new(
                SYN0129,
                format!(
                    "module {name}: {} bits of a select took the other arm of an undef",
                    md.dc_arm_bits
                ),
            ));
        }
        if md.div_zero_bits > 0 {
            self.diags.push(Diagnostic::new(
                SYN0113,
                format!(
                    "module {name}: {} bits of a divide by the constant 0 were lowered to 0",
                    md.div_zero_bits
                ),
            ));
        }
    }

    fn lower_input(&mut self, md: &mut ModState, op: OpId) {
        let name = self
            .word
            .str(StrId::new(self.word.op_attr(op)[0]))
            .to_owned();
        let v = ValueId::new(self.word.op_results(op).start);
        let mut lits = Vec::new();
        for k in 0..self.word.value_width(v) {
            match self.bit.add_input(md.b, &name, k) {
                Ok(l) => lits.push(l),
                Err(e) => {
                    self.error(e);
                    lits.push(Lit::FALSE);
                }
            }
        }
        if self.word.port_is_vector(op) && lits.len() == 1 && lits[0] != Lit::FALSE {
            self.mark_last_port();
        }
        self.set(md, v, lits);
    }

    /// Gives the port bit made last the vector mark of its Word IR port.
    pub(crate) fn mark_last_port(&mut self) {
        if let Some(p) = self.bit.last_port()
            && let Err(e) = self.bit.set_port_vector(p)
        {
            self.error(e);
        }
    }

    /// The values an op needs before it can be lowered. A register and a latch do not need
    /// their data: it is set at the end.
    fn needs(&self, op: OpId) -> Vec<ValueId> {
        if self.tree_skip.contains(&op) {
            // Inside a tree: its value is never made, so it waits for nothing.
            return Vec::new();
        }
        if let Some(t) = self.trees.get(&op) {
            let mut v = t.leaves();
            v.sort_unstable();
            v.dedup();
            return v;
        }
        let mut args = self.word.op_args(op);
        match self.word.op_kind(op) {
            OpKind::Reg => {
                args.remove(1);
            }
            OpKind::Latch => {
                args.truncate(1);
            }
            _ => {}
        }
        args.sort_unstable();
        args.dedup();
        args
    }

    fn lower_body(&mut self, md: &mut ModState, body: &[OpId]) {
        let n = body.len();
        self.plan_trees(md.w, body);
        self.plan_decoders(md.w, body);
        let mut remaining = vec![0usize; n];
        let mut waiting: BTreeMap<ValueId, Vec<usize>> = BTreeMap::new();
        let mut ready = BinaryHeap::new();
        for (i, op) in body.iter().enumerate() {
            for v in self.needs(*op) {
                if self.vals[v.index()].is_none() {
                    remaining[i] += 1;
                    waiting.entry(v).or_default().push(i);
                }
            }
            if remaining[i] == 0 {
                ready.push(Reverse(i));
            }
        }
        let mut done = vec![false; n];
        let mut count = 0;
        while count < n {
            let i = if let Some(Reverse(i)) = ready.pop() {
                i
            } else if let Some(i) = (0..n).find(|i| {
                !done[*i]
                    && matches!(
                        self.word.op_kind(body[*i]),
                        OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Inst
                    )
            }) {
                i
            } else {
                // Only combinational ops remain, and they wait for each other.
                let first = (0..n).find(|i| !done[*i]).map_or(body[0], |i| body[i]);
                self.error(Diagnostic::new(
                    SYN0107,
                    format!(
                        "module {}: {first} and {} more ops wait for each other",
                        self.word.module_name(md.w),
                        n - count - 1
                    ),
                ));
                for i in 0..n {
                    if !done[i] {
                        self.fail_op(md, body[i]);
                    }
                }
                return;
            };
            if done[i] {
                continue;
            }
            done[i] = true;
            count += 1;
            if self.tree_skip.contains(&body[i]) {
                // Its rows are made by the root of its tree; its value is never made.
                continue;
            }
            let results = self.lower_op(md, body[i]);
            for (v, lits) in self.word.op_results(body[i]).zip(results) {
                let v = ValueId::new(v);
                self.set(md, v, lits);
                for c in waiting.remove(&v).unwrap_or_default() {
                    remaining[c] = remaining[c].saturating_sub(1);
                    if remaining[c] == 0 && !done[c] {
                        ready.push(Reverse(c));
                    }
                }
            }
        }
    }

    /// Gives the results of `op` the value 0, so that the ops that read them can go on.
    fn fail_op(&mut self, md: &mut ModState, op: OpId) {
        for r in self.word.op_results(op) {
            let v = ValueId::new(r);
            let zeros = vec![Lit::FALSE; self.word.value_width(v) as usize];
            self.set(md, v, zeros);
        }
    }

    /// The span of an op with a counter tree, an array or a barrel shifter, named by kind. The
    /// cheap ops are covered by the span of the module body.
    fn heavy_span(&self, op: OpId, kind: OpKind) -> Option<tracing::span::EnteredSpan> {
        let heavy = match kind {
            OpKind::Mul
            | OpKind::Macc
            | OpKind::DivU
            | OpKind::DivS
            | OpKind::ModU
            | OpKind::ModS
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS => true,
            OpKind::Add => self.word.op_args(op).len() > 2 || self.trees.contains_key(&op),
            OpKind::Sub | OpKind::Neg => self.trees.contains_key(&op),
            _ => false,
        };
        heavy.then(|| {
            let width = self
                .word
                .op_results(op)
                .next()
                .map_or(0, |v| self.word.value_width(ValueId::new(v)));
            tracing::info_span!("lower_op", kind = ?kind, width).entered()
        })
    }

    /// The literals of each result of `op`. An error is recorded, and the results are 0.
    fn lower_op(&mut self, md: &mut ModState, op: OpId) -> Vec<Vec<Lit>> {
        let kind = self.word.op_kind(op);
        if kind != OpKind::Concat {
            self.check_tri_operands(md, op);
        }
        let one = |r: R<Vec<Lit>>| r.map(|l| vec![l]);
        let _heavy = self.heavy_span(op, kind);
        let result = match kind {
            OpKind::Const
            | OpKind::Undef
            | OpKind::Extract
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext => one(self.lower_bits(md, op, kind)),
            OpKind::Concat => {
                let r = self.lower_bits(md, op, kind);
                self.concat_tri(md, op);
                one(r)
            }
            OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::Not
            | OpKind::AndR
            | OpKind::OrR
            | OpKind::XorR => one(self.lower_logic(md, op, kind)),
            OpKind::Add | OpKind::Sub | OpKind::Neg if self.trees.contains_key(&op) => {
                one(self.lower_tree(md, op))
            }
            OpKind::Add if self.word.op_args(op).len() == 2 => one(self.lower_addsub(md, op, kind)),
            OpKind::Add => one(self.lower_add_n(md, op)),
            OpKind::Sub | OpKind::Neg => one(self.lower_addsub(md, op, kind)),
            OpKind::Mul => one(self.lower_mul(md, op)),
            OpKind::Macc => one(self.lower_macc(md, op)),
            OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => {
                one(self.lower_div(md, op, kind))
            }
            OpKind::Icmp => one(self.lower_icmp(md, op)),
            OpKind::Shl | OpKind::ShrU | OpKind::ShrS => one(self.lower_shift(md, op, kind)),
            OpKind::Bitcast | OpKind::Freeze => one(self.lower_cast(md, op, kind)),
            OpKind::Mux => one(self.lower_mux(md, op)),
            OpKind::OnehotMux => one(self.lower_onehot(md, op)),
            OpKind::Tristate => one(self.lower_tristate(md, op)),
            OpKind::Reg => one(self.lower_reg(md, op)),
            OpKind::Latch => one(self.lower_latch(md, op)),
            OpKind::ClockGate => one(self.lower_clock_gate(md, op)),
            OpKind::Inst => self.lower_inst(md, op),
            _ => Err(Diagnostic::new(
                SYN0101,
                format!(
                    "module {}: {op} ({}) with {} operands has no lowering to the Bit IR",
                    self.word.module_name(md.w),
                    kind.name(),
                    self.word.op_args(op).len()
                ),
            )),
        };
        match result {
            Ok(r) => r,
            Err(d) => {
                self.error(d);
                self.word
                    .op_results(op)
                    .map(|r| vec![Lit::FALSE; self.word.value_width(ValueId::new(r)) as usize])
                    .collect()
            }
        }
    }
}
