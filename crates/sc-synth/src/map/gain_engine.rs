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
//!   earlier netlist; 0 without them) and its drive: an ideal driver, `IDEAL_LOAD_FF` as max
//!   load. Hu leaves the drives to the designer (p. 575); the SDC drive of an input
//!   (`set_driving_cell`) and the class of a register's flop are not read yet (departure);
//! - the outputs: each demanded literal that a gate has to drive, with the load of its sinks
//!   (`netlist::demand_caps` plus `C_2pin` for each sink, the wire of a pin as for a cell
//!   reader) and the required time of the module times, if it has one.
//!
//! What it gives back: the gates of `Net::cover` with the pins in master pin order (a class
//! lists its inputs in the variable order of its truth table, the cover in pin order), no wires,
//! the Liberty area, the copies and the notes of the selection and of the passes.
//!
//! Departures (ours, where the paper has none): the cuts are ranked by area as for the area
//! cover, not by arrival under the class delays; a cut that is a wire or a constant gives no
//! match; the sources have ideal drives (above); a library without a wire-load model has
//! `C_2pin` 0 with the note `SYN0426`.
//!
//! Serial and parallel: one cover is the ordered backward phase of Hu (see `gain.rs`), the
//! forward phase is parallel per level, and modules run in parallel as for every cover. The
//! result does not depend on the thread count. Memory: the nodes of the module, their matches
//! and fronts, and the selected network.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, Lit, NodeId};
use sc_db::LibSet;
use sc_db::library::Library;

use super::cost::CostModel;
use super::cover::{reduce, topological};
use super::delay::{FS_INF, ModuleTimes};
use super::engine::{CoverEngine, CoverInput, CoverResult, EngineStats};
use super::gain::{
    ClassIndex, Drive, Fronts, GainError, GainMatch, GainNode, Leaf, Output, Problem, SelectError,
    forward, select_refined,
};
use super::gain_time::{Net, TimeError, per_pin};
use crate::codes::{
    SYN0426, SYN0443, SYN0444, SYN0445, SYN0446, SYN0447, SYN0448, SYN0449, SYN0453,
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
    /// The notes of the build: the cells left out of the classes and a missing wire-load model
    /// (`SYN0426`).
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
            notes,
        })
    }
}

/// What a gain map reads: the model and the times of the modules.
#[derive(Clone, Copy)]
pub struct GainRun<'a> {
    /// The classes and wire capacitance.
    pub model: &'a GainModel,
    /// The times of the modules, ascending by module; a module without an entry has inputs at 0
    /// and unconstrained outputs. Empty without an earlier netlist.
    pub times: &'a [(BModuleId, ModuleTimes)],
}

impl GainRun<'_> {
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

/// The diagnostic of a forward-phase error.
#[must_use]
pub fn gain_diagnostic(e: &GainError) -> Diagnostic {
    match e {
        GainError::BadWireCap(c) => Diagnostic::new(
            SYN0443,
            format!("the wire capacitance of the gain mapper is {c} fF"),
        ),
        GainError::BadDrive { node } => Diagnostic::new(
            SYN0444,
            format!("the source node {node} of the gain mapper has an invalid drive"),
        ),
        GainError::BadMatch { node, index } => Diagnostic::new(
            SYN0445,
            format!("match {index} of node {node} of the gain mapper is malformed"),
        ),
        GainError::NotTopological { node, leaf } => Diagnostic::new(
            SYN0446,
            format!(
                "node {node} of the gain mapper has the leaf {leaf}, which is not an earlier node"
            ),
        ),
        GainError::BadClass { class } => Diagnostic::new(
            SYN0447,
            format!("gain class {class} has a delay that is not finite and above 0"),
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
                "module `{module}`: no gain solution serves node {} phase {phase}: no cell of the gain classes covers it or can drive its load",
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
        for &n in raw.iter().take(sources) {
            let lit = Lit::new(NodeId::new(n), false);
            let arrival = self.module.times.and_then(|t| t.arrival(lit)).unwrap_or(0);
            nodes.push(GainNode {
                inputs: [
                    Some(Drive {
                        arrival_ps: fs_to_ps(arrival),
                        max_load_ff: IDEAL_LOAD_FF,
                    }),
                    None,
                ],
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
        let fronts: Fronts =
            forward(&model.classes, &nodes, model.c2pin_ff).map_err(|e| gain_diagnostic(&e))?;
        // The outputs: one per demanded signal that a gate has to drive, in the order of the
        // first demand. A demand on a wire reads the signal the wire leads to; a constant and
        // the true phase of a source need no gate.
        let mut outputs: Vec<Output> = Vec::new();
        let mut at: BTreeMap<u32, usize> = BTreeMap::new();
        let mut wires: Vec<(Lit, Lit)> = Vec::new();
        for (i, d) in input.demands.iter().enumerate() {
            let (r, f) = resolve(d.node().raw(), d.is_compl());
            let target = Lit::new(NodeId::new(r), f);
            if target != *d && !wires.iter().any(|w| w.0 == *d) {
                wires.push((*d, target));
            }
            let Some(&dense) = dense_of.get(&r) else {
                continue;
            };
            if r == 0 || (!f && (dense as usize) < sources) {
                continue;
            }
            let cap = self.module.caps.get(i).copied().unwrap_or(model.c_ref_ff) + model.c2pin_ff;
            if let Some(&o) = at.get(&target.raw()) {
                outputs[o].load_ff += cap;
                continue;
            }
            at.insert(target.raw(), outputs.len());
            let required_ps = self
                .module
                .times
                .map(|t| t.required(*d))
                .filter(|&r| r != FS_INF)
                .map(fs_to_ps);
            outputs.push(Output {
                node: dense,
                phase: u8::from(f),
                load_ff: cap,
                required_ps,
            });
        }
        wires.sort_by_key(|w| w.0.raw());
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
        let mut raised: Vec<Diagnostic> = chosen.notes().to_vec();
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
