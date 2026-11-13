//! The gain-based mapper as a cover engine (`map.cost_model = gain`).
//!
//! [`GainEngine`] implements [`CoverEngine`] with Hu, Watanabe, Kondratyev and Marek-Sadowska,
//! "Gain-based technology mapping for discrete-size cell libraries", DAC 2003 (key `hu03`): the
//! forward phase of section 3.1 (`gain::forward`), the selection and refinement of sections 3.2.1
//! and 3.2.3 (`gain::select_refined`), then duplication, sizing and merging of sections 3.2.2,
//! 3.2.4 and 3.2.5 (`gain_time::Net::finish`). This file adds only what the flow gives it and
//! what the engine has to turn into the cover data model.
//!
//! What the engine reads, per module:
//!
//! - the nodes: the sources (module inputs, register outputs and the like) and the logic nodes in
//!   the topological order of the area cover; the matches of a logic node are the cut matches of
//!   its priority cuts (`MatchLib::matches_all`) that lie in a gain class, one per (class, phase,
//!   leaves);
//! - the arrival of each source from the module times (the provider's boundary times of an
//!   earlier netlist; 0 without them) and its drive (the designer's in Hu, p. 575): a register
//!   output has the max load of its flop (EQ3 and EQ4 on the clock-to-output arc of the cell
//!   of the binding), an input port with `set_driving_cell` the max load of that cell (its
//!   class, else its own fit), an input without one is an ideal driver by the semantics of the
//!   constraints (`IDEAL_LOAD_FF`); a cell with no usable fit leaves the source ideal with the
//!   note `SYN0454`;
//! - the outputs: each demanded literal that a gate has to drive, with the load of its sinks
//!   (`netlist::demand_caps` plus `C_2pin` for each sink, the wire of a pin as for a cell
//!   reader) and the required time of the module times, if it has one.
//!
//! What it gives back: the gates of `Net::cover` with the pins in master pin order (a class
//! lists its inputs in the variable order of its truth table, the cover in pin order), no wires,
//! the Liberty area, the copies and the notes of the selection and of the passes.
//!
//! The cuts are ranked by arrival under the class delays (`ClassDelay`, the class delay `d` of
//! each cell, no wire, no fanout term) with the area slot: Hu enumerates all tree matches
//! (p. 576), our matches are cut matches and the priority-cut limit keeps only some of them,
//! so the ranking by arrival keeps the fast ones, which the selection needs under a required
//! time (Mishchenko et al., ICCAD 2007, rank by arrival for delay). A cut that is a wire or a constant gives no match; a library without a
//! wire-load model has `C_2pin` 0 with the note `SYN0426`.
//!
//! Serial and parallel: one cover is the ordered backward phase of Hu (see `gain.rs`), the
//! forward phase is parallel per level, and modules run in parallel as for every cover. The
//! result does not depend on the thread count. Memory: the nodes of the module, their matches
//! and fronts, and the selected network.

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, Lit, NodeId};
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::Library;

use super::cost::CostModel;
use super::cover::{reduce, topological};
use super::delay::{FS_INF, Fs, MatchDelay, ModuleTimes, fs_of_ps};
use super::engine::{CoverEngine, CoverInput, CoverResult, EngineStats};
use super::gain::{
    ClassIndex, Drive, Fronts, GainError, GainMatch, GainNode, Leaf, Output, Problem, SelectError,
    forward, select_refined,
};
use super::gain_time::{Net, TimeError, per_pin};
use crate::codes::{
    SYN0426, SYN0438, SYN0443, SYN0444, SYN0445, SYN0446, SYN0447, SYN0448, SYN0449, SYN0453,
    SYN0454, SYN0456, SYN0457, SYN0459, SYN0460,
};
use crate::matchlib::dont_use::DontUse;
use crate::matchlib::gain::{GainExclude, GainLib};
use crate::timing::{NetShape, WireModel, WlmWire};

/// The max load of the ideal driver of a source in fF.
pub const IDEAL_LOAD_FF: f64 = 1e12;

/// The gain classes of the library, the cell index of the classes, `C_2pin` and the reference
/// capacitance, made once for a map.
#[derive(Clone, Debug)]
pub struct GainModel {
    /// The classes at the global gain.
    pub classes: GainLib,
    /// Cell to class.
    pub index: ClassIndex,
    /// The capacitance of a two-pin wire in fF: the wire-load model of the library at fanout 1.
    pub c2pin_ff: f64,
    /// The capacitance in fF of a sink that has no pin of its own: the input of the smallest
    /// inverter class member.
    pub c_ref_ff: f64,
    /// The library the classes name cells of.
    pub library: Arc<Library>,
    /// The notes of the build: the cells left out of the classes, a missing wire-load model
    /// (`SYN0426`) and ignored `wire_load_selection` groups (`SYN0456`).
    pub notes: Vec<Diagnostic>,
}

impl GainModel {
    /// The model of the library set at the global gain `global_gain`.
    ///
    /// # Errors
    /// `SYN0453` for a set of other than one library; the errors of [`GainLib::new`]
    /// (`SYN0428` to `SYN0430`, `SYN0434`); `SYN0427` and `SYN0437` of the wire-load model.
    pub fn new(
        libs: &LibSet,
        dont_use: &DontUse,
        exclude: &GainExclude,
        global_gain: f64,
    ) -> Result<GainModel, Vec<Diagnostic>> {
        let [one] = libs.libs.as_slice() else {
            return Err(vec![Diagnostic::new(
                SYN0453,
                format!(
                    "the library set has {} libraries; the gain model reads exactly one",
                    libs.libs.len()
                ),
            )]);
        };
        let library: &Library = &one.library;
        let classes = GainLib::new(library, dont_use, exclude, global_gain)?;
        let mut notes = classes.notes.clone();
        let c2pin_ff = match WlmWire::new(&library.wire_loads) {
            Ok(w) => w
                .net(&NetShape {
                    sinks: 1,
                    pin_cap_ff: 0.0,
                })
                .map_or(0.0, |n| n.cap_ff),
            Err(d) if *d.code() == SYN0426 => {
                notes.push(d);
                0.0
            }
            Err(d) => return Err(vec![d]),
        };
        if !library.wire_loads.selections.is_empty() {
            notes.push(Diagnostic::new(
                SYN0456,
                format!(
                    "library `{}` has {} `wire_load_selection` group(s), which are ignored: the design area is not known at the map, so the default wire-load model gives `C_2pin`",
                    library.name,
                    library.wire_loads.selections.len()
                ),
            ));
        }
        let c_ref_ff = classes
            .classes
            .iter()
            .find(|c| c.inputs == 1 && c.bits == 0b01)
            .and_then(|c| c.c_in_ff.first().copied())
            .unwrap_or(0.0);
        let index = ClassIndex::new(&classes);
        Ok(GainModel {
            classes,
            index,
            c2pin_ff,
            c_ref_ff,
            library: Arc::clone(&one.library),
            notes,
        })
    }
}

/// The driving cells of the inputs of one module: module, then input literal, cell and output pin.
pub type InputDrives = (BModuleId, Vec<(Lit, LibCellId, u16)>);

/// What a gain map reads: the model and the times of the modules.
#[derive(Clone, Copy)]
pub struct GainRun<'a> {
    /// The classes and wire capacitance.
    pub model: &'a GainModel,
    /// The times of the modules, ascending by module; a module without an entry has inputs at 0
    /// and unconstrained outputs. Empty without an earlier netlist.
    pub times: &'a [(BModuleId, ModuleTimes)],
    /// The cell that drives each input port with `set_driving_cell` and its output pin, per
    /// module ascending, each list ascending by literal.
    pub drives: &'a [InputDrives],
}

impl GainRun<'_> {
    /// The driving cells of the inputs of module `m`.
    #[must_use]
    pub fn drives_of(&self, m: BModuleId) -> &[(Lit, LibCellId, u16)] {
        self.drives
            .binary_search_by_key(&m.raw(), |e| e.0.raw())
            .map_or(&[], |i| self.drives[i].1.as_slice())
    }

    /// The times of module `m`.
    #[must_use]
    pub fn of(&self, m: BModuleId) -> Option<&ModuleTimes> {
        self.times
            .binary_search_by_key(&m.raw(), |e| e.0.raw())
            .ok()
            .map(|i| &self.times[i].1)
    }
}

/// What the engine reads for one module.
#[derive(Clone, Copy)]
pub struct GainModule<'a> {
    /// The model.
    pub model: &'a GainModel,
    /// The times of the module, if the map has any.
    pub times: Option<&'a ModuleTimes>,
    /// The capacitance of the sink of each demand, by position (`netlist::demand_caps`).
    pub caps: &'a [f64],
    /// The driving cell and output pin of the inputs with `set_driving_cell`, ascending by
    /// literal.
    pub drives: &'a [(Lit, LibCellId, u16)],
    /// The register outputs: node, cell and output pin of the binding, ascending by node.
    pub regs: &'a [(u32, LibCellId, u16)],
}

/// The delay of a match under the gain classes: the class delay `d` of the cell, in fs; a cell
/// in no class is no candidate. No wire and no fanout term: `d` is Hu's delay of a stage at its
/// target gain. It ranks the cuts of the gain engine.
pub struct ClassDelay<'a> {
    /// The model.
    pub model: &'a GainModel,
}

impl MatchDelay for ClassDelay<'_> {
    fn name(&self) -> &'static str {
        "gain classes"
    }

    fn pin_delay(&self, cell: LibCellId, _pin: u16, _load_ff: f64) -> Option<Fs> {
        let c = self.model.index.class_of(cell)?;
        fs_of_ps(self.model.classes.classes.get(c as usize)?.delay_ps)
    }

    fn fanout_delay(&self, _load_ff: f64, _cell: LibCellId) -> Fs {
        0
    }

    fn c_ref_ff(&self) -> f64 {
        self.model.c_ref_ff
    }
}

/// The gain-based mapper.
pub struct GainEngine<'a> {
    module: GainModule<'a>,
}

impl<'a> GainEngine<'a> {
    /// The engine for one module.
    #[must_use]
    pub fn new(module: GainModule<'a>) -> GainEngine<'a> {
        GainEngine { module }
    }
}

/// The diagnostic of a forward-phase error in module `module`; `raw` gives the node of the
/// design for a dense index.
#[must_use]
pub fn gain_diagnostic(e: &GainError, module: &str, raw: impl Fn(u32) -> u32) -> Diagnostic {
    match e {
        GainError::BadWireCap(c) => Diagnostic::new(
            SYN0443,
            format!("module `{module}`: the wire capacitance of the gain mapper is {c} fF"),
        ),
        GainError::BadDrive { node } => Diagnostic::new(
            SYN0444,
            format!(
                "module `{module}`: the source node {} of the gain mapper has an invalid drive",
                raw(*node)
            ),
        ),
        GainError::BadMatch { node, index } => Diagnostic::new(
            SYN0445,
            format!(
                "module `{module}`: match {index} of node {} of the gain mapper is malformed",
                raw(*node)
            ),
        ),
        GainError::NotTopological { node, leaf } => Diagnostic::new(
            SYN0446,
            format!(
                "module `{module}`: node {} of the gain mapper has the leaf {}, which is not an earlier node",
                raw(*node),
                raw(*leaf)
            ),
        ),
        GainError::BadClass { class } => Diagnostic::new(
            SYN0447,
            format!(
                "module `{module}`: gain class {class} has a delay that is not finite and above 0"
            ),
        ),
    }
}

/// The diagnostic of a selection error in module `module`.
#[must_use]
pub fn select_diagnostic(e: &SelectError, module: &str, raw: impl Fn(u32) -> u32) -> Diagnostic {
    match e {
        SelectError::BadOutput { index } => Diagnostic::new(
            SYN0448,
            format!("module `{module}`: output {index} of the gain mapper is malformed"),
        ),
        SelectError::NoSolution { node, phase } => Diagnostic::new(
            SYN0449,
            format!(
                "module `{module}`: no gain solution serves node {} phase {phase}: no cell of the gain classes covers it or can drive the load of a reader",
                raw(*node)
            ),
        ),
    }
}

/// The nodes that are a wire: a node with a cut that depends on no leaf (a constant) or on one
/// (the leaf or its complement), resolved through earlier wires to `(node, complemented)`, as
/// the area cover takes them. The constant is node 0.
fn aliases(input: &CoverInput<'_>, logic: &[u32]) -> BTreeMap<u32, (u32, bool)> {
    let mut alias: BTreeMap<u32, (u32, bool)> = BTreeMap::new();
    for &n in logic {
        for c in input.cuts.mappable(NodeId::new(n)) {
            let (keep, tt) = reduce(c);
            let to = match keep.len() {
                0 => (0, tt & 1 == 1),
                1 => {
                    let leaf = c.leaves()[keep[0]].raw();
                    let flip = tt & 0b11 == 0b01;
                    alias
                        .get(&leaf)
                        .map_or((leaf, flip), |&(r, f)| (r, f ^ flip))
                }
                _ => continue,
            };
            alias.insert(n, to);
            break;
        }
    }
    alias
}

impl CoverEngine for GainEngine<'_> {
    #[allow(
        clippy::too_many_lines,
        reason = "one pass: nodes, matches, outputs, selection, timing, the cover"
    )]
    fn cover(
        &self,
        input: &CoverInput<'_>,
        _cost: &dyn CostModel,
    ) -> Result<CoverResult, Diagnostic> {
        let model = self.module.model;
        let lib = input.lib;
        let name = input.ir.module_name(input.module);
        let logic: Vec<u32> = topological(input.ir, input.cuts);
        let alias = aliases(input, &logic);
        let resolve = |n: u32, flip: bool| alias.get(&n).map_or((n, flip), |&(r, f)| (r, f ^ flip));
        // The nodes: sources first (ascending), then the logic that is no wire, in the
        // topological order.
        let mut ids: Vec<u32> = input.cuts.known().to_vec();
        ids.extend(input.demands.iter().map(|d| d.node().raw()));
        if alias.values().any(|&(r, _)| r == 0) {
            ids.push(0);
        }
        ids.sort_unstable();
        ids.dedup();
        let mut sorted = logic.clone();
        sorted.sort_unstable();
        let is_logic = |n: u32| sorted.binary_search(&n).is_ok();
        let mut raw: Vec<u32> = ids.iter().copied().filter(|&n| !is_logic(n)).collect();
        let sources = raw.len();
        raw.extend(logic.iter().copied().filter(|n| !alias.contains_key(n)));
        let dense_of: BTreeMap<u32, u32> = raw
            .iter()
            .enumerate()
            .map(|(d, &n)| (n, u32::try_from(d).unwrap_or(u32::MAX)))
            .collect();
        let mut nodes: Vec<GainNode> = Vec::with_capacity(raw.len());
        let mut unfit: Vec<u32> = Vec::new();
        let mut lifted: Vec<(u32, f64, f64)> = Vec::new();
        for &n in raw.iter().take(sources) {
            let lit = Lit::new(NodeId::new(n), false);
            let arrival = self.module.times.and_then(|t| t.arrival(lit)).unwrap_or(0);
            // The cells that drive the source: the flop of a register output, else the driving
            // cells of an input port (one for each edge the constraints name); none is an ideal
            // driver. With several cells the weakest holds.
            let cells: Vec<(LibCellId, u16)> =
                if let Ok(i) = self.module.regs.binary_search_by_key(&n, |r| r.0) {
                    vec![(self.module.regs[i].1, self.module.regs[i].2)]
                } else {
                    let lo = self
                        .module
                        .drives
                        .partition_point(|d| d.0.raw() < lit.raw());
                    self.module.drives[lo..]
                        .iter()
                        .take_while(|d| d.0 == lit)
                        .map(|d| (d.1, d.2))
                        .collect()
                };
            let mut max_load_ff = IDEAL_LOAD_FF;
            for (c, out) in cells {
                let load = model
                    .library
                    .masters
                    .get(c.index())
                    .and_then(|m| model.classes.drive_load_ff(c, m, out));
                match load {
                    Some(l) => max_load_ff = max_load_ff.min(l),
                    None => unfit.push(n),
                }
            }
            let drive = Drive {
                arrival_ps: fs_to_ps(arrival),
                max_load_ff,
            };
            // The constant has both phases: a cell input reads the constant net, and no
            // inverter is made for it (the cover places no gate on a constant).
            nodes.push(GainNode {
                inputs: [Some(drive), (n == 0).then_some(drive)],
                matches: Vec::new(),
            });
        }
        for &n in raw.iter().skip(sources) {
            let node = NodeId::new(n);
            let mut matches: Vec<GainMatch> = Vec::new();
            for c in input.cuts.mappable(node) {
                let (keep, tt) = reduce(c);
                if keep.len() < 2 {
                    continue;
                }
                // The leaves with the wires followed: the node and the phase it adds.
                let leaves: Vec<(u32, bool)> = keep
                    .iter()
                    .filter_map(|&i| {
                        let (r, f) = resolve(c.leaves()[i].raw(), false);
                        dense_of.get(&r).map(|&d| (d, f))
                    })
                    .collect();
                if leaves.len() != keep.len() {
                    continue;
                }
                let k = u8::try_from(keep.len()).unwrap_or(u8::MAX);
                for m in lib.matches_all(tt, k) {
                    let Some(class) = model.index.class_of(m.cell) else {
                        continue;
                    };
                    let inputs = model
                        .classes
                        .classes
                        .get(class as usize)
                        .map(|c| usize::from(c.inputs));
                    if inputs != Some(keep.len()) {
                        continue;
                    }
                    let mut ls = Vec::with_capacity(keep.len());
                    for i in 0..keep.len() {
                        let Some(&(node, flip)) = leaves.get(usize::from(m.perm[i])) else {
                            break;
                        };
                        ls.push(Leaf {
                            node,
                            phase: ((m.in_neg >> i) & 1) ^ u8::from(flip),
                        });
                    }
                    if ls.len() == keep.len() {
                        matches.push(GainMatch {
                            class,
                            phase: u8::from(m.out_neg),
                            leaves: ls,
                        });
                    }
                }
            }
            matches.sort_by(|a, b| {
                let key = |m: &GainMatch| {
                    (
                        m.class,
                        m.phase,
                        m.leaves
                            .iter()
                            .map(|l| (l.node, l.phase))
                            .collect::<Vec<_>>(),
                    )
                };
                key(a).cmp(&key(b))
            });
            matches.dedup();
            nodes.push(GainNode {
                inputs: [None, None],
                matches,
            });
        }
        // A reader that reads the source directly needs it to drive its smallest matching cell
        // (EQ5: the max load above that cell's input capacitance plus the wire). Hu assumes a
        // solution exists (p. 577), so a source weaker than what the readers of a node need is
        // raised to the least that gives each such node one direct match (all leaves read in
        // their own phase), and the note names it. A match that reads a leaf through an
        // inverter is not counted: it needs the max load of that inverter as well.
        let need = {
            let mut need: BTreeMap<u32, f64> = BTreeMap::new();
            for n in nodes.iter().skip(sources) {
                let mut per: BTreeMap<u32, f64> = BTreeMap::new();
                for m in n
                    .matches
                    .iter()
                    .filter(|m| m.leaves.iter().all(|l| l.phase == 0))
                {
                    let cin = model
                        .classes
                        .classes
                        .get(m.class as usize)
                        .and_then(|c| c.c_in_ff.first().copied())
                        .unwrap_or(0.0)
                        + model.c2pin_ff;
                    for l in &m.leaves {
                        if (l.node as usize) < sources {
                            let e = per.entry(l.node).or_insert(f64::INFINITY);
                            *e = e.min(cin);
                        }
                    }
                }
                for (s, v) in per {
                    let e = need.entry(s).or_insert(0.0);
                    *e = e.max(v);
                }
            }
            need
        };
        for (s, v) in need {
            if let Some(d) = nodes[s as usize].inputs[0].as_mut()
                && d.max_load_ff <= v
            {
                let to = v * (1.0 + 1e-6);
                lifted.push((raw[s as usize], d.max_load_ff, to));
                d.max_load_ff = to;
                if let Some(d1) = nodes[s as usize].inputs[1].as_mut() {
                    d1.max_load_ff = to;
                }
            }
        }
        let fronts: Fronts = forward(&model.classes, &nodes, model.c2pin_ff)
            .map_err(|e| gain_diagnostic(&e, name, |d| raw[d as usize]))?;
        // The outputs: one per demanded signal that a gate has to drive, in the order of the
        // first demand. A demand on a wire reads the signal the wire leads to; a constant and
        // the true phase of a source need no gate.
        let mut outputs: Vec<Output> = Vec::new();
        let mut at: BTreeMap<u32, usize> = BTreeMap::new();
        let mut wires: Vec<(Lit, Lit)> = Vec::new();
        for (i, d) in input.demands.iter().enumerate() {
            let (r, f) = resolve(d.node().raw(), d.is_compl());
            let target = Lit::new(NodeId::new(r), f);
            if target != *d {
                wires.push((*d, target));
            }
            let Some(&dense) = dense_of.get(&r) else {
                continue;
            };
            if r == 0 || (!f && (dense as usize) < sources) {
                continue;
            }
            let cap = self.module.caps.get(i).copied().unwrap_or(model.c_ref_ff) + model.c2pin_ff;
            // The demands that lead to one signal (a wire and its target) share an output:
            // the loads add and the earliest required time holds.
            let required_ps = self
                .module
                .times
                .map(|t| t.required(*d))
                .filter(|&r| r != FS_INF)
                .map(fs_to_ps);
            if let Some(&o) = at.get(&target.raw()) {
                outputs[o].load_ff += cap;
                outputs[o].required_ps = match (outputs[o].required_ps, required_ps) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                continue;
            }
            at.insert(target.raw(), outputs.len());
            outputs.push(Output {
                node: dense,
                phase: u8::from(f),
                load_ff: cap,
                required_ps,
            });
        }
        wires.sort_by_key(|w| w.0.raw());
        wires.dedup_by_key(|w| w.0.raw());
        let area = |c| lib.cell_area(c).unwrap_or(0.0);
        let p = Problem {
            lib: &model.classes,
            nodes: &nodes,
            fronts: &fronts,
            c2pin_ff: model.c2pin_ff,
            outputs: &outputs,
            area: &area,
        };
        let chosen =
            select_refined(&p).map_err(|e| select_diagnostic(&e, name, |d| raw[d as usize]))?;
        // The notes of the selection name dense nodes: name the module and the node of the
        // design, as the errors do.
        let mut raised: Vec<Diagnostic> = chosen
            .notes()
            .iter()
            .map(|d| {
                let field = |k: &str| d.payload.get(k).and_then(serde_json::Value::as_f64);
                let int = |k: &str| d.payload.get(k).and_then(serde_json::Value::as_u64);
                let (Some(node), Some(phase)) =
                    (int("node").and_then(|n| usize::try_from(n).ok()), int("phase"))
                else {
                    return d.clone();
                };
                let design_node = raw[node];
                let code = d.code();
                if *code == SYN0438 {
                    let (Some(r), Some(min)) = (field("required_ps"), field("minimum_ps")) else {
                        return d.clone();
                    };
                    Diagnostic::new(
                        SYN0438,
                        format!(
                            "module `{name}`: the required time {r} ps of node {design_node} phase {phase} is earlier than the smallest arrival {min} ps of its solutions; the output takes {min} ps"
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "module": name, "node": design_node, "phase": phase,
                        "required_ps": r, "minimum_ps": min
                    }))
                } else if *code == SYN0459 {
                    let (Some(load), Some(max)) = (field("load_ff"), field("max_load_ff")) else {
                        return d.clone();
                    };
                    Diagnostic::new(
                        SYN0459,
                        format!(
                            "module `{name}`: the load {load} fF of node {design_node} phase {phase} is not below the largest max load {max} fF of its solutions; the output takes that solution and the violation is left to the later phases"
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "module": name, "node": design_node, "phase": phase,
                        "load_ff": load, "max_load_ff": max
                    }))
                } else if *code == SYN0460 {
                    let (Some(r), Some(arrival)) = (field("required_ps"), field("arrival_ps"))
                    else {
                        return d.clone();
                    };
                    Diagnostic::new(
                        SYN0460,
                        format!(
                            "module `{name}`: the required time {r} ps of node {design_node} phase {phase} is earlier than the arrival {arrival} ps of the solution of the largest max load that the output takes; the selection takes {arrival} ps and the required time stays {r} ps"
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "module": name, "node": design_node, "phase": phase,
                        "required_ps": r, "arrival_ps": arrival
                    }))
                } else {
                    d.clone()
                }
            })
            .collect();
        if !lifted.is_empty() {
            raised.insert(
                0,
                Diagnostic::new(
                    SYN0457,
                    format!(
                        "module `{name}`: the max load of a source is below what its readers need (the input capacitance of their smallest matching cell plus the wire), so it is raised to drive them: {}",
                        lifted
                            .iter()
                            .map(|(n, from, to)| format!("node {n} from {from} fF to {to} fF"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ),
            );
        }
        if !unfit.is_empty() {
            raised.insert(
                0,
                Diagnostic::new(
                    SYN0454,
                    format!(
                        "module `{name}`: the driving cell or flop of source node(s) {} has no usable fit in the gain model; the source drives as an ideal driver",
                        unfit
                            .iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ),
            );
        }
        let wire = per_pin(model.c2pin_ff);
        let mut net =
            Net::from_selection(&p, &chosen, &wire).map_err(|e: TimeError| e.diagnostic())?;
        let report = net.finish();
        raised.extend(report.notes.iter().cloned());
        let node_lit: Vec<Lit> = raw
            .iter()
            .map(|&n| Lit::new(NodeId::new(n), false))
            .collect();
        let mut cover = net.cover(&node_lit, wires).map_err(|e| e.diagnostic())?;
        for g in &mut cover.gates {
            // The class lists its inputs in the variable order of its truth table; a gate lists
            // them in master pin order, as the area cover does.
            let Some(pins) = lib.var_pins(g.cell) else {
                continue;
            };
            if pins.len() != g.inputs.len() {
                continue;
            }
            let mut vars: Vec<usize> = (0..pins.len()).collect();
            vars.sort_by_key(|&i| pins[i]);
            g.inputs = vars.iter().map(|&i| g.inputs[i]).collect();
            if !g.input_copies.is_empty() {
                g.input_copies = vars.iter().map(|&i| g.input_copies[i]).collect();
            }
        }
        let cell_area = cover.area;
        Ok(CoverResult {
            cover,
            cell_area,
            objective: cell_area,
            stats: EngineStats {
                ties: 0,
                copies: u64::from(report.total_copies),
            },
            notes: raised,
        })
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "a time in femtoseconds is far below 2^53"
)]
fn fs_to_ps(fs: i64) -> f64 {
    fs as f64 / 1000.0
}
