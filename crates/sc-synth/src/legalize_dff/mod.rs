//! The register controls that a usable flop carries, and the rest in the data: the Bit IR pass
//! `legalize_dff` (the `dfflegalize` step of Yosys, which also turns the flops of a design into
//! the kinds a library has).
//!
//! The lowering keeps every enable and every constant synchronous control on its flop. A flop of
//! the library may lack them, so this pass folds the controls that no usable flop carries into
//! the data of the flop, exactly (`next = sync ? v : en ? d : q`):
//!
//! - an enable that is not carried: `d' = en ? d : q`;
//! - a synchronous reset or set that is not carried, and no enable on the flop:
//!   `d' = rst ? v : d`;
//! - the same with an enable that stays on the flop: the reset wins over the enable, so the
//!   enable becomes `en | rst` and `d' = rst ? v : d`; when the reset is `a & en` (the form
//!   `lower` gives a reset under the enable) the enable stays as it is and `d' = a ? v : d`;
//! - the same with an enable that is not carried either: `d' = rst ? v : (en ? d : q)`, and for
//!   `a & en`, `d' = en ? (a ? v : d) : q`.
//!
//! What stays: the asynchronous controls (always on the flop), a control that a usable flop
//! carries ([`Carriers`]), and every enable when the clock gating is on (`synth.clock_gating.enable`:
//! a clock gate carries the enable, and the stage `clock_gating` reads it as a literal). A
//! synchronous reset to a value that is not a constant never reaches this pass: `lower` puts
//! it into the data, as no flop carries a value.
//!
//! The gates the fold needs are made with the gate sink of the adders ([`BitSink`]): constants
//! fold and equal gates are made once for each module among the gates of the pass. A gate that
//! the lowering made for the same operands is not found (that would need a table of the gates of
//! the module, the size of the flat design); the structural hashing of the
//! logic optimisation merges it. The node numbers differ from the numbers of a lowering that
//! built the folds itself, and the counts of AND and XOR gates are those of the lowering once
//! `dce` has removed the control gates that no flop reads any more (a reset `a & en` that was
//! folded) and the logic optimisation has hashed again.
//!
//! Parallel: the flops are taken by element row in chunks of `CHUNK` rows (a flop is one
//! bit, so a chunk is the same work whatever the module), `WAVE` chunks at a time. A chunk
//! reads its rows and returns one plan for each flop that changes, in row order; the plans of a
//! wave are applied in row order and the edits are written once at the end of the wave. The
//! output is the same at any thread count. Memory: at most `WAVE * CHUNK` plans (a plan is
//! about 100 bytes) plus the table of the gates the pass made (16 bytes each). The serial
//! part is the apply: it builds the gates (rows are appended in order, which fixes their
//! numbers) and costs in proportion to the flops that change, not to the design.
//!
//! The check ([`LegalizeRefinement`]) takes each flop to its next-state function with no
//! controls (`next = sync ? v : en ? d : q`) on both sides and compares them on random patterns
//! (a simulation), proves the next state of each flop that the rule `holds` changed exactly by
//! SAT (the evidence of the run, [`HoldEvidence`]), and every flop that is left must be legal
//! ([`illegal_controls`], `SYN0139`).

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_bit::hash::HashTable;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SeqId, SeqInfo, SetReset};
use craft_core::id::DpRegionId;
use craft_kernel::{Env, try_map};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::adders::BitSink;
use crate::codes::{SYN0001, SYN0130};
use crate::dce::BitSubject;
use crate::ff_extract::Carriers;
use crate::prefix::GateSink;

mod check;
mod holds;
pub(crate) use holds::root_hold;

pub(crate) use check::next_state;
pub use check::{LegalizeRefinement, illegal_controls, unfolded};

/// The element rows of one chunk.
const CHUNK: usize = 4096;

/// The chunks that run at once; the plans of a wave are applied before the next wave is read.
const WAVE: usize = 64;

/// The first names a note of the enables kept for gating gives.
const NAMES: usize = 5;

/// A test-only fault of the pass, by rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DffFault {
    /// An enable that no flop carries leaves the flop without going into the data.
    HoldDropped,
    /// A synchronous control that no flop carries leaves the flop without going into the data.
    ResetDropped,
    /// The value of a folded synchronous control is the other constant.
    ResetValueFlipped,
    /// A reset that wins over the enable is folded under the hold, so the hold wins.
    ResetUnderHold,
    /// A reset that wins over an enable that stays does not open the enable.
    EnableNotOpened,
    /// A reset `a & en` over an enable that is folded leaves the hold out.
    GatedHoldDropped,
    /// An enable that a flop carries is folded into the data.
    CarriedEnableFolded,
    /// A synchronous control that a flop carries is folded into the data.
    CarriedResetFolded,
    /// The clock gate does not carry the enables.
    GatingIgnored,
    /// A hold taken from the data loads where the tree holds.
    HoldConditionFlipped,
    /// A hold taken from the data drops the enable the flop had.
    HoldEnableDropped,
    /// The holds of a group below the minimum width are taken too.
    HoldBelowMinWidth,
    /// The holds of a flop with a synchronous control are taken too.
    HoldSyncTaken,
    /// The holds are taken without a clock gate as the carrier of the enable.
    HoldWithoutGate,
    /// The holds of a flop that has no enable are left in its data.
    HoldEnableRequired,
    /// The walk of the data stops at 8 levels and 32 multiplexers.
    HoldDepthLimited,
    /// An AND is never read as a multiplexer with a constant arm.
    HoldAndNotRead,
    /// An AND whose both operands reach a hold is read as a multiplexer too.
    HoldAndBothHold,
    /// The constant arm of an AND read as a multiplexer is the other constant.
    HoldAndConstFlipped,
    /// The group of a flop is also keyed by the form of its data.
    HoldGroupByShape,
    /// The holds of a flop on the falling clock edge are taken too.
    HoldFallingTaken,
}

impl DffFault {
    /// Every fault, in a fixed order.
    pub const ALL: [DffFault; 21] = [
        DffFault::HoldDropped,
        DffFault::ResetDropped,
        DffFault::ResetValueFlipped,
        DffFault::ResetUnderHold,
        DffFault::EnableNotOpened,
        DffFault::GatedHoldDropped,
        DffFault::CarriedEnableFolded,
        DffFault::CarriedResetFolded,
        DffFault::GatingIgnored,
        DffFault::HoldConditionFlipped,
        DffFault::HoldEnableDropped,
        DffFault::HoldBelowMinWidth,
        DffFault::HoldSyncTaken,
        DffFault::HoldWithoutGate,
        DffFault::HoldEnableRequired,
        DffFault::HoldDepthLimited,
        DffFault::HoldAndNotRead,
        DffFault::HoldAndBothHold,
        DffFault::HoldAndConstFlipped,
        DffFault::HoldGroupByShape,
        DffFault::HoldFallingTaken,
    ];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `legalize_dff.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            DffFault::HoldDropped => "hold_dropped",
            DffFault::ResetDropped => "reset_dropped",
            DffFault::ResetValueFlipped => "reset_value_flipped",
            DffFault::ResetUnderHold => "reset_under_hold",
            DffFault::EnableNotOpened => "enable_not_opened",
            DffFault::GatedHoldDropped => "gated_hold_dropped",
            DffFault::CarriedEnableFolded => "carried_enable_folded",
            DffFault::CarriedResetFolded => "carried_reset_folded",
            DffFault::GatingIgnored => "gating_ignored",
            DffFault::HoldConditionFlipped => "hold_condition_flipped",
            DffFault::HoldEnableDropped => "hold_enable_dropped",
            DffFault::HoldBelowMinWidth => "hold_below_min_width",
            DffFault::HoldSyncTaken => "hold_sync_taken",
            DffFault::HoldWithoutGate => "hold_without_gate",
            DffFault::HoldEnableRequired => "hold_enable_required",
            DffFault::HoldDepthLimited => "hold_depth_limited",
            DffFault::HoldAndNotRead => "hold_and_not_read",
            DffFault::HoldAndBothHold => "hold_and_both_hold",
            DffFault::HoldAndConstFlipped => "hold_and_const_flipped",
            DffFault::HoldGroupByShape => "hold_group_by_shape",
            DffFault::HoldFallingTaken => "hold_falling_taken",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<DffFault> {
        DffFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// What the pass did, summed over the design.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DffReport {
    /// The flops looked at.
    pub flops: u64,
    /// Flops whose enable went into the data.
    pub enables: u64,
    /// Flops whose synchronous reset or set went into the data.
    pub resets: u64,
    /// Flops that kept their enable only because a clock gate can carry it.
    pub gated: u64,
    /// Flops whose holds in the data became part of their enable (the rule `holds`).
    pub holds: u64,
    /// The flops whose walk of the rule met its bound and left gates as leaves, whether or not
    /// they took a hold.
    pub holds_capped: u64,
}

/// What the pass hands to its check: the flops whose holds the rule `holds` took, in element
/// order (the check proves their next state).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HoldEvidence {
    /// The flops.
    pub flops: Vec<SeqId>,
}

/// What one flop needs: its row as read, and which of its controls go into the data.
#[derive(Clone, Copy, Debug)]
struct Fix {
    seq: SeqId,
    node: NodeId,
    module: BModuleId,
    dp: Option<DpRegionId>,
    info: SeqInfo,
    /// The enable goes into the data.
    fold_en: bool,
    /// The synchronous control goes into the data.
    fold_sync: bool,
    /// The control is `a & en` with the enable of the flop: the literal `a`.
    inner: Option<Lit>,
}

/// What one chunk found.
#[derive(Default)]
struct Planned {
    fixes: Vec<Fix>,
    flops: u64,
    /// The flops that keep their enable for gating, by module: the module and the element.
    gated: Vec<(u32, SeqId)>,
}

/// The pass: see the module.
#[derive(Debug)]
pub struct LegalizeDff {
    carriers: Carriers,
    /// The rule `holds` ([`holds`]): the fewest flops of a group that take their holds into the
    /// enable; `None` is off.
    holds: Option<u32>,
    /// The most gates the rule `holds` visits for one flop (a test hook; the default is the bound
    /// of the rule).
    bound: usize,
    /// A test-only fault.
    pub fault: Option<DffFault>,
    /// The counts of the last run.
    pub report: DffReport,
}

impl LegalizeDff {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "legalize_dff",
        "Fold the register controls that no usable flop carries into the data of the flop",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&["synth", "run.self_check"])
    .with_codes(&["SYN0130", "SYN0139", "SYN0145"])
    .with_phases(&["legalize_dff", "rewrite_check"])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });

    /// The pass for the usable flops that `carriers` describes.
    #[must_use]
    pub fn new(carriers: Carriers) -> LegalizeDff {
        LegalizeDff {
            carriers,
            holds: None,
            bound: holds::MAX_GATES,
            fault: None,
            report: DffReport::default(),
        }
    }

    /// The pass that also takes the holds in the data of a flop whose enable a clock gate
    /// carries into the enable, for groups of at least `min_width` flops (the rule `holds`).
    #[must_use]
    pub fn with_holds(mut self, min_width: u32) -> LegalizeDff {
        self.holds = Some(min_width);
        self
    }

    /// The pass with the walk of the rule `holds` bounded at `gates` gates for each flop (a test
    /// hook: a small bound shows that a gate at the bound is a leaf everywhere and the result is
    /// exact).
    #[must_use]
    pub fn with_visit_bound(mut self, gates: usize) -> LegalizeDff {
        self.bound = gates;
        self
    }

    /// The carriers the pass works with, the fault of the run applied.
    fn effective(&self) -> Carriers {
        match self.fault {
            Some(DffFault::GatingIgnored) => self.carriers.clone().without_clock_gate(),
            _ => self.carriers.clone(),
        }
    }
}

/// The asynchronous controls of a flop as the carriers ask for them: `(clear, preset)`.
fn async_kind(info: &SeqInfo) -> (bool, bool) {
    match info.async_ctrl {
        Some((_, SetReset::Reset)) => (true, false),
        Some((_, SetReset::Set)) => (false, true),
        None => (false, false),
    }
}

/// Whether the enable of the flop `info` stays on it under `carriers`.
fn enable_stays(carriers: &Carriers, info: &SeqInfo) -> bool {
    let (clear, preset) = async_kind(info);
    carriers.enable(clear, preset)
}

/// Whether the synchronous control of the flop `info` stays on it under `carriers`.
fn sync_stays(carriers: &Carriers, info: &SeqInfo) -> bool {
    info.sync_ctrl
        .is_none_or(|(_, sr)| carriers.sync(sr == SetReset::Set))
}

/// The controls of the flops of the rows `lo..hi` that go into the data.
fn plan_chunk(
    ir: &BitIr,
    carriers: &Carriers,
    fault: Option<DffFault>,
    lo: u32,
    hi: u32,
) -> Planned {
    let mut out = Planned::default();
    for row in lo..hi {
        let seq = SeqId::new(row);
        let Some((module, node)) = ir.seq_live(seq) else {
            continue;
        };
        if ir.node_kind(node) != NodeKind::Dff {
            continue;
        }
        out.flops += 1;
        let info = ir.seq_info(seq);
        let (clear, preset) = async_kind(&info);
        if info.en.is_some() && carriers.enable_by_gate_only(clear, preset) {
            out.gated.push((module.raw(), seq));
        }
        let mut fold_en = info.en.is_some() && !enable_stays(carriers, &info);
        let mut fold_sync = info.sync_ctrl.is_some() && !sync_stays(carriers, &info);
        if fault == Some(DffFault::CarriedEnableFolded) {
            fold_en = info.en.is_some();
        }
        if fault == Some(DffFault::CarriedResetFolded) {
            fold_sync = info.sync_ctrl.is_some();
        }
        if !fold_en && !fold_sync {
            continue;
        }
        // A reset under the enable is `a & en`: the AND node has the enable as an operand.
        let inner = match (info.sync_ctrl, info.en) {
            (Some((g, _)), Some(en))
                if !g.is_compl() && ir.node_kind(g.node()) == NodeKind::And =>
            {
                let [x, y] = ir.fanins(g.node());
                if x == en {
                    Some(y)
                } else if y == en {
                    Some(x)
                } else {
                    None
                }
            }
            _ => None,
        };
        out.fixes.push(Fix {
            seq,
            node,
            module,
            dp: ir.node_dp_region(node),
            info,
            fold_en,
            fold_sync,
            inner,
        });
    }
    out
}

/// The edits one wave makes, written when the wave is applied.
#[derive(Default)]
struct Edits {
    data: Vec<(SeqId, Lit)>,
    controls: Vec<(SeqId, Lit, Option<Lit>)>,
    sync: Vec<(SeqId, Option<(Lit, SetReset)>)>,
}

/// The new data and enable of one flop, with the gates made on `sink`.
#[allow(
    clippy::many_single_char_names,
    reason = "the flop output, the control, its value, the enable and the data read best as q, g, v, e, d"
)]
fn fold(
    sink: &mut BitSink<'_>,
    fix: &Fix,
    fault: Option<DffFault>,
) -> Result<(Lit, Option<Lit>), Diagnostic> {
    let q = Lit::new(fix.node, false);
    let info = &fix.info;
    let mut d = info.data;
    let mut en = info.en;
    if fix.fold_sync {
        let Some((g, sr)) = info.sync_ctrl else {
            return Ok((d, en));
        };
        let set = (sr == SetReset::Set) != (fault == Some(DffFault::ResetValueFlipped));
        let v = if set { Lit::TRUE } else { Lit::FALSE };
        if fault == Some(DffFault::ResetDropped) {
            // The control leaves the flop; the enable is folded or kept as it was.
            if fix.fold_en {
                if let Some(e) = en {
                    d = sink.mux(e, d, q)?;
                }
                en = None;
            }
            return Ok((d, en));
        }
        match (info.en, fix.fold_en) {
            (None, _) => d = sink.mux(g, v, d)?,
            (Some(e), false) => {
                if let Some(a) = fix.inner {
                    d = sink.mux(a, v, d)?;
                } else {
                    if fault != Some(DffFault::EnableNotOpened) {
                        en = Some(sink.or(e, g)?);
                    }
                    d = sink.mux(g, v, d)?;
                }
            }
            (Some(e), true) => {
                en = None;
                match fix.inner {
                    Some(a) => {
                        let reset = sink.mux(a, v, d)?;
                        d = if fault == Some(DffFault::GatedHoldDropped) {
                            reset
                        } else {
                            sink.mux(e, reset, q)?
                        };
                    }
                    None => {
                        d = if fault == Some(DffFault::ResetUnderHold) {
                            let reset = sink.mux(g, v, d)?;
                            sink.mux(e, reset, q)?
                        } else {
                            let held = sink.mux(e, d, q)?;
                            sink.mux(g, v, held)?
                        };
                    }
                }
            }
        }
    } else if fix.fold_en {
        if let (Some(e), true) = (en, fault != Some(DffFault::HoldDropped)) {
            d = sink.mux(e, d, q)?;
        }
        en = None;
    }
    Ok((d, en))
}

impl Pass<BitSubject> for LegalizeDff {
    type Evidence = HoldEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<HoldEvidence, Diagnostic> {
        let _phase = env.live.phase("legalize_dff");
        self.report = DffReport::default();
        let carriers = self.effective();
        let fault = self.fault;
        let gate = carriers.gate() || fault == Some(DffFault::HoldWithoutGate);
        let mut evidence = HoldEvidence::default();
        if let (Some(min_width), true) = (self.holds, gate) {
            let rules = holds::Rules {
                bound: self.bound,
                fault,
            };
            let selected = holds::select(&subject.ir, &carriers, min_width, rules)?;
            env.job.check()?;
            let applied = holds::apply(&mut subject.ir, &carriers, &selected.flops, rules)?;
            self.report.holds = applied.flops.len() as u64;
            self.report.holds_capped = selected.capped;
            evidence.flops = applied.flops;
        }
        let total = subject.ir.seq_count();
        let starts: Vec<u32> = (0..total).step_by(CHUNK).collect();
        let mut tables: BTreeMap<u32, HashTable> = BTreeMap::new();
        let mut gated: BTreeMap<u32, (u64, Vec<String>)> = BTreeMap::new();
        for wave in starts.chunks(WAVE) {
            env.job.check()?;
            let ir = &subject.ir;
            let planned = try_map(wave, |_, &lo| {
                let hi = lo
                    .saturating_add(u32::try_from(CHUNK).unwrap_or(u32::MAX))
                    .min(total);
                Ok(plan_chunk(ir, &carriers, fault, lo, hi))
            })?;
            let mut edits = Edits::default();
            for chunk in planned {
                self.report.flops += chunk.flops;
                for (m, seq) in chunk.gated {
                    let e = gated.entry(m).or_default();
                    e.0 += 1;
                    if e.1.len() < NAMES {
                        e.1.push(subject.ir.str(subject.ir.seq_name(seq)).to_owned());
                    }
                }
                for fix in chunk.fixes {
                    let table = tables.remove(&fix.module.raw()).unwrap_or_default();
                    let mut sink = BitSink::with_table(&mut subject.ir, fix.module, fix.dp, table);
                    let made = fold(&mut sink, &fix, fault);
                    tables.insert(fix.module.raw(), sink.into_table());
                    let (d, en) = made?;
                    self.report.enables += u64::from(fix.fold_en);
                    self.report.resets += u64::from(fix.fold_sync);
                    edits.data.push((fix.seq, d));
                    let Some(clk) = fix.info.clk else {
                        return Err(Diagnostic::new(
                            SYN0001,
                            format!(
                                "legalize_dff: the flop {} has no clock",
                                subject.ir.str(subject.ir.seq_name(fix.seq))
                            ),
                        ));
                    };
                    edits.controls.push((fix.seq, clk, en));
                    if fix.fold_sync {
                        edits.sync.push((fix.seq, None));
                    }
                }
            }
            for (seq, d) in edits.data {
                subject.ir.set_seq_data(seq, d)?;
            }
            subject.ir.set_dff_controls(&edits.controls)?;
            subject.ir.set_dff_sync(&edits.sync)?;
        }
        self.report.gated = gated.values().map(|g| g.0).sum();
        for (m, (bits, first)) in gated {
            let module = subject.ir.module_name(BModuleId::new(m)).to_owned();
            let names = first.join(", ");
            let names = if bits > first.len() as u64 {
                format!("{names}, ...")
            } else {
                names
            };
            env.emit(
                Diagnostic::new(
                    SYN0130,
                    format!(
                        "module {module}: {bits} register bits keep their enable on the flop for clock gating, and no library flop carries it, so the mapping builds it as logic in front of the data pin ({names})"
                    ),
                )
                .with_payload(serde_json::json!({"module": module, "bits": bits, "first": first})),
            );
        }
        Ok(evidence)
    }
}

/// The carriers of the flow: the controls that the usable flops of `lib` carry, and with
/// `gating` (`synth.clock_gating.enable`) the enable of every flop when the library has a clock
/// gate cell that the pass `clock_gating` can use.
#[must_use]
pub fn carriers_of(lib: &crate::matchlib::MatchLib, gating: bool) -> Carriers {
    if gating {
        crate::map::seq::carriers_for_gating(lib)
    } else {
        crate::map::seq::carriers(lib)
    }
}
