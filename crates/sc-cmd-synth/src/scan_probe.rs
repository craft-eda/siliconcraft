//! The count of scan structures that the stage `lower` reports (`synth.word.count_scans`): the
//! (G, P) chains and the prefix-AND/OR patterns of the Word IR, read-only, with the area of the
//! logic they cover.
//!
//! The analysis is `sc_synth::prefix_scan` (one bit view per module, modules in parallel, costed by
//! their ops, results in module order). The area is not read from the netlist, which has no
//! link from a cell to a Word op after logic optimisation; it is the area of the covered logic
//! mapped alone with the area map of the flow:
//!
//! - chains: the recurrence logic of every step (the carries and the nodes between a carry and
//!   the previous one), cut at the generate and propagate terms and the carry in, which are
//!   inputs of a scratch module; one scratch Bit IR for the design, one map;
//! - patterns: the op or ops of the pattern alone (a scratch Word module of the kind and width,
//!   lowered and mapped as the flow does), once for each distinct kind and width and counted for
//!   each hit.
//!
//! So an area is that of the covered logic without the logic that makes its terms and without
//! sharing with the rest of the design.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, Lit};
use sc_db::{Db, LibSet};
use sc_kernel::try_map_costed;
use sc_synth::prefix_scan::{
    Aig, ModuleScans, PatternKind, Scan, ScanCounts, ScanKind, Sig, SigExt, analyse,
};
use sc_synth::{DatapathKnobs, LowerOpts, MapOpts, MatchLib, lower, map_design};
use sc_word::{Bits, OpKind, OpSpec, WModuleId, WordIr};
use schemars::JsonSchema;
use serde::Serialize;

use crate::codes::SCAN_AREA_FAILED;

/// The smallest chain that is counted: one with fewer steps is a single gate.
const MIN_STEPS: u32 = 2;
/// The steps from which a chain is long.
const LONG: usize = 8;

/// The counts of the stage `lower` for the scan structures.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct ScanReport {
    /// Groups of chains: a chain, or the lanes that share their propagate terms.
    pub groups: u32,
    /// Chains, every lane counted.
    pub lanes: u32,
    /// Steps of all chains.
    pub steps: u32,
    /// Groups of the general operator `g | (p & c)`.
    pub general: u32,
    /// Groups of and-scans.
    pub and_scan: u32,
    /// Groups of or-scans.
    pub or_scan: u32,
    /// Groups of 2 or 3 steps.
    pub steps_2_3: u32,
    /// Groups of 4 to 7 steps.
    pub steps_4_7: u32,
    /// Groups of 8 to 15 steps.
    pub steps_8_15: u32,
    /// Groups of 16 to 31 steps.
    pub steps_16_31: u32,
    /// Groups of 32 to 63 steps.
    pub steps_32_63: u32,
    /// Groups of 64 steps or more.
    pub steps_64_up: u32,
    /// The most steps of a chain.
    pub widest: u32,
    /// Groups with a wrap (circular chains).
    pub circular: u32,
    /// Groups where an inner node of a step has another reader.
    pub unclean: u32,
    /// Negations.
    pub neg: u32,
    /// Increments.
    pub increment: u32,
    /// Decrements.
    pub decrement: u32,
    /// Conditional negates that are not an absolute value.
    pub cond_negate: u32,
    /// Absolute values.
    pub abs: u32,
    /// `x & -x`.
    pub isolate_lowest: u32,
    /// `x & (x - 1)`.
    pub clear_lowest: u32,
    /// `x | (x + 1)`.
    pub set_lowest_clear: u32,
    /// `x ^ (x - 1)`.
    pub mask_up_to: u32,
    /// `!x & (x - 1)`.
    pub mask_below: u32,
    /// The bits of all patterns.
    pub pattern_bits: u32,
    /// Patterns with a region tag or the array flag on an op.
    pub marked_patterns: u32,
    /// The and-nodes of the covered logic of the chains, before mapping.
    pub chain_ands: u32,
    /// The area in um2 of the covered logic of the chains, mapped alone (the sum of the three
    /// kinds below).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_area_um2: Option<f64>,
    /// The part of it in groups of the general operator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_area_general_um2: Option<f64>,
    /// The part of it in and-scans.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_area_and_um2: Option<f64>,
    /// The part of it in or-scans.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_area_or_um2: Option<f64>,
    /// The area of the chains of 8 steps or more (of any kind), mapped alone: the ones a prefix
    /// network can shorten.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_area_long_um2: Option<f64>,
    /// The area in um2 of the patterns, each mapped alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern_area_um2: Option<f64>,
}

impl ScanReport {
    fn from_counts(c: &ScanCounts) -> ScanReport {
        let p = |k: PatternKind| {
            let i = PatternKind::ALL.iter().position(|x| *x == k).unwrap_or(0);
            c.patterns[i]
        };
        ScanReport {
            groups: c.groups,
            lanes: c.lanes,
            steps: c.steps,
            general: c.by_kind[ScanKind::Gp as usize],
            and_scan: c.by_kind[ScanKind::And as usize],
            or_scan: c.by_kind[ScanKind::Or as usize],
            steps_2_3: c.by_width[0],
            steps_4_7: c.by_width[1],
            steps_8_15: c.by_width[2],
            steps_16_31: c.by_width[3],
            steps_32_63: c.by_width[4],
            steps_64_up: c.by_width[5],
            widest: c.widest,
            circular: c.circular,
            unclean: c.unclean,
            neg: p(PatternKind::Neg),
            increment: p(PatternKind::Increment),
            decrement: p(PatternKind::Decrement),
            cond_negate: p(PatternKind::CondNegate),
            abs: p(PatternKind::Abs),
            isolate_lowest: p(PatternKind::IsolateLowest),
            clear_lowest: p(PatternKind::ClearLowest),
            set_lowest_clear: p(PatternKind::SetLowestClear),
            mask_up_to: p(PatternKind::MaskUpTo),
            mask_below: p(PatternKind::MaskBelow),
            pattern_bits: c.pattern_bits,
            marked_patterns: c.marked_patterns,
            ..ScanReport::default()
        }
    }
}

/// The scratch Bit IR of the covered logic of the chains of every module.
struct Cone {
    ir: BitIr,
    ands: u32,
    outputs: u32,
}

impl Cone {
    /// Copies the logic of the steps of `scan` into module `m`: the terms are inputs.
    fn add(
        &mut self,
        m: sc_bit::BModuleId,
        aig: &Aig,
        scan: &Scan,
        inputs: &mut BTreeMap<usize, Lit>,
    ) -> Result<(), Diagnostic> {
        let mut stop: Vec<usize> = scan
            .steps
            .iter()
            .flat_map(|s| [s.g.index(), s.p.index()])
            .chain([scan.base.index()])
            .collect();
        stop.sort_unstable();
        let mut memo: BTreeMap<usize, Lit> = BTreeMap::new();
        for s in &scan.steps {
            let lit = self.lit(m, aig, s.out, &stop, inputs, &mut memo)?;
            if lit.node().raw() == 0 {
                continue;
            }
            let k = self.outputs;
            self.outputs += 1;
            self.ir.add_output(m, &format!("o{k}"), 0, lit)?;
        }
        Ok(())
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "module, signal, node, literals of a recursive copy"
    )]
    fn lit(
        &mut self,
        m: sc_bit::BModuleId,
        aig: &Aig,
        s: Sig,
        stop: &[usize],
        inputs: &mut BTreeMap<usize, Lit>,
        memo: &mut BTreeMap<usize, Lit>,
    ) -> Result<Lit, Diagnostic> {
        let n = s.index();
        let base = if let Some(l) = memo.get(&n) {
            *l
        } else {
            let l = match aig.and_fanins(n) {
                None if n == 0 => Lit::FALSE,
                Some([a, b]) if stop.binary_search(&n).is_err() => {
                    let x = self.lit(m, aig, a, stop, inputs, memo)?;
                    let y = self.lit(m, aig, b, stop, inputs, memo)?;
                    self.ands += 1;
                    self.ir.and(m, x, y, None)?
                }
                _ => {
                    if let Some(l) = inputs.get(&n) {
                        *l
                    } else {
                        let k = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
                        let l = self.ir.add_input(m, &format!("i{k}"), 0)?;
                        inputs.insert(n, l);
                        l
                    }
                }
            };
            memo.insert(n, l);
            l
        };
        Ok(if s.is_compl() { base.not() } else { base })
    }
}

fn map_area(ir: &BitIr, lib: &MatchLib, libs: &LibSet) -> Result<f64, Diagnostic> {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone())
        .map_err(|e| Diagnostic::new(SCAN_AREA_FAILED, format!("{e:?}")))?;
    let opts = MapOpts {
        multi_output: true,
        ..MapOpts::default()
    };
    let mapped = map_design(ir, lib, libs, &opts, &mut t).map_err(|d| {
        Diagnostic::new(
            SCAN_AREA_FAILED,
            d.first().map_or_else(String::new, |x| x.message.clone()),
        )
    })?;
    Ok(mapped.stats.area_um2)
}

fn nary(kind: OpKind, args: &[sc_word::ValueId]) -> OpSpec<'_> {
    OpSpec::Nary { kind, args }
}

/// The Word module of one pattern of `kind` over `width` bits, as the frontend writes it.
fn pattern_module(kind: PatternKind, width: u32) -> Result<WordIr, Diagnostic> {
    let mut ir = WordIr::new();
    let m = ir.add_module("p")?;
    let mut mk = |spec: OpSpec<'_>| -> Result<sc_word::ValueId, Diagnostic> {
        let op = ir.add_op(m, spec, None, None)?;
        Ok(sc_word::ValueId::new(ir.op_results(op).start))
    };
    let x = mk(OpSpec::Input { name: "x", width })?;
    let c = mk(OpSpec::Input {
        name: "c",
        width: 1,
    })?;
    let one = mk(OpSpec::Const(&Bits::from_u64(width, 1)?))?;
    let neg = mk(nary(OpKind::Neg, &[x]))?;
    let dec = mk(nary(OpKind::Sub, &[x, one]))?;
    let inc = mk(nary(OpKind::Add, &[x, one]))?;
    let nx = mk(nary(OpKind::Not, &[x]))?;
    let y = match kind {
        PatternKind::Neg => neg,
        PatternKind::Increment => inc,
        PatternKind::Decrement => dec,
        PatternKind::CondNegate => mk(OpSpec::Mux {
            sel: c,
            t: neg,
            f: x,
        })?,
        PatternKind::Abs => {
            let s = mk(OpSpec::Extract {
                a: x,
                low: width.saturating_sub(1),
                width: 1,
            })?;
            mk(OpSpec::Mux {
                sel: s,
                t: neg,
                f: x,
            })?
        }
        PatternKind::IsolateLowest => mk(nary(OpKind::And, &[x, neg]))?,
        PatternKind::ClearLowest => mk(nary(OpKind::And, &[x, dec]))?,
        PatternKind::SetLowestClear => mk(nary(OpKind::Or, &[x, inc]))?,
        PatternKind::MaskUpTo => mk(nary(OpKind::Xor, &[x, dec]))?,
        PatternKind::MaskBelow => mk(nary(OpKind::And, &[nx, dec]))?,
    };
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )?;
    Ok(ir)
}

fn pattern_area(
    kind: PatternKind,
    width: u32,
    libs: &LibSet,
    lib: &MatchLib,
    datapath: &DatapathKnobs,
) -> Result<f64, Diagnostic> {
    let word = pattern_module(kind, width)?;
    let opts = LowerOpts::for_flow(datapath.clone(), false, lib);
    let lowered = lower(&word, libs, lib, &opts).map_err(|d| {
        Diagnostic::new(
            SCAN_AREA_FAILED,
            d.first().map_or_else(String::new, |x| x.message.clone()),
        )
    })?;
    map_area(&lowered.bit, lib, libs)
}

/// What the area step needs from the flow.
pub(crate) struct AreaCtx<'a> {
    pub(crate) libs: &'a LibSet,
    pub(crate) lib: &'a MatchLib,
    pub(crate) datapath: &'a DatapathKnobs,
}

/// Counts the scan structures of `word`; with `area`, also the area of what they cover.
///
/// # Errors
/// A failure of the analysis tasks; a failure of the area map is a note and leaves the areas out.
pub(crate) fn probe(
    word: &WordIr,
    area: Option<&AreaCtx<'_>>,
) -> Result<(ScanReport, Vec<Diagnostic>), Diagnostic> {
    let modules: Vec<WModuleId> = word
        .modules()
        .into_iter()
        .filter(|m| !word.is_library(*m))
        .collect();
    let found: Vec<ModuleScans> = try_map_costed(
        &modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| Ok(analyse(word, *m, MIN_STEPS)),
    )?;
    let mut counts = ScanCounts::default();
    for f in &found {
        counts.add(&ScanCounts::of(f));
    }
    let mut report = ScanReport::from_counts(&counts);
    let mut notes = Vec::new();
    let mut cones: Vec<Cone> = (0..4)
        .map(|_| Cone {
            ir: BitIr::new(),
            ands: 0,
            outputs: 0,
        })
        .collect();
    let mut built = Ok(());
    for (k, f) in found.iter().enumerate() {
        for (i, cone) in cones.iter_mut().enumerate() {
            let mut m = None;
            let mut inputs = BTreeMap::new();
            for s in f.scans.iter().filter(|s| {
                if i == 3 {
                    s.steps.len() >= LONG
                } else {
                    s.kind as usize == i
                }
            }) {
                let module = *m.get_or_insert_with(|| cone.ir.add_module(&format!("m{k}")));
                built = built.and_then(|()| cone.add(module, &f.aig, s, &mut inputs));
            }
        }
    }
    report.chain_ands = cones[..3].iter().map(|c| c.ands).sum();
    let Some(ctx) = area else {
        return Ok((report, notes));
    };
    let mut parts = [None; 4];
    for (i, cone) in cones.iter().enumerate() {
        let a = match &built {
            Err(d) => Err(d.clone()),
            Ok(()) if cone.outputs == 0 => Ok(0.0),
            Ok(()) => map_area(&cone.ir, ctx.lib, ctx.libs),
        };
        match a {
            Ok(a) => parts[i] = Some(a),
            Err(d) => notes.push(d),
        }
    }
    if parts.iter().all(Option::is_some) {
        report.chain_area_long_um2 = parts[3];
        report.chain_area_general_um2 = parts[0];
        report.chain_area_and_um2 = parts[1];
        report.chain_area_or_um2 = parts[2];
        report.chain_area_um2 = Some(parts[..3].iter().flatten().sum());
    }
    let mut kinds: BTreeMap<(PatternKind, u32), u32> = BTreeMap::new();
    for f in &found {
        for p in &f.patterns {
            *kinds.entry((p.kind, p.width)).or_default() += 1;
        }
    }
    let mut total = 0.0;
    let mut ok = true;
    for ((kind, width), n) in kinds {
        match pattern_area(kind, width, ctx.libs, ctx.lib, ctx.datapath) {
            Ok(a) => total += a * f64::from(n),
            Err(d) => {
                notes.push(d);
                ok = false;
            }
        }
    }
    report.pattern_area_um2 = ok.then_some(total);
    Ok((report, notes))
}
