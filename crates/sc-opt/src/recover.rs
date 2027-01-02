//! The pass `recover_area`, the phase `recovery` of `optimize`: area recovery under the
//! required times on the placed timer, after the setup repair. It is the greedy sizing step of
//! TILOS \[@fishburn85\] run in reverse (down in size where the slack allows), as the recovery
//! step of the published resizer walks the drivers with slack one size down
//! \[@openroad-rsz-source\], judged under the required times as an area recovery of a mapping is
//! \[@chen04\].
//!
//! A pass:
//! 1. The candidates are the live library cells whose size family has a member of strictly
//!    smaller area in their own Vt class ([`next_smaller`]) and that the guards leave to a
//!    resize (`candidates`: a fixed place, a cell the hold repair inserted, the clock
//!    network, a `set_dont_touch` mark). A cell at the least area of its family is never a
//!    candidate, so the work follows the cells that were sized up, not the design. A pass works
//!    on the candidates that are not settled (below), in one topological order made once for
//!    the run.
//! 2. Each candidate offers the next smaller member of its family, and more of them in the
//!    pass after one that kept its step with room to spare: one more size for each two times
//!    the loss of that step would fit again at every endpoint it cost (`sizes_for`), at most
//!    `MAX_JUMP`. A member is offered only when the design rules of the nets around the cell
//!    hold with it (`rules_hold`: the trial of a resized driver that the design-rule repair
//!    makes, and the transition limit of the new input pins).
//! 3. The step is judged by [`crate::remap::downsize_set_room_on`] on the placed timer with
//!    the wires of the committed placement: every endpoint of the cone of the move stays at or
//!    above the margin of the setup repair (`opt.repair_timing.setup_margin`), or no worse when
//!    it is below, with the losses of the steps already accepted in the pass counted. A step
//!    of several sizes that does not fit is judged again as a step of one. The cone of a step
//!    that an endpoint refuses ends at that endpoint.
//! 4. The accepted steps are one transaction and one timer sync, then the keep rule on the
//!    figures of the timer ([`crate::remap::no_worse_above`] on the worst slack, the total
//!    slack below the margin and the endpoints below it; no design-rule violation that was not
//!    there before on the nets around the steps; no hold endpoint harmed, by the guard of the
//!    hold repair). The steps of a pass are applied at once and judged together, as the moves
//!    of a sizing iteration are \[@coudert97\]. A part that is worse is taken back, and the
//!    timer, which still holds it, says what got worse (`suspects`): the setup endpoints that
//!    lost slack against the last kept state, the nets that got a design-rule violation that
//!    was not there and the hold endpoints that were harmed. The steps whose cell is on the
//!    worst path of such an endpoint or next to it (a path is slower by its cells and by the
//!    load a cell next to it puts on its nets), or within two nets of the pin of such a
//!    violation, are the suspects (a path hidden behind the worst one is not named). The
//!    rest, the steps that are no suspect, is tried first, in one commit, and then the suspects on the state
//!    the rest leaves. The suspects are searched by the same rule, so a single bad step costs
//!    the part, the rest and the step. A part with no suspect, with more than half of its
//!    steps as suspects, or that a cone before the commit found worse (no state to read) is
//!    halved instead \[@hwang72\] (in the order of the steps, the first half first). A rest
//!    that is worse (the evidence missed a cause) is halved with no look at its evidence, so a
//!    part of `n` steps costs at most `2 n` tries whatever the evidence says
//!    (`crate::recover_search`, unit tests with an oracle). Every part ends kept, or a single
//!    step that is worse and is left out of the later passes. The judgement of step 3 reads
//!    the timer before the pass, and the slack of an endpoint is that of its worst path: two
//!    steps that slow another path of the endpoint each change nothing alone and are worse
//!    together, which only the timer with both sees; the suspects name both, and the search
//!    keeps every step that is not part of such a set. A step of several sizes that is worse
//!    alone is tried again as a step of one, judged by the timer after its commit, not by the
//!    budget. A suspect part is judged by one cone of its steps before its commit
//!    (`foreseen_worse`): one the cone finds worse costs that cone and no transaction, no
//!    sync and no undo; the rest is not, because it is expected to be kept and the cone would
//!    cost as much as its sync. The timer never relaxes: every kept part is judged by the keep
//!    rule above.
//!
//! A step that a design rule refuses, that the slack refuses alone, or that the timer judges
//! worse alone after its commit, is settled: it is tried again only after a cell next to its
//! cell changed (a driver of its input nets or a load of its nets), so a pass works on what
//! the pass before it may have changed and not on every candidate again. The neighbourhood is
//! an approximation: a change further away that would let a settled step pass does not bring
//! it back, which can only leave a step out.
//!
//! The passes end when one accepts no step, or at `opt.recovery.max_passes`.
//!
//! Placement: the pass places no cell, a smaller cell stands where the cell it replaces stood.
//! In a step that must leave a legal placement legal (`legalize`, `legalize_changed` of
//! `optimize`) a step therefore takes only a member that fits the footprint of its cell
//! ([`in_footprint`]: the same site and height, no wider, the same supplies on its lower and
//! upper edges), because a member of less area may be wider or taller. The step of a cell is
//! then the nearest smaller member that fits, and the note `OPT0307` counts the cells whose
//! nearest smaller member was passed over and those with no member that fits. The other choice,
//! to place the changed cells on free sites as the sizing passes do (`size.rs`, `place_kept`),
//! moves cells after the timer judged the steps, so its result has to be judged again and is
//! taken back whole when the moves cost slack; the footprint rule keeps every step it takes
//! and needs no placement model. Without `legalize` every member is offered and a later
//! legalisation places the cells.
//!
//! Hold: a smaller cell is slower, so the delay of the cell itself never lowers a hold slack,
//! but its smaller input pins speed up the stage in front of it. `Timer::evaluate` gives the
//! setup side of a cone only, so hold is judged on the timer after the sync of the pass: an
//! endpoint below zero hold slack that is below its slack at the start of the phase by more
//! than `opt.repair_timing.ripple_ps` takes the part back. The floor is that of the start, not
//! of the last kept part, so the ripple is allowed once and not once for each part.
//! `Names::none()` serves the commits: a resize adds no name, so no commit scans the design.
//!
//! Sequential cells are not sized: their clock pin is on the clock network.
//!
//! Parallel and serial: the scan for the candidates, the guards that read the timer and the
//! design-rule trials run in parallel, one slot per input in input order. A cone runs its
//! levels in parallel from the bound of the timer on (`sc-timing` `incr/cone.rs`); the cones
//! of a pass run one after the other, because a cone is written into the one timer and put
//! back, and the budget makes the answer of a step depend on the steps accepted before it.
//! That serial part is the cones of a pass: one for each step that is not settled, one more
//! for a jump that does not fit, and one for each part the search tries before its commit. The
//! worst paths of the endpoints that lost slack are read in parallel, one task per path. The result is the
//! same at any thread count.
//!
//! Memory: the candidate list, the budget (one entry per endpoint that a cone of the pass
//! reached), the sizes asked for (one entry per step the last pass kept) and the nets around
//! the steps of a part, the setup endpoints below the margin of the last kept state (one entry
//! each, the list the timer already makes for its figures) and, for a part that is worse, the
//! worst paths of the `LOSERS` endpoints that lost most and the cells next to them. Nothing
//! else is sized by the design.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::id::{InstId, LibCellId, NetId};
use craft_db::library::PinDirection;
use craft_db::{DesignPlacement, InstOrigin, LibSet, MasterRef, PlaceStatus, Snapshot};
use craft_kernel::{Analyses, Cx, Env, fail_in, try_map};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_buffer::Sizes;
use sc_synth::{DontUse, NetlistSubject};
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcIndex, DrcReady, NetKind};
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, Rf, Scenario, VertexId};
use sc_timing::{Figures, HfnKnobs, Rules, Timing, TimingKey};
use schemars::JsonSchema;
use serde::Serialize;

use crate::codes::{
    RECOVERY_FOOTPRINT, RECOVERY_PART_UNDONE, RECOVERY_PASS_LIMIT, RECOVERY_SUMMARY,
    RECOVERY_UNDO_FAILED, RECOVERY_UNTIMED,
};
use crate::engine::drv::net::{TrialNet, stage_trial};
use crate::engine::vt::VtMap;
use crate::hold::guard::{hold_base, hold_harm, violators};
use crate::hooks::{RecoverFault, armed};
use crate::remap::{
    CONE_LIMIT, Fit, FitTimer, SlackBudget, UNJUDGEABLE, downsize_set_room_on, no_worse_above,
};
use crate::rewrite::topo_order;
use crate::{
    Blocked, Fix, HierState, Names, Object, OptBufferKnobs, OptKnobs, OptRecoveryKnobs,
    OptRepairTimingKnobs, ResizePlan,
};

/// The instances of one block of the parallel scan for the candidates.
const BLOCK: u32 = 4096;

/// The most sizes a cell goes down in one pass. A cell asks for more than one size only in
/// the pass after one that kept its step, and for as many as the room that step left allows
/// (`sizes_for`), so the bound holds the cost of a jump that does not fit (one cone more, then
/// the step of one size) to cells whose last step left room for it.
const MAX_JUMP: u8 = 4;

/// Why the passes ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// A pass accepted no step: nothing is left to take.
    #[default]
    NoStep,
    /// `opt.recovery.max_passes` passes ran and the last one still took cells.
    PassLimit,
    /// The design has no timed setup endpoint: no required time to recover under.
    Untimed,
}

/// The figures of the placed timer and the cell area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverFigures {
    /// The worst setup slack in ps.
    pub wns_ps: Option<f64>,
    /// The total negative setup slack in ps.
    pub tns_ps: f64,
    /// The endpoints below the setup margin.
    pub violating: u64,
    /// The cell area in um^2.
    pub area_um2: f64,
}

/// The candidates the guards hold, by guard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Held {
    /// A fixed place.
    pub fixed: u64,
    /// A cell the hold repair inserted.
    pub hold: u64,
    /// A pin on the clock network.
    pub clock: u64,
    /// A `set_dont_touch` mark.
    pub dont_touch: u64,
}

/// What the footprint rule of a step that keeps the placement legal did at the start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Footprint {
    /// The cells whose nearest member of less area does not fit their footprint and was
    /// passed over.
    pub passed_over: u64,
    /// The cells of them with no smaller member that fits: they stay as they are.
    pub no_member: u64,
}

/// One pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverPass {
    /// The candidates the pass looked at.
    pub candidates: u64,
    /// The steps a design rule refused.
    pub refused_rules: u64,
    /// The steps the slack of an endpoint refused.
    pub refused_slack: u64,
    /// The cells whose step the fit rule accepted.
    pub accepted: u64,
    /// The size steps kept after the timer judged them (a cell that went two sizes down counts
    /// two).
    pub kept: u64,
    /// The parts of the pass taken back.
    pub undone_parts: u64,
    /// The parts of the pass that the endpoints, nets and hold endpoints that got worse split
    /// into the steps next to them and the rest, not into halves.
    pub by_evidence: u64,
    /// The commits of the pass: one transaction, one timer sync and one keep rule each.
    pub commits: u64,
    /// The cones that judged a part before its commit.
    pub cones: u64,
    /// The figures after the pass.
    pub after: RecoverFigures,
}

/// The output of the pass `recover_area`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverOut {
    /// The figures before the first pass.
    pub start: RecoverFigures,
    /// The figures at the end.
    pub end: RecoverFigures,
    /// The candidates at the start: the cells above the least area of their family, before
    /// the guards.
    pub candidates: u64,
    /// The candidates the guards hold.
    pub held: Held,
    /// With `legalize`: the candidates the footprint rule changed the step of.
    pub footprint: Footprint,
    /// The passes.
    pub passes: Vec<RecoverPass>,
    /// The cells that ended smaller than they started.
    pub cells: u64,
    /// The size steps kept, over all passes.
    pub steps: u64,
    /// The single steps the timer judged worse after their commit, left out of the later
    /// passes.
    pub left_out: u64,
    /// Why the passes ended.
    pub stop: Stop,
}

/// The pass that takes area back under the required times of a placed netlist.
#[derive(Debug, Default)]
pub struct RecoverArea {
    /// What the last run did.
    pub out: RecoverOut,
    /// Whether the step must leave a legal placement legal (`legalize_changed` of `optimize`):
    /// the pass places no cell, so a step takes only a member that fits the footprint of its
    /// cell.
    pub legalize: bool,
}

impl RecoverArea {
    /// The pass that keeps a legal placement legal when `legalize` is set.
    #[must_use]
    pub fn keeping(legalize: bool) -> RecoverArea {
        RecoverArea {
            legalize,
            ..RecoverArea::default()
        }
    }

    /// The description of the pass. Its check is exempt: a resize keeps the function of the
    /// cell, and `run.self_check` runs the independent check of every edit (`OPT0004`).
    pub const META: PassMeta = PassMeta::new(
        "recover_area",
        "Take area back on a placed netlist: each cell above the least area of its family goes down in size pass by pass while the design rules hold and every endpoint of its cone keeps the setup margin",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "opt.repair_timing",
        "opt.recovery",
        "synth",
        "run.self_check",
        "timing",
        "wire",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0004", "OPT0090", "OPT0174", "OPT0175", "OPT0176", "OPT0177", "OPT0178", "OPT0307",
        "DB0225", "TIM0108", "TIM0401", "APP1426", "KRN0002", "KRN0003",
    ])
    .with_phases(&[
        "recover",
        "candidates",
        "order",
        "rules",
        "judge",
        "cone",
        "foresee",
        "suspects",
        "around",
        "edit",
        "sync",
        "undo",
    ])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a resize keeps the function of the cell and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for RecoverArea {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = RecoverOut::default();
        let mut an = craft_kernel::take(env);
        // The commits of the kept passes, to take back when the pass fails.
        let start = an.mark(subject.db_mut(), &mut []);
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        let r = body(&mut cx, &mut an, self.legalize);
        let r = match r {
            Ok(o) => an.release(cx.db, start, &mut []).map(|()| o),
            Err(mut e) => {
                if let Err(u) = an.back_to(cx.db, start, &mut []) {
                    e.message = format!(
                        "{} (and the commits of the earlier passes could not be taken back: {})",
                        e.message, u.message
                    );
                }
                Err(e)
            }
        };
        self.out = craft_kernel::put_back(cx.env, an, r)?;
        Ok(())
    }
}

/// The faults of the pass, read once on the caller: the trials run on pool threads.
#[derive(Clone, Copy, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
pub(crate) struct Faults {
    smallest_member: bool,
    rules_unchecked: bool,
    slack_unchecked: bool,
    keep_worse: bool,
    no_retry: bool,
    hold_unchecked: bool,
    fixed_goes: bool,
    clock_goes: bool,
    marked_goes: bool,
    no_pass_limit: bool,
    no_margin: bool,
    by_instance: bool,
    budget_reset: bool,
    judge_settled: bool,
    retry_rules: bool,
    one_size: bool,
    hold_floor_moves: bool,
    rules_by_count: bool,
    no_evidence: bool,
    any_footprint: bool,
}

impl Faults {
    fn current() -> Faults {
        Faults {
            smallest_member: armed(RecoverFault::SmallestMember),
            rules_unchecked: armed(RecoverFault::RulesUnchecked),
            slack_unchecked: armed(RecoverFault::SlackUnchecked),
            keep_worse: armed(RecoverFault::KeepWorse),
            no_retry: armed(RecoverFault::NoRetry),
            hold_unchecked: armed(RecoverFault::HoldUnchecked),
            fixed_goes: armed(RecoverFault::FixedGoes),
            clock_goes: armed(RecoverFault::ClockGoes),
            marked_goes: armed(RecoverFault::MarkedGoes),
            no_pass_limit: armed(RecoverFault::NoPassLimit),
            no_margin: armed(RecoverFault::NoMargin),
            by_instance: armed(RecoverFault::ByInstance),
            budget_reset: armed(RecoverFault::BudgetReset),
            judge_settled: armed(RecoverFault::JudgeSettled),
            retry_rules: armed(RecoverFault::RetryRules),
            one_size: armed(RecoverFault::OneSize),
            hold_floor_moves: armed(RecoverFault::HoldFloorMoves),
            rules_by_count: armed(RecoverFault::RulesByCount),
            no_evidence: armed(RecoverFault::NoEvidence),
            any_footprint: armed(RecoverFault::AnyFootprint),
        }
    }
}

/// The step of `cell`: the member of its size family with the largest area strictly below
/// its own, in its own Vt class (a recovery makes no Vt swap). A repeater (a buffer or an
/// inverter by its function) stays in its Liberty `cell_footprint` when it has one, so a data
/// buffer does not become a clock buffer or a delay cell of the same function. `None` for a
/// cell at the least area of its family.
#[must_use]
pub fn next_smaller(
    libs: &LibSet,
    sizes: &Sizes,
    vt: &VtMap,
    cell: LibCellId,
) -> Option<LibCellId> {
    next_smaller_with(libs, sizes, vt, cell, false, false)
}

/// [`next_smaller`] with the test fault `smallest` of [`step_of`], and with `footprint` among
/// the members that fit the footprint of `cell` only ([`in_footprint`]).
fn next_smaller_with(
    libs: &LibSet,
    sizes: &Sizes,
    vt: &VtMap,
    cell: LibCellId,
    smallest: bool,
    footprint: bool,
) -> Option<LibCellId> {
    let m = libs.master(cell);
    let own = Member {
        cell,
        class: vt.class(cell),
        family: m.liberty_footprint.as_deref(),
    };
    let smaller = sizes
        .smaller(cell)
        .filter(|&c| !footprint || in_footprint(libs, cell, c))
        .map(|c| Member {
            cell: c,
            class: vt.class(c),
            family: libs.master(c).liberty_footprint.as_deref(),
        });
    step_of(
        &own,
        crate::edit::buffer_pins(m).is_some(),
        smaller,
        smallest,
    )
}

/// Whether an instance of `to` is legal wherever an instance of `from` is, in its place and
/// orientation: the same site and height, a width that is no larger, and the same supply on its
/// lower and on its upper edge (`sc_place::same_row_fit`). Those are the tests of the placement
/// check that read the master (inside the rows, on a site, on a row boundary, the rail of a
/// cell of several rows, no overlap). The relation is transitive, so a step of several sizes
/// that fits each member before it fits the cell.
#[must_use]
pub fn in_footprint(libs: &LibSet, from: LibCellId, to: LibCellId) -> bool {
    let (a, b) = (libs.master(from), libs.master(to));
    a.site == b.site && b.size.x <= a.size.x && sc_place::same_row_fit(a, b)
}

/// The step up of `cell`: the member of its size family with the least area strictly above
/// its own, under the rules of [`next_smaller`] (its own Vt class, and a repeater in its
/// footprint). `None` for a cell at the largest area of its family.
#[must_use]
pub fn next_larger(libs: &LibSet, sizes: &Sizes, vt: &VtMap, cell: LibCellId) -> Option<LibCellId> {
    let m = libs.master(cell);
    let own = Member {
        cell,
        class: vt.class(cell),
        family: m.liberty_footprint.as_deref(),
    };
    let larger = sizes.larger(cell).map(|c| Member {
        cell: c,
        class: vt.class(c),
        family: libs.master(c).liberty_footprint.as_deref(),
    });
    step_of(&own, crate::edit::buffer_pins(m).is_some(), larger, false)
}

/// The steps up of `cell` a sizing may choose among: the cells of
/// [`crate::engine::moves::swappable`] (its size family within the area and leakage limits of
/// the size-up of the setup search) with an area strictly above its own, under the rules of
/// [`next_smaller`] (its own Vt class, and a repeater in its footprint), the nearest in size
/// first. The first one is [`next_larger`] when the limits leave it in.
#[must_use]
pub fn larger_members(libs: &LibSet, sizes: &Sizes, vt: &VtMap, cell: LibCellId) -> Vec<LibCellId> {
    let m = libs.master(cell);
    let own = Member {
        cell,
        class: vt.class(cell),
        family: m.liberty_footprint.as_deref(),
    };
    let repeater = crate::edit::buffer_pins(m).is_some();
    let area = |c: LibCellId| libs.master(c).area_um2.filter(|a| a.is_finite());
    let Some(a0) = area(cell) else {
        return Vec::new();
    };
    crate::engine::moves::swappable(libs, sizes, cell)
        .into_iter()
        .filter(|&c| area(c).is_some_and(|a| a > a0))
        .filter(|&c| {
            fits(
                &own,
                repeater,
                &Member {
                    cell: c,
                    class: vt.class(c),
                    family: libs.master(c).liberty_footprint.as_deref(),
                },
            )
        })
        .collect()
}

/// The members of the size family of `cell` that may stand for it: every drive and every
/// variant of its function, of any area, under the rules of [`next_smaller`] (its own Vt class,
/// and a repeater in its footprint), in (area, ID) order. The cell itself is among them when it
/// may be used.
#[must_use]
pub fn family_members(libs: &LibSet, sizes: &Sizes, vt: &VtMap, cell: LibCellId) -> Vec<LibCellId> {
    let m = libs.master(cell);
    let own = Member {
        cell,
        class: vt.class(cell),
        family: m.liberty_footprint.as_deref(),
    };
    let repeater = crate::edit::buffer_pins(m).is_some();
    sizes
        .group(cell)
        .iter()
        .map(|&(_, c)| c)
        .filter(|&c| {
            fits(
                &own,
                repeater,
                &Member {
                    cell: c,
                    class: vt.class(c),
                    family: libs.master(c).liberty_footprint.as_deref(),
                },
            )
        })
        .collect()
}

/// Whether the member `c` of the size family of `own` may stand for it in a sizing step: its
/// Vt class, and for a repeater with a footprint its footprint too.
fn fits(own: &Member<'_>, repeater: bool, c: &Member<'_>) -> bool {
    c.class == own.class && (!repeater || own.family.is_none() || c.family == own.family)
}

/// A member of a size family as [`step_of`] reads it.
#[derive(Clone, Copy, Debug)]
struct Member<'a> {
    cell: LibCellId,
    /// Its Vt class.
    class: u32,
    /// Its Liberty `cell_footprint`.
    family: Option<&'a str>,
}

/// The step of the cell `own` among the members `smaller` of its size family with a smaller
/// area, the nearest in size first: the first of its Vt class, and for a repeater with a
/// footprint the first of its footprint too. `smallest` (a test fault) takes the last one.
fn step_of<'a>(
    own: &Member<'_>,
    repeater: bool,
    smaller: impl Iterator<Item = Member<'a>>,
    smallest: bool,
) -> Option<LibCellId> {
    let mut fits = smaller.filter(|c| fits(own, repeater, c));
    if smallest {
        return fits.last().map(|c| c.cell);
    }
    fits.next().map(|c| c.cell)
}

/// Why a guard holds a candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Fixed,
    HoldCell,
}

/// A cell whose nearest member of less area the footprint rule passed over: the cell, its
/// master, that member, and whether a smaller member that fits is left.
type PassedOver = (InstId, LibCellId, LibCellId, bool);

/// The candidates of one block of the instance table, with the cells the guards that need no
/// timer hold (a fixed place and the origin of the hold repair) and, with `footprint`, the
/// free cells whose nearest member of less area does not fit their footprint, in instance
/// order. They stay among the free cells: the guards that read the timer come first.
fn scan_block(
    snap: &Snapshot,
    libs: &LibSet,
    run: (&Sizes, &VtMap, Faults, bool),
    block: u32,
) -> (Vec<InstId>, Vec<Hold>, Vec<PassedOver>) {
    let (sizes, vt, faults, footprint) = run;
    let d = &snap.design;
    let lo = block.saturating_mul(BLOCK);
    let hi = d.insts.len().min(lo.saturating_add(BLOCK));
    let (mut free, mut held, mut passed) = (Vec::new(), Vec::new(), Vec::new());
    for i in (lo..hi).map(InstId::new) {
        if !d.insts.is_alive(i) {
            continue;
        }
        let MasterRef::LibCell(cur) = *d.insts.master.get(i.raw()) else {
            continue;
        };
        let Some(any) = next_smaller_with(libs, sizes, vt, cur, faults.smallest_member, false)
        else {
            continue;
        };
        if *d.insts.status.get(i.raw()) == PlaceStatus::Fixed && !faults.fixed_goes {
            held.push(Hold::Fixed);
        } else if d.insts.origin_of(i) == InstOrigin::Hold {
            held.push(Hold::HoldCell);
        } else if footprint {
            let fit = next_smaller_with(libs, sizes, vt, cur, faults.smallest_member, true);
            if fit != Some(any) {
                passed.push((i, cur, any, fit.is_some()));
            }
            free.push(i);
        } else {
            free.push(i);
        }
    }
    (free, held, passed)
}

/// What the design-rule trial of a step reads.
pub(crate) struct RuleCx<'a> {
    pub(crate) drc: DrcReady<'a>,
    pub(crate) ix: &'a DrcIndex<'a>,
    pub(crate) calc: &'a StageCalc<'a>,
    pub(crate) snap: &'a Snapshot,
    pub(crate) libs: &'a LibSet,
    pub(crate) at: &'a dyn craft_db::PlacementView,
    pub(crate) fallback: Option<f64>,
}

/// Whether the design rules of the nets around `inst` hold with the cell `to`: each net an
/// output pin drives is tried with `to` as its driver (the trial of a resized driver of the
/// design-rule repair, [`stage_trial`]) against the capacitance, transition and fanout limits of
/// the pin of `to` and the transition limits of the sinks, and the slew at each input pin is
/// held to the transition limit of the pin of `to`. A net the trial cannot read (no driver
/// place, another driver, not a data net) refuses the step. Work: the pins of the nets of the
/// instance.
pub(crate) fn rules_hold(cx: &RuleCx<'_>, inst: InstId, to: LibCellId) -> Result<bool, Diagnostic> {
    let d = &cx.snap.design;
    let tm = cx.drc.timer();
    let m = cx.libs.master(to);
    for q in d.pins_of(inst) {
        let Some(vid) = tm.pin_vertex(q) else {
            continue;
        };
        let lib_pin = tm.vertex_info(vid).pin;
        let Some(pin) = m.pins.get(usize::from(lib_pin)) else {
            return Ok(false);
        };
        let Some(net) = *d.pins.net.get(q.raw()) else {
            continue;
        };
        let Some(flat) = cx.drc.flat_net(net) else {
            return Ok(false);
        };
        match pin.direction {
            PinDirection::Output => {
                if cx.drc.net_kind(flat) != NetKind::Data {
                    return Ok(false);
                }
                let (Some(ns), Some(nl)) = (
                    cx.drc.net_stage(flat, cx.at),
                    cx.drc.net_limits(cx.ix, flat),
                ) else {
                    return Ok(false);
                };
                let (Some(at), Some((dp, _, out_pin))) = (ns.at, ns.driver) else {
                    return Ok(false);
                };
                if dp != q {
                    return Ok(false);
                }
                let lim = crate::engine::read::limits(
                    cx.drc.pin_limits(&nl.driver_sdc, to, out_pin),
                    cx.fallback,
                );
                let tree = cx.calc.stage_tree(at, &ns.sinks)?;
                let net = TrialNet {
                    ns: &ns,
                    nl: &nl,
                    at,
                    inputs: &[],
                };
                let t = stage_trial(cx.calc, &net, &tree, to, out_pin)?;
                if t.load_viol
                    || t.load_ff > lim.max_cap_ff
                    || t.out_slew > lim.max_trans_ps
                    || ns.fanout_load > lim.max_fanout
                {
                    return Ok(false);
                }
            }
            PinDirection::Input => {
                let Some(nl) = cx.drc.net_limits(cx.ix, flat) else {
                    continue;
                };
                let Some(limit) = cx.drc.pin_limits(&nl.generic, to, lib_pin).max_transition else {
                    continue;
                };
                let s = tm.slew_ready(vid, Scenario(0))?[El::Late.idx()];
                if s[0].max(s[1]) > limit {
                    return Ok(false);
                }
            }
            _ => {}
        }
    }
    Ok(true)
}

/// The nets whose design rules a resize of `insts` can change: the nets on their pins and the
/// nets the loads of their output nets drive (a slower edge at a load pin is a slower edge at
/// its output). In net order, each once. The loads of a net are read from the graph of
/// `timer`. Work: the pins of those nets.
pub(crate) fn nets_around(
    timer: &sc_timing::Timer,
    snap: &Snapshot,
    libs: &LibSet,
    insts: &[InstId],
) -> Vec<NetId> {
    let design = &snap.design;
    let is_output = |q: craft_core::id::PinId| -> bool {
        let i = *design.pins.inst.get(q.raw());
        let MasterRef::LibCell(c) = *design.insts.master.get(i.raw()) else {
            return false;
        };
        timer.pin_vertex(q).is_some_and(|v| {
            libs.master(c)
                .pins
                .get(usize::from(timer.vertex_info(v).pin))
                .is_some_and(|p| p.direction == PinDirection::Output)
        })
    };
    let graph = timer.graph();
    let mut out: BTreeSet<NetId> = BTreeSet::new();
    for &i in insts {
        for q in design.pins_of(i) {
            let Some(net) = *design.pins.net.get(q.raw()) else {
                continue;
            };
            out.insert(net);
            if !is_output(q) {
                continue;
            }
            let Some(flat) = timer.graph_net(net) else {
                continue;
            };
            for &sv in graph.nets.sinks.row(flat as usize) {
                let Some(load) = timer.vertex_pin(VertexId(sv)) else {
                    continue;
                };
                let li = *design.pins.inst.get(load.raw());
                for o in design.pins_of(li) {
                    if is_output(o)
                        && let Some(on) = *design.pins.net.get(o.raw())
                    {
                        out.insert(on);
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

/// The cells next to the cells `insts`: the cells with a pin on a net of one of them (the
/// drivers of their input nets, the loads of their output nets and the other loads of their
/// input nets), read from the graph of `timer`. Work: the pins of those nets.
pub(crate) fn cells_around(
    timer: &sc_timing::Timer,
    snap: &Snapshot,
    insts: &[InstId],
) -> BTreeSet<InstId> {
    let d = &snap.design;
    let g = timer.graph();
    let mut out: BTreeSet<InstId> = BTreeSet::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for &i in insts {
        for q in d.pins_of(i) {
            let Some(f) = (*d.pins.net.get(q.raw())).and_then(|n| timer.graph_net(n)) else {
                continue;
            };
            if !seen.insert(f) {
                continue;
            }
            let driver = g.nets.driver[f as usize];
            let sinks = g.nets.sinks.row(f as usize).iter().copied();
            for v in sinks.chain((driver != sc_timing::graph::NONE).then_some(driver)) {
                if let Some(p) = timer.vertex_pin(VertexId(v)) {
                    out.insert(*d.pins.inst.get(p.raw()));
                }
            }
        }
    }
    for i in insts {
        out.remove(i);
    }
    out
}

/// What the timer says of a state: the figures the keep rule compares, the design-rule
/// violations on the nets asked and the hold endpoints below zero.
pub(crate) struct Judged {
    pub(crate) f: Figures,
    pub(crate) rules: BTreeSet<RuleKey>,
    pub(crate) hold: Vec<(usize, f64)>,
    /// The setup endpoints below the margin: the key of the pin or port
    /// (`Timer::vertex_key`), the endpoint of the timer that read it (valid only for the
    /// state that was read), the slack. In key order.
    pub(crate) below: Vec<(u32, usize, f64)>,
}

/// One design-rule violation as the keep rule reads it: the pin or port (`Timer::vertex_key`,
/// which survives a renumbering of the graph), the class and the edge. A pin is on one net,
/// so the key of a violation is the same before and after the commit of a part, also of a
/// part that adds a buffer and a net.
pub(crate) type RuleKey = (u32, DrcClass, Option<Rf>);

/// The session of one run: the knobs, the library tables and the timer.
pub(crate) struct Run<'a> {
    pub(crate) sizes: Sizes,
    pub(crate) vt: VtMap,
    pub(crate) rules: Rules,
    pub(crate) margin_ps: f64,
    pub(crate) margin_fixed: i64,
    pub(crate) ripple_ps: f64,
    pub(crate) max_passes: u32,
    pub(crate) check: bool,
    pub(crate) faults: Faults,
    /// Whether a step takes only a member that fits the footprint of its cell
    /// ([`in_footprint`]): the area recovery of a step that keeps the placement legal.
    pub(crate) footprint: bool,
    pub(crate) timing: &'a mut Timing,
}

impl Run<'_> {
    /// Sets the margin the figures of [`Run::judge`] are read below.
    pub(crate) fn set_margin(&mut self, margin_ps: f64) {
        self.margin_ps = margin_ps;
        self.margin_fixed = TNS_SCALE.to_fixed(margin_ps).unwrap_or(0);
    }

    /// The timer at the latest snapshot of `cx`, read for `nets`.
    pub(crate) fn judge(&mut self, cx: &mut Cx<'_>, nets: &[NetId]) -> Result<Judged, Diagnostic> {
        let snap = cx.db.snapshot();
        let at = DesignPlacement::of(cx.db.id(), &snap);
        // The notes of a timer this call built (the pass ran first, or alone) are raised once.
        let (view, notes) = self.timing.placed(cx.db, &at, self.rules, &cx.env.job)?;
        for n in notes {
            cx.env.emit(n);
        }
        let timer = view.timer();
        timer.update(&Timing::meter(&cx.env.job))?;
        let (f, hold, below) = {
            let guard = timer.timing_ready(Scenario(0))?;
            let tr = guard.ready();
            let (sf, below) = tr.slack_figures(self.margin_ps)?;
            let t = tr.timer();
            let mut below: Vec<(u32, usize, f64)> = below
                .into_iter()
                .map(|(ei, s)| {
                    let key = t
                        .vertex_key(t.endpoints()[ei].vertex)
                        .unwrap_or(u32::MAX - u32::try_from(ei).unwrap_or(0));
                    (key, ei, s)
                })
                .collect();
            below.sort_by_key(|&(k, _, _)| k);
            let (wns_ps, tns_ps) = tr.wns_tns(El::Late);
            (
                Figures {
                    wns_fixed: sf.wns,
                    tns_fixed: sf.tns,
                    wns_ps,
                    tns_ps,
                    tns_boundary_ps: 0.0,
                    violators: sf.violating,
                },
                hold_base(&violators(tr, El::Early)),
                below,
            )
        };
        let rules = rule_violations(timer, nets)?;
        Ok(Judged {
            f,
            rules,
            hold,
            below,
        })
    }

    /// The design-rule violations on `nets` at the latest snapshot of `cx`: the one read of a
    /// try before its commit, whose figures are those of the state before it.
    pub(crate) fn rules_on(
        &mut self,
        cx: &mut Cx<'_>,
        nets: &[NetId],
    ) -> Result<BTreeSet<RuleKey>, Diagnostic> {
        let snap = cx.db.snapshot();
        let at = DesignPlacement::of(cx.db.id(), &snap);
        let (view, _) = self.timing.placed(cx.db, &at, self.rules, &cx.env.job)?;
        rule_violations(view.timer(), nets)
    }
}

/// The design-rule violations (transition, capacitance, fanout) on `nets` in the first
/// scenario, the records `sc_timing::PlacedRegions::rule_violations` counts, each by its key:
/// a count would let a new violation hide behind one the part cleared. Work: the pins of the
/// nets and the untimed cone behind them.
fn rule_violations(
    timer: &mut sc_timing::Timer,
    nets: &[NetId],
) -> Result<BTreeSet<RuleKey>, Diagnostic> {
    let flat: BTreeSet<u32> = nets.iter().filter_map(|&n| timer.graph_net(n)).collect();
    let flat: Vec<u32> = flat.into_iter().collect();
    let records: Vec<(VertexId, DrcClass, Option<Rf>)> = {
        let guard = timer.drc_ready(Scenario(0))?;
        guard
            .ready()
            .design_rules_of(&flat)
            .records
            .iter()
            .map(|r| (r.vertex, r.class, r.edge))
            .collect()
    };
    // A spare slot of the graph has no pin and no violation; its key is kept apart.
    Ok(records
        .into_iter()
        .map(|(v, class, edge)| (timer.vertex_key(v).unwrap_or(u32::MAX - v.0), class, edge))
        .collect())
}

pub(crate) fn figures(f: &Figures, area_um2: f64) -> RecoverFigures {
    RecoverFigures {
        wns_ps: f.wns_ps,
        tns_ps: f.tns_ps,
        violating: f.violators,
        area_um2,
    }
}

pub(crate) fn show_ps(v: Option<f64>) -> String {
    v.map_or_else(|| "none".to_owned(), |v| format!("{v:.3}"))
}

/// What a part of a pass was worse by, for the note of its undo.
fn worse_by(now: &Judged, base: &Judged, margin_fixed: i64, harmed: u64) -> Option<String> {
    worse_by_with(now, base, margin_fixed, harmed, false)
}

/// [`worse_by`]; `by_count` (a test fault) compares the design-rule violations by their number.
pub(crate) fn worse_by_with(
    now: &Judged,
    base: &Judged,
    margin_fixed: i64,
    harmed: u64,
    by_count: bool,
) -> Option<String> {
    if !no_worse_above(&now.f, &base.f, margin_fixed) {
        return Some(format!(
            "the setup figures are worse (worst slack {} ps after {} ps, {} endpoints below the margin after {})",
            show_ps(now.f.wns_ps),
            show_ps(base.f.wns_ps),
            now.f.violators,
            base.f.violators
        ));
    }
    let new = if by_count {
        now.rules.len().saturating_sub(base.rules.len())
    } else {
        now.rules.difference(&base.rules).count()
    };
    if new > 0 {
        return Some(format!(
            "the nets around its cells break {new} design rules that held before ({} violations after {})",
            now.rules.len(),
            base.rules.len()
        ));
    }
    if harmed > 0 {
        return Some(format!("{harmed} hold endpoints are worse"));
    }
    None
}

/// The key and the rules of the timer of the pass: those of the setup repair, so the phases of
/// `optimize` share one timer.
pub(crate) fn timer_key(env: &Env) -> Result<(TimingKey, Rules), Diagnostic> {
    let ok = OptKnobs::from_values(&env.knobs)?;
    let bk = OptBufferKnobs::from_values(&env.knobs)?;
    let mut key = TimingKey::of(env)?;
    key.bound = u32::try_from(HfnKnobs::from_values(&env.knobs)?.threshold).unwrap_or(u32::MAX);
    let rules = Rules {
        fanout_fallback: (ok.max_fanout > 0).then(|| {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = ok.max_fanout as f64;
            v
        }),
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    Ok((key, rules))
}

fn body(cx: &mut Cx<'_>, an: &mut Analyses, legalize: bool) -> Result<RecoverOut, Diagnostic> {
    let _phase = cx.env.live.phase("recover");
    let rk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
    let ck = OptRecoveryKnobs::from_values(&cx.env.knobs)?;
    let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
    };
    let check = sc_synth::self_check_on(&cx.env.knobs)?;
    let (key, rules) = timer_key(cx.env)?;
    let faults = Faults::current();
    let snap0 = cx.db.snapshot();
    let Some(libs0) = snap0.design.libs.clone() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let margin_ps = if faults.no_margin {
        0.0
    } else {
        rk.setup_margin
    };
    let mut timing = an.lease::<Timing>(cx.db, cx.env, (), key)?;
    let mut hs = if check {
        Some(an.lease::<HierState>(cx.db, cx.env, (), false)?)
    } else {
        None
    };
    let mut run = Run {
        sizes: Sizes::new(&libs0, |n| dont_use.matches(n)),
        vt: VtMap::new(&libs0, &[]),
        rules,
        margin_ps,
        margin_fixed: TNS_SCALE.to_fixed(margin_ps).unwrap_or(0),
        ripple_ps: rk.ripple_ps,
        max_passes: u32::try_from(ck.max_passes).unwrap_or(1),
        check,
        faults,
        footprint: legalize && !faults.any_footprint,
        timing: &mut timing,
    };
    let r = passes(cx, an, &mut run, hs.as_deref_mut(), &snap0, &libs0);
    drop(run);
    an.give_back(cx.db, timing);
    if let Some(hs) = hs {
        an.give_back(cx.db, hs);
    }
    r
}

/// The candidates of the design that the guards leave to a resize, in instance order, with the
/// counts of the held ones.
fn candidates(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    snap: &Snapshot,
    libs: &LibSet,
    out: &mut RecoverOut,
    blocked: &mut Blocked,
) -> Result<Vec<InstId>, Diagnostic> {
    let _p = cx.env.live.phase("candidates");
    let d = &snap.design;
    let blocks = d.insts.len().div_ceil(BLOCK) as usize;
    let faults = run.faults;
    let scan = (&run.sizes, &run.vt, faults, run.footprint);
    let parts = craft_kernel::map_range(blocks, |b| {
        scan_block(snap, libs, scan, u32::try_from(b).unwrap_or(u32::MAX))
    });
    let mut free: Vec<InstId> = Vec::new();
    // In instance order: the blocks are, and so is each block.
    let mut passed: Vec<PassedOver> = Vec::new();
    let mut first: Option<PassedOver> = None;
    for (f, h, p) in parts {
        out.candidates += (f.len() + h.len()) as u64;
        out.held.fixed += h.iter().filter(|x| **x == Hold::Fixed).count() as u64;
        out.held.hold += h.iter().filter(|x| **x == Hold::HoldCell).count() as u64;
        passed.extend(p);
        free.extend(f);
    }
    // The guards that read the timer: the clock network and the marks of the constraints.
    // The reads are parallel, one per pin of a candidate; the counts and the notes are made in
    // instance order.
    let at = DesignPlacement::of(cx.db.id(), snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer: &sc_timing::Timer = view.timer();
    let marks = timer.dont_touch();
    let clocked: Vec<bool> = craft_kernel::map_range(free.len(), |k| {
        d.pins_of(free[k]).iter().any(|&q| {
            timer
                .pin_vertex(q)
                .is_some_and(|v| timer.clock_net().is_member(v))
        })
    });
    let mut cands = Vec::with_capacity(free.len());
    for (i, on_clock) in free.into_iter().zip(clocked) {
        if on_clock && !faults.clock_goes {
            out.held.clock += 1;
        } else if marks.inst(i) && !faults.marked_goes {
            out.held.dont_touch += 1;
            blocked.add(Object::Inst(i), Fix::Resize);
        } else if let Ok(k) = passed.binary_search_by_key(&i, |p| p.0) {
            // The footprint rule, after every guard: a cell a guard holds is not counted.
            out.footprint.passed_over += 1;
            first = first.or(Some(passed[k]));
            if passed[k].3 {
                cands.push(i);
            } else {
                out.footprint.no_member += 1;
            }
        } else {
            cands.push(i);
        }
    }
    if let Some((inst, from, to, _)) = first {
        cx.env.emit(Diagnostic::new(
            RECOVERY_FOOTPRINT,
            format!(
                "the area recovery places no cell and the step keeps the placement legal: for {} cells the nearest member of less area does not fit the footprint of the cell (another site or height, wider, or another supply on its lower or upper edge) and was passed over; {} of them have no smaller member that fits and stay as they are (first: `{}`, `{}` not to `{}`)",
                out.footprint.passed_over,
                out.footprint.no_member,
                d.inst_name(inst),
                libs.master(from).name,
                libs.master(to).name,
            ),
        ));
    }
    Ok(cands)
}

/// The order of the candidates of every pass: topological (a cell after the candidates that
/// drive its inputs, ties by instance), the order of the recovery of the remap. The steps that
/// share an endpoint take its slack in this order. A resize changes no connection, so the order
/// is made once for the run and a pass reads it.
fn ordered(snap: &Snapshot, run: &Run<'_>, cands: &[InstId]) -> Vec<InstId> {
    if run.faults.by_instance {
        return cands.to_vec();
    }
    topo_order(&snap.design, cands)
}

/// One step: the cell, its master, the smaller member it takes and how many sizes below its
/// master that member is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    inst: InstId,
    from: LibCellId,
    to: LibCellId,
    sizes: u8,
    /// The sizes its cell asks for in the next pass when this step is kept.
    ask: u8,
}

/// A candidate of a pass: the cell, its master and the smaller members a step may take, the
/// nearest first.
type Offer = (InstId, LibCellId, Vec<LibCellId>);

/// The members of the family of `cur` that a step may take, the nearest in size first, at
/// most `most` of them (the step of each is [`next_smaller`] of the one before).
fn sizes_below(libs: &LibSet, run: &Run<'_>, cur: LibCellId, most: u8) -> Vec<LibCellId> {
    let mut out = Vec::new();
    let mut c = cur;
    while out.len() < usize::from(most) {
        let Some(t) = next_smaller_with(
            libs,
            &run.sizes,
            &run.vt,
            c,
            run.faults.smallest_member,
            run.footprint,
        ) else {
            break;
        };
        out.push(t);
        c = t;
    }
    out
}

/// What the passes of a run carry from one to the next.
struct State {
    /// The figures of the last kept state.
    base: Judged,
    /// The hold floor of the whole run: the violators at its start. A kept part never replaces
    /// it, so an endpoint cannot fall by one ripple in each part.
    hold0: Vec<(usize, f64)>,
    /// The cell area in um^2.
    area: f64,
    /// The master each resized cell had at the start.
    first: BTreeMap<InstId, LibCellId>,
    /// The steps that are settled, (cell, the master it keeps): refused by a design rule,
    /// refused alone by the slack of an endpoint, or judged worse alone by the timer after
    /// their commit. A settled step is not tried again until a cell next to its cell changes,
    /// so a pass works on what the pass before it may have changed, not on every candidate.
    settled: BTreeSet<(InstId, LibCellId)>,
    /// The sizes a cell asks for in the next pass, from the room its step that the last pass
    /// kept left ([`sizes_for`]), at most [`MAX_JUMP`]. A cell that is not here asks for one.
    /// At most one entry for each step the last pass kept.
    jump: BTreeMap<InstId, u8>,
    /// Whether the last pass took a part back: the first part of the next one is then judged
    /// by a cone before its commit.
    suspect: bool,
    /// The single steps left out of the later passes.
    left_out: u64,
    /// The number of the pass, from 1.
    pass_no: u32,
    /// The row of the pass.
    row: RecoverPass,
}

/// Rules 1 to 3 of a pass: the step of each candidate that is not settled, in the order of the
/// run, the design-rule trials in parallel and the fit rule. Returns the accepted steps and
/// counts the refused ones in the row of the pass.
fn pick_steps(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    libs: &LibSet,
    snap: &Snapshot,
    cands: &[InstId],
    st: &mut State,
) -> Result<Vec<Step>, Diagnostic> {
    let d = &snap.design;
    let at = DesignPlacement::of(cx.db.id(), snap);
    // The offer of each candidate that is not settled; a cell at the least area has none.
    let offers: Vec<Offer> = cands
        .iter()
        .filter_map(|&i| {
            let MasterRef::LibCell(cur) = *d.insts.master.get(i.raw()) else {
                return None;
            };
            if st.settled.contains(&(i, cur)) {
                return None;
            }
            let most = if run.faults.one_size {
                1
            } else {
                st.jump.get(&i).copied().unwrap_or(1)
            };
            let below = sizes_below(libs, run, cur, most);
            (!below.is_empty()).then_some((i, cur, below))
        })
        .collect();
    st.row.candidates = offers.len() as u64;
    // Rule 2: the design rules of the nets around each step, in parallel: how many of the
    // members of an offer, the nearest first, the rules allow.
    let allowed: Vec<usize> = {
        let _p = cx.env.live.phase("rules");
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        let timer = view.timer();
        let guard = timer.drc_ready(Scenario(0))?;
        let drc = guard.ready();
        let ix = drc.drc_index();
        let calc = drc.stage()?;
        let rc = RuleCx {
            drc,
            ix: &ix,
            calc: &calc,
            snap,
            libs,
            at: &at,
            fallback: run.rules.fanout_fallback,
        };
        let unchecked = run.faults.rules_unchecked;
        try_map(&offers, |_, (i, _, below)| {
            if unchecked {
                return Ok(below.len());
            }
            for (k, &to) in below.iter().enumerate() {
                if !rules_hold(&rc, *i, to)? {
                    return Ok(k);
                }
            }
            Ok(below.len())
        })?
    };
    let mut steps: Vec<Offer> = Vec::with_capacity(offers.len());
    for ((i, cur, mut below), n) in offers.into_iter().zip(allowed) {
        if n == 0 {
            st.row.refused_rules += 1;
            // The trial reads the nets on the pins of the cell and the slew at its input
            // pins. It is tried again when a cell on one of those nets changes; a slew that
            // a cell further up changes does not bring it back, which can only leave a step
            // out, never take one the rules refuse.
            if !run.faults.retry_rules {
                st.settled.insert((i, cur));
            }
            continue;
        }
        below.truncate(n);
        steps.push((i, cur, below));
    }
    judge_steps(cx, run, &at, &steps, st)
}

/// Rule 3 of a pass: the fit rule for each offer of `steps`, in their order, with one budget
/// for the pass. Returns the accepted steps and counts and settles the refused ones.
///
/// Serial: a cone is written into the one timer and put back, and the budget makes the answer
/// of a step depend on the steps accepted before it. A cone that an endpoint refuses ends at
/// that endpoint, so a refusal costs the cone up to it.
fn judge_steps(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    at: &DesignPlacement<'_>,
    steps: &[Offer],
    st: &mut State,
) -> Result<Vec<Step>, Diagnostic> {
    // Rule 3: the slack of the endpoints of each cone, one step at a time.
    let mut picks: Vec<Step> = Vec::new();
    {
        let _p = cx.env.live.phase("judge");
        let (view, _) = run.timing.placed(cx.db, at, run.rules, &cx.env.job)?;
        let (timer, wires) = view.timer_and_wires();
        let mut on = FitTimer {
            timer,
            scenarios: &[Scenario(0)],
            place: at,
            wires,
            floor_ps: run.margin_ps,
        };
        let mut budget = SlackBudget::default();
        for (i, cur, below) in steps {
            cx.env.job.check()?;
            if run.faults.budget_reset {
                budget = SlackBudget::default();
            }
            // The step of all the sizes asked for, then the step of one size.
            let tries = [below.len(), 1];
            let tries = if below.len() > 1 {
                &tries[..]
            } else {
                &tries[..1]
            };
            let mut fit = Fit::Fits;
            let mut taken: Option<Step> = None;
            for &sizes in tries {
                let to = below[sizes - 1];
                let room = if run.faults.slack_unchecked {
                    0.0
                } else {
                    let _p = cx.env.live.phase("cone");
                    let (f, room) =
                        downsize_set_room_on(&mut on, &[(*i, to)], &mut budget, &cx.env.job)?;
                    fit = f;
                    room
                };
                if fit == Fit::Fits {
                    taken = Some(Step {
                        inst: *i,
                        from: *cur,
                        to,
                        sizes: u8::try_from(sizes).unwrap_or(u8::MAX),
                        ask: sizes_for(room),
                    });
                    break;
                }
            }
            if let Some(s) = taken {
                picks.push(s);
                continue;
            }
            st.row.refused_slack += 1;
            // A step that does not fit alone (with none of the losses of this pass
            // counted) is settled: it is not judged again until a cell next to it
            // changes. One refused for the steps before it is judged again in the next
            // pass, on the timer those steps leave.
            if fit == Fit::Alone && !run.faults.judge_settled {
                st.settled.insert((*i, *cur));
            }
        }
    }
    Ok(picks)
}

/// The sizes a cell asks for in the pass after one that kept its step, from the room the step
/// left ([`crate::remap::downsize_set_room_on`]): one more size for each two times its loss
/// would fit again at every endpoint it cost, at most [`MAX_JUMP`]. The next size of a family
/// costs more than the one before it, so a loss that fits once more is not taken as room for
/// a second size. A step that left less room asks for one size.
fn sizes_for(room: f64) -> u8 {
    let pairs = room / 2.0;
    if pairs.is_nan() || pairs < 1.0 {
        return 1;
    }
    if pairs >= f64::from(MAX_JUMP) {
        return MAX_JUMP;
    }
    // `pairs` is in 1..MAX_JUMP here.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a value in 1..MAX_JUMP"
    )]
    let more = pairs.floor() as u8;
    (1 + more).min(MAX_JUMP)
}

/// What one cone says of the part `part` before any commit: why the setup figures of the timer
/// would be worse than `base` with it, or `None` when they would not be or the cone cannot say
/// (a cone cut at its limit, a move the timer cannot judge). The figures are those of
/// [`Run::judge`], moved by the endpoints the cone reached: the worst slack of those endpoints,
/// the change of the total below the margin and of the count below it. Work: the cone of the
/// part and the endpoints it reached, not the design.
fn foreseen_worse(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    part: &[Step],
    base: &Judged,
) -> Result<Option<String>, Diagnostic> {
    let snap = cx.db.snapshot();
    let at = DesignPlacement::of(cx.db.id(), &snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let (timer, wires) = view.timer_and_wires();
    let moves: Vec<(InstId, LibCellId)> = part.iter().map(|s| (s.inst, s.to)).collect();
    // The worst slack of each endpoint the cone reached, before and after. An endpoint that
    // falls below what the worst slack is held to decides the part, and the cone ends there.
    let mut olds: Vec<(f64, f64)> = Vec::new();
    // In the fixed point of the figures, as the keep rule compares them.
    let held_to = base.f.wns_fixed.map(|w| w.min(run.margin_fixed));
    let below_held =
        move |new: f64| held_to.is_some_and(|h| TNS_SCALE.to_fixed(new).is_some_and(|n| n < h));
    let mut stop = |_: VertexId, old: [f64; 2], [dr, df]: [f64; 2]| {
        if !old[0].is_finite() && !old[1].is_finite() {
            return false;
        }
        let new = (old[0] + dr).min(old[1] + df);
        olds.push((old[0].min(old[1]), new));
        below_held(new)
    };
    let evaluated = timer.evaluate_resizes(
        &moves,
        Scenario(0),
        CONE_LIMIT,
        (&at, wires),
        &cx.env.job,
        Some(&mut stop),
    );
    let delta = match evaluated {
        Ok(d) => d,
        Err(e) if UNJUDGEABLE.contains(&e.code().as_str()) => return Ok(None),
        Err(e) => return Err(e),
    };
    // A cone the stop ended has the endpoint that decides as its last one; one cut at its
    // limit cannot say.
    if let Some(&(_, new)) = olds.last().filter(|&&(_, new)| below_held(new)) {
        return Ok(Some(format!(
            "the setup figures are worse (an endpoint falls to {new:.3} ps, below the worst slack of {} ps)",
            show_ps(base.f.wns_ps)
        )));
    }
    if delta.truncated {
        return Ok(None);
    }
    Ok(moved_figures(&base.f, &olds, run.margin_ps).and_then(|f| {
        let now = Judged {
            f,
            rules: BTreeSet::new(),
            hold: Vec::new(),
            below: Vec::new(),
        };
        let before = Judged {
            f: base.f,
            rules: BTreeSet::new(),
            hold: Vec::new(),
            below: Vec::new(),
        };
        worse_by(&now, &before, run.margin_fixed, 0)
    }))
}

/// The figures `base` after the endpoints of `moved` (the worst setup slack of each before and
/// after, in ps) changed: the total below `margin_ps` and the count below it move by the
/// endpoints, and the worst slack is the smaller of the base and the worst of the moved ones,
/// which is the worst slack whenever that is worse than the base (the keep rule asks no more).
/// `None` when a slack does not fit the fixed point.
fn moved_figures(base: &Figures, moved: &[(f64, f64)], margin_ps: f64) -> Option<Figures> {
    let below = |s: f64| -> Option<i64> {
        if s.is_finite() && s < margin_ps {
            TNS_SCALE.to_fixed(s - margin_ps)
        } else {
            Some(0)
        }
    };
    let mut f = *base;
    let mut count = i64::try_from(base.violators).ok()?;
    for &(old, new) in moved {
        f.tns_fixed = f
            .tns_fixed
            .checked_add(below(new)?.checked_sub(below(old)?)?)?;
        count += i64::from(new < margin_ps) - i64::from(old < margin_ps);
        if new.is_finite() {
            let fixed = TNS_SCALE.to_fixed(new)?;
            if f.wns_fixed.is_none_or(|w| fixed < w) {
                f.wns_fixed = Some(fixed);
                f.wns_ps = Some(new);
            }
        }
    }
    f.violators = u64::try_from(count).ok()?;
    Some(f)
}

/// Rule 4 of a pass, for its accepted steps `picks`. Returns the cells whose step was kept.
///
/// A part below the first one of a pass, and the first one after a pass that took a part back,
/// is judged by one cone before its commit ([`foreseen_worse`]): a part the cone finds worse
/// costs that cone, with no transaction, no sync and no undo, and only a part the cone lets
/// through is committed and judged by the timer, which also reads the design rules and the
/// hold endpoints. A part that the timer finds worse names its suspects ([`suspects`]) and the
/// search ([`crate::recover_search`]) tries the rest first and then the suspects.
fn keep_parts(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    hs: Option<&mut HierState>,
    libs: &LibSet,
    st: &mut State,
    picks: Vec<Step>,
) -> Result<Vec<InstId>, Diagnostic> {
    let pass_no = st.pass_no;
    let all = picks.len();
    let foresee = st.suspect;
    let retry = !run.faults.no_retry;
    let mut tries = Tries {
        cx,
        an,
        run,
        hs,
        libs,
        st,
        changed: Vec::new(),
        jump: BTreeMap::new(),
        largest: None,
        left: 0,
    };
    let searched = crate::recover_search::search(picks, foresee, retry, &mut tries)?;
    let Tries {
        cx,
        st,
        changed,
        jump,
        largest,
        left,
        ..
    } = tries;
    st.row.by_evidence += searched.by_evidence;
    st.suspect = largest.is_some();
    st.jump = jump;
    if let Some((n, why)) = largest {
        st.left_out += left;
        cx.env.emit(Diagnostic::new(
            RECOVERY_PART_UNDONE,
            format!(
                "pass {pass_no} of the area recovery: {} parts of its {all} cells were worse on the timer and were taken back, the largest of {n} cells since {why}; {} of the cells were kept in smaller parts and {left} are left out of the later passes; the pass made {} commits and {} cones before a commit, and {} parts were split by the endpoints, nets or hold endpoints that got worse, not in halves",
                st.row.undone_parts,
                changed.len(),
                st.row.commits,
                st.row.cones,
                st.row.by_evidence
            ),
        ));
    }
    Ok(changed)
}

/// The tries of the parts of one pass: what [`crate::recover_search::search`] calls.
struct Tries<'a, 'b, 'c> {
    cx: &'a mut Cx<'b>,
    an: &'a mut Analyses,
    run: &'a mut Run<'c>,
    hs: Option<&'a mut HierState>,
    libs: &'a LibSet,
    st: &'a mut State,
    /// The cells whose step was kept.
    changed: Vec<InstId>,
    /// The sizes the cells of the kept steps ask for in the next pass.
    jump: BTreeMap<InstId, u8>,
    /// The largest part that was taken back, with why.
    largest: Option<(usize, String)>,
    /// The single steps left out.
    left: u64,
}

impl crate::recover_search::Try<Step> for Tries<'_, '_, '_> {
    fn judge(
        &mut self,
        part: &[Step],
        foresee: bool,
    ) -> Result<crate::recover_search::Verdict, Diagnostic> {
        use crate::recover_search::Verdict;
        let area_of = |c: LibCellId| self.libs.master(c).area_um2.unwrap_or(0.0);
        self.cx.env.job.check()?;
        let foreseen = if foresee && !self.run.faults.keep_worse {
            let _p = self.cx.env.live.phase("foresee");
            self.st.row.cones += 1;
            foreseen_worse(self.cx, self.run, part, &self.st.base)?
        } else {
            None
        };
        let (why, suspects) = if let Some(why) = foreseen {
            (why, None)
        } else {
            self.st.row.commits += 1;
            match commit_part(
                self.cx,
                self.an,
                self.run,
                self.hs.as_deref_mut(),
                self.libs,
                self.st,
                part,
            )? {
                Tried::Worse(why, suspects) => (why, suspects),
                Tried::Kept(now) => {
                    let st = &mut *self.st;
                    st.area -= part
                        .iter()
                        .map(|s| area_of(s.from) - area_of(s.to))
                        .sum::<f64>();
                    for s in part {
                        st.first.entry(s.inst).or_insert(s.from);
                        if s.ask > 1 {
                            self.jump.insert(s.inst, s.ask);
                        }
                    }
                    st.row.kept += part.iter().map(|s| u64::from(s.sizes)).sum::<u64>();
                    self.changed.extend(part.iter().map(|s| s.inst));
                    st.base = now;
                    return Ok(Verdict::Kept);
                }
            }
        };
        self.st.row.undone_parts += 1;
        if self.largest.as_ref().is_none_or(|(n, _)| part.len() > *n) {
            self.largest = Some((part.len(), why));
        }
        Ok(Verdict::Worse { suspects })
    }

    fn again(&mut self, s: &Step) -> Option<Step> {
        // A step of several sizes that is worse alone is tried again as a step of one.
        if s.sizes <= 1 {
            return None;
        }
        let to = sizes_below(self.libs, self.run, s.from, 1)
            .first()
            .copied()?;
        Some(Step {
            to,
            sizes: 1,
            ask: 1,
            ..*s
        })
    }

    fn left_out(&mut self, part: &[Step]) {
        for s in part {
            self.st.settled.insert((s.inst, s.from));
        }
        self.left += part.len() as u64;
    }
}

/// What the commit of a part gave ([`commit_part`]).
enum Tried {
    /// The keep rule holds: the part stays, with the figures of the timer after it.
    Kept(Judged),
    /// The part was worse and is taken back; why, and the indices of the steps of the part
    /// the evidence of the timer names ([`suspects`]).
    Worse(String, Option<Vec<usize>>),
}

/// The most endpoints that lost slack whose worst path names suspects.
const LOSERS: usize = 4096;

/// The steps of `part` that can have made the state the timer holds (the part committed) worse
/// than `st.base`, by what made it worse:
/// - the setup endpoints below the margin that are lower than at the base: the cells on the
///   worst path of each (the `LOSERS` that lost most) and the cells next to them, because a
///   path is slower by its cells and by the load a cell next to it puts on its nets;
/// - the pins of the design-rule violations that are new: their cell and the cells two nets
///   away, because a slower edge goes on through one cell;
/// - the hold endpoints that are harmed: the cells on their worst early path and next to it.
///
/// `None` when nothing is named, or every step of the part is named (no evidence). The timer
/// is the one of the commit: this runs before the undo. Work: the worst paths of at most
/// `LOSERS` endpoints and the cells on their nets, in parallel for the paths.
fn suspects(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    st: &State,
    insts: &[InstId],
    now: &Judged,
    before: &Judged,
) -> Result<Option<Vec<usize>>, Diagnostic> {
    let near = near_cells(cx, run, &st.base.below, &st.hold0, now, before)?;
    let named: Vec<usize> = insts
        .iter()
        .enumerate()
        .filter(|(_, i)| near.contains(i))
        .map(|(k, _)| k)
        .collect();
    Ok((!named.is_empty() && named.len() < insts.len()).then_some(named))
}

/// The cells next to what made the state the timer holds worse than the last kept state
/// (`base`: its setup endpoints below the margin, [`Judged::below`], and the hold floor of the
/// run): the cells on the worst paths of the setup endpoints that lost slack and of the harmed
/// hold endpoints with the cells next to them, and the cells of the pins of the design-rule
/// violations of `now` that `before` does not have with the cells two nets away. The rule of
/// [`suspects`]; the buffer recovery names its buffers by the cells that stood next to them.
/// Work: the worst paths of at most `LOSERS` endpoints and the cells on their nets.
pub(crate) fn near_cells(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    base_below: &[(u32, usize, f64)],
    hold0: &[(usize, f64)],
    now: &Judged,
    before: &Judged,
) -> Result<BTreeSet<InstId>, Diagnostic> {
    let _p = cx.env.live.phase("suspects");
    let snap = cx.db.snapshot();
    let at = DesignPlacement::of(cx.db.id(), &snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer = view.timer();
    // The endpoints that lost against the base, the most first.
    let mut lost: Vec<(usize, f64)> = Vec::new();
    for &(key, ei, s) in &now.below {
        let was = base_below
            .binary_search_by_key(&key, |&(k, _, _)| k)
            .map_or(run.margin_ps, |k| base_below[k].2.min(run.margin_ps));
        if s < was - 1e-6 {
            lost.push((ei, was - s));
        }
    }
    lost.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    lost.truncate(LOSERS);
    // The harmed hold endpoints (by the keep rule of the hold guard).
    let mut harmed: Vec<usize> = Vec::new();
    let guard = timer.timing_ready(Scenario(0))?;
    let tr = guard.ready();
    let t = tr.timer();
    for (ei, s) in tr.violating_endpoints(El::Early) {
        let key = t
            .vertex_key(t.endpoints()[ei].vertex)
            .map_or(usize::MAX - ei, |k| k as usize);
        let floor = hold0
            .binary_search_by_key(&key, |&(j, _)| j)
            .map_or(0.0, |k| hold0[k].1.min(0.0));
        if s + run.ripple_ps < floor {
            harmed.push(ei);
        }
    }
    harmed.truncate(LOSERS);
    let cells_of_paths = |eis: &[usize], el: El| -> Result<BTreeSet<InstId>, Diagnostic> {
        let paths = tr.worst_paths(eis, el)?;
        let d = &snap.design;
        let mut cells: BTreeSet<InstId> = BTreeSet::new();
        for p in paths.iter().flatten() {
            for v in crate::engine::read::pins(p) {
                if let Some(q) = t.vertex_pin(v) {
                    cells.insert(*d.pins.inst.get(q.raw()));
                }
            }
        }
        Ok(cells)
    };
    let mut near: BTreeSet<InstId> = BTreeSet::new();
    let eis: Vec<usize> = lost.iter().map(|l| l.0).collect();
    let setup = cells_of_paths(&eis, El::Late)?;
    let hold = cells_of_paths(&harmed, El::Early)?;
    for cells in [setup, hold] {
        let on_path: Vec<InstId> = cells.iter().copied().collect();
        near.extend(cells_around(t, &snap, &on_path));
        near.extend(cells);
    }
    // The pins of the new violations.
    let mut rule_cells: BTreeSet<InstId> = BTreeSet::new();
    for k in now.rules.difference(&before.rules) {
        if k.0 < 0x8000_0000 {
            let q = craft_core::id::PinId::new(k.0);
            rule_cells.insert(*snap.design.pins.inst.get(q.raw()));
        }
    }
    if !rule_cells.is_empty() {
        let one: Vec<InstId> = rule_cells.iter().copied().collect();
        let mut two = cells_around(t, &snap, &one);
        two.extend(one);
        let ring: Vec<InstId> = two.iter().copied().collect();
        near.extend(cells_around(t, &snap, &ring));
        near.extend(two);
    }
    Ok(near)
}

/// One try of a part: its resizes in one transaction, one timer sync and the keep rule against
/// the state the last kept part left (the figures of `st`, the design rules on the nets around
/// the cells by their key, the hold floor of the start of the run). A part that is worse is
/// taken back through its mark.
fn commit_part(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    mut hs: Option<&mut HierState>,
    libs: &LibSet,
    st: &State,
    part: &[Step],
) -> Result<Tried, Diagnostic> {
    // The design of this try: going back to a mark is a new epoch of the old design.
    let snap = cx.db.snapshot();
    let at = DesignPlacement::of(cx.db.id(), &snap);
    let insts: Vec<InstId> = part.iter().map(|p| p.inst).collect();
    let around = cx.env.live.phase("around");
    let nets = {
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        nets_around(view.timer(), &snap, libs, &insts)
    };
    // The state before the try is the one the last kept part left: only its rules on these
    // nets are read.
    let before = Judged {
        f: st.base.f,
        rules: run.rules_on(cx, &nets)?,
        hold: Vec::new(),
        below: Vec::new(),
    };
    drop(around);
    let mark = an.mark(cx.db, &mut []);
    {
        let _p = cx.env.live.phase("edit");
        commit(cx, hs.as_deref_mut(), &snap, libs, part, run)?;
    }
    let now = {
        let _p = cx.env.live.phase("sync");
        run.judge(cx, &nets)?
    };
    let floor = if run.faults.hold_floor_moves {
        &st.base.hold
    } else {
        &st.hold0
    };
    let harmed = if run.faults.hold_unchecked {
        0
    } else {
        hold_harm(floor, &now.hold, run.ripple_ps).endpoints
    };
    let worse = worse_by_with(
        &now,
        &before,
        run.margin_fixed,
        harmed,
        run.faults.rules_by_count,
    );
    let Some(why) = worse.filter(|_| !run.faults.keep_worse) else {
        an.release(cx.db, mark, &mut [])?;
        return Ok(Tried::Kept(now));
    };
    let named = if run.faults.keep_worse || run.faults.no_evidence {
        None
    } else {
        suspects(cx, run, st, &insts, &now, &before)?
    };
    let _p = cx.env.live.phase("undo");
    an.back_to(cx.db, mark, &mut []).map_err(|e| {
        Diagnostic::new(
            RECOVERY_UNDO_FAILED,
            format!(
                "a part of a pass of the area recovery could not be taken back: {}",
                e.message
            ),
        )
    })?;
    if let Some(h) = hs {
        h.reset();
    }
    Ok(Tried::Worse(why, named))
}

/// The summary of a run (`OPT0174`).
fn emit_summary(cx: &mut Cx<'_>, out: &RecoverOut) {
    let (rr, rs): (u64, u64) = out.passes.iter().fold((0, 0), |a, p| {
        (a.0 + p.refused_rules, a.1 + p.refused_slack)
    });
    cx.env.emit(Diagnostic::new(
        RECOVERY_SUMMARY,
        format!(
            "the area recovery took {} cells down by {} size steps in {} passes: cell area {:.3} um2 after {:.3} um2, worst setup slack {} ps after {} ps; of {} cells above the least area of their family the guards held {} (fixed {}, hold repair {}, clock network {}, dont_touch {}); steps refused: {} by a design rule, {} by the slack of an endpoint, {} by the timer after their commit; it ended {}",
            out.cells,
            out.steps,
            out.passes.len(),
            out.end.area_um2,
            out.start.area_um2,
            show_ps(out.end.wns_ps),
            show_ps(out.start.wns_ps),
            out.candidates,
            out.held.fixed + out.held.hold + out.held.clock + out.held.dont_touch,
            out.held.fixed,
            out.held.hold,
            out.held.clock,
            out.held.dont_touch,
            rr,
            rs,
            out.left_out,
            match out.stop {
                Stop::NoStep => "when a pass took no cell",
                Stop::PassLimit => "at the pass limit",
                Stop::Untimed => "with no timed endpoint",
            }
        ),
    ));
}

fn passes(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    mut hs: Option<&mut HierState>,
    snap0: &Snapshot,
    libs: &LibSet,
) -> Result<RecoverOut, Diagnostic> {
    let mut out = RecoverOut::default();
    let mut blocked = Blocked::default();
    let area0 = crate::area::design_area(snap0)?;
    let base = run.judge(cx, &[])?;
    // The hold floor of the whole run: the violators at its start. A kept part never replaces
    // it, so an endpoint cannot fall by one ripple in each part.
    let hold0 = base.hold.clone();
    out.start = figures(&base.f, area0);
    out.end = out.start;
    if base.f.wns_fixed.is_none() {
        out.stop = Stop::Untimed;
        cx.env.emit(Diagnostic::new(
            RECOVERY_UNTIMED,
            "the design has no timed setup endpoint, so there is no required time to recover area under; nothing was changed",
        ));
        return Ok(out);
    }
    let mut cands = candidates(cx, run, snap0, libs, &mut out, &mut blocked)?;
    {
        let _p = cx.env.live.phase("order");
        cands = ordered(snap0, run, &cands);
    }
    for n in blocked.diagnostics("recover_area", &snap0.design, &snap0.design) {
        cx.env.emit(n);
    }
    let mut st = State {
        base,
        hold0,
        area: area0,
        first: BTreeMap::new(),
        settled: BTreeSet::new(),
        jump: BTreeMap::new(),
        suspect: false,
        left_out: 0,
        pass_no: 0,
        row: RecoverPass::default(),
    };
    loop {
        if st.pass_no >= run.max_passes && !run.faults.no_pass_limit {
            out.stop = Stop::PassLimit;
            cx.env.emit(Diagnostic::new(
                RECOVERY_PASS_LIMIT,
                format!(
                    "the area recovery stopped at `opt.recovery.max_passes` = {} passes and the last pass still took {} size steps; a higher limit may take more",
                    run.max_passes,
                    out.passes.last().map_or(0, |p| p.kept)
                ),
            ));
            break;
        }
        cx.env.job.check()?;
        st.pass_no += 1;
        let snap = cx.db.snapshot();
        st.row = RecoverPass::default();
        let picks = pick_steps(cx, run, libs, &snap, &cands, &mut st)?;
        st.row.accepted = picks.len() as u64;
        if picks.is_empty() {
            st.row.after = figures(&st.base.f, st.area);
            out.passes.push(st.row);
            out.stop = Stop::NoStep;
            break;
        }
        let changed = keep_parts(cx, an, run, hs.as_deref_mut(), libs, &mut st, picks)?;
        // The cells next to a cell that changed are judged again in the next pass.
        if !st.settled.is_empty() && !changed.is_empty() {
            let snap = cx.db.snapshot();
            let at = DesignPlacement::of(cx.db.id(), &snap);
            let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
            let near = cells_around(view.timer(), &snap, &changed);
            st.settled.retain(|(i, _)| !near.contains(i));
        }
        out.steps += st.row.kept;
        st.row.after = figures(&st.base.f, st.area);
        out.passes.push(st.row);
        // A cell at the least area of its family is no candidate of the next pass.
        let snap = cx.db.snapshot();
        cands.retain(|&i| {
            matches!(*snap.design.insts.master.get(i.raw()), MasterRef::LibCell(c)
                if next_smaller_with(libs, &run.sizes, &run.vt, c, run.faults.smallest_member, run.footprint).is_some())
        });
    }
    let snap = cx.db.snapshot();
    out.cells = st.first
        .iter()
        .filter(|&(&i, &c)| !matches!(*snap.design.insts.master.get(i.raw()), MasterRef::LibCell(n) if n == c))
        .count() as u64;
    out.end = figures(&st.base.f, st.area);
    out.left_out = st.left_out;
    emit_summary(cx, &out);
    metrics(cx, &out);
    Ok(out)
}

/// The edit of a part: its resizes in one transaction, in instance order, after the
/// independent check with `run.self_check` on.
fn commit(
    cx: &mut Cx<'_>,
    hs: Option<&mut HierState>,
    snap: &Snapshot,
    libs: &LibSet,
    part: &[Step],
    run: &Run<'_>,
) -> Result<(), Diagnostic> {
    let resizes: Vec<ResizePlan> = part
        .iter()
        .map(|s| ResizePlan {
            inst: s.inst,
            from: s.from,
            to: s.to,
        })
        .collect();
    commit_resizes(cx, hs, snap, libs, resizes, run.check, "recover_area")
}

/// Resizes in one transaction, in instance order, after the independent check with `check` on;
/// `label` names the commit. The area recovery and the setup sizing share it.
pub(crate) fn commit_resizes(
    cx: &mut Cx<'_>,
    hs: Option<&mut HierState>,
    snap: &Snapshot,
    libs: &LibSet,
    resizes: Vec<ResizePlan>,
    check: bool,
    label: &'static str,
) -> Result<(), Diagnostic> {
    commit_edits(cx, hs, snap, libs, (Vec::new(), resizes), check, label)
}

/// [`commit_resizes`] with buffer plans in the same transaction: the plans in net order, each
/// new buffer marked as inserted by a repair step and committed `Placed` at the place of its
/// plan (not on a site), then the resizes. The band sizing splits nets with it.
pub(crate) fn commit_edits(
    cx: &mut Cx<'_>,
    hs: Option<&mut HierState>,
    snap: &Snapshot,
    libs: &LibSet,
    (mut plans, mut resizes): (Vec<crate::BufferPlan>, Vec<ResizePlan>),
    check: bool,
    label: &'static str,
) -> Result<(), Diagnostic> {
    let design = &snap.design;
    plans.sort_by_key(|p| p.net);
    resizes.sort_by_key(|r| r.inst);
    // A resize adds no instance and no net: no name is read, so nothing is scanned for it.
    let mut names = if plans.is_empty() {
        Names::none()
    } else {
        let modules: Vec<craft_core::id::ModuleId> =
            plans.iter().flat_map(|p| p.nets.iter().copied()).collect();
        Names::scan(design, &modules)
    };
    let mut txn = cx.db.begin();
    let r = crate::apply(
        &mut txn,
        libs,
        &mut names,
        &plans,
        &resizes,
        InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .and_then(|made| {
        for &(inst, at) in &made.buffers {
            txn.place(inst, at, craft_core::geom::Orient::N, PlaceStatus::Placed)?;
        }
        Ok(())
    });
    if let Err(e) = r {
        drop(txn);
        return Err(e);
    }
    if let (true, Some(hs)) = (check, hs) {
        let hier = hs.get(snap.epoch, design, libs)?;
        if let Err(e) = crate::verify(&hier, &txn) {
            drop(txn);
            return Err(e);
        }
        let delta = crate::HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit(label);
        hs.commit = Some((snap.epoch, change.epoch, delta));
        hs.keep(hier, snap.epoch);
        for n in change.notes {
            cx.env.emit(n);
        }
        return Ok(());
    }
    let change = txn.commit(label);
    for n in change.notes {
        cx.env.emit(n);
    }
    Ok(())
}

/// The metrics `opt.recovery.*` of a run.
fn metrics(cx: &mut Cx<'_>, out: &RecoverOut) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    let n = |v: u64| v as f64;
    let ev = &mut cx.env.events;
    ev.metric(None, "opt.recovery.candidates", n(out.candidates));
    ev.metric(None, "opt.recovery.cells", n(out.cells));
    ev.metric(None, "opt.recovery.steps", n(out.steps));
    ev.metric(None, "opt.recovery.passes", n(out.passes.len() as u64));
    ev.metric(None, "opt.recovery.left_out", n(out.left_out));
    ev.metric(
        None,
        "opt.recovery.area_delta_um2",
        out.end.area_um2 - out.start.area_um2,
    );
    for (k, p) in out.passes.iter().enumerate() {
        let r = Some(u32::try_from(k + 1).unwrap_or(u32::MAX));
        ev.metric(r, "opt.recovery.pass.candidates", n(p.candidates));
        ev.metric(r, "opt.recovery.pass.refused_rules", n(p.refused_rules));
        ev.metric(r, "opt.recovery.pass.refused_slack", n(p.refused_slack));
        ev.metric(r, "opt.recovery.pass.kept", n(p.kept));
        ev.metric(r, "opt.recovery.pass.undone_parts", n(p.undone_parts));
        ev.metric(r, "opt.recovery.pass.by_evidence", n(p.by_evidence));
        ev.metric(r, "opt.recovery.pass.commits", n(p.commits));
        ev.metric(r, "opt.recovery.pass.cones", n(p.cones));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(cell: u32, class: u32, family: Option<&'static str>) -> Member<'static> {
        Member {
            cell: LibCellId::new(cell),
            class,
            family,
        }
    }

    #[test]
    fn a_step_stays_in_the_vt_class_of_the_cell() {
        // The nearest smaller member is of another class: the step is the next one of the
        // class of the cell, and a cell with none of its class has no step.
        let own = member(9, 1, None);
        let smaller = [member(8, 2, None), member(7, 1, None), member(6, 1, None)];
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), false),
            Some(LibCellId::new(7))
        );
        let other = [member(8, 2, None), member(7, 0, None)];
        assert_eq!(step_of(&own, false, other.into_iter(), false), None);
    }

    #[test]
    fn a_repeater_stays_in_its_footprint_and_a_gate_does_not_read_it() {
        let own = member(9, 0, Some("buf"));
        let smaller = [
            member(8, 0, Some("clkbuf")),
            member(7, 0, Some("buf")),
            member(6, 0, None),
        ];
        assert_eq!(
            step_of(&own, true, smaller.into_iter(), false),
            Some(LibCellId::new(7))
        );
        // A gate that is no repeater takes the nearest member whatever the footprints say.
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), false),
            Some(LibCellId::new(8))
        );
        // A repeater with no footprint has no family to stay in.
        let bare = member(9, 0, None);
        assert_eq!(
            step_of(&bare, true, smaller.into_iter(), false),
            Some(LibCellId::new(8))
        );
    }

    #[test]
    fn a_cell_asks_for_one_more_size_for_each_two_losses_that_fit_again() {
        for (room, sizes) in [
            (0.0, 1),
            (1.0, 1),
            (1.99, 1),
            (2.0, 2),
            (3.9, 2),
            (4.0, 3),
            (6.0, 4),
            (1.0e9, 4),
            (f64::INFINITY, 4),
            (f64::NAN, 1),
            (-1.0, 1),
        ] {
            assert_eq!(sizes_for(room), sizes, "room {room}");
        }
    }

    #[test]
    fn a_step_is_the_nearest_member_not_the_smallest() {
        let own = member(9, 0, None);
        let smaller = [member(8, 0, None), member(7, 0, None)];
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), false),
            Some(LibCellId::new(8))
        );
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), true),
            Some(LibCellId::new(7))
        );
        assert_eq!(step_of(&own, false, std::iter::empty(), false), None);
    }

    /// The key of a transition violation at the pin `v`.
    fn rule(v: u32) -> RuleKey {
        (v, DrcClass::Transition, Some(Rf::Rise))
    }

    fn judged(wns: Option<i64>, tns: i64, violators: u64, rules: u32) -> Judged {
        Judged {
            f: Figures {
                wns_fixed: wns,
                tns_fixed: tns,
                wns_ps: None,
                tns_ps: 0.0,
                tns_boundary_ps: 0.0,
                violators,
            },
            rules: (0..rules).map(rule).collect(),
            hold: Vec::new(),
            below: Vec::new(),
        }
    }

    #[test]
    fn a_new_violation_is_not_hidden_by_one_the_part_cleared() {
        let base = judged(Some(500), 0, 0, 2);
        // The part cleared the violation 0 and made the violation 7: two before, two after.
        let mut now = judged(Some(500), 0, 0, 2);
        now.rules = [rule(1), rule(7)].into_iter().collect();
        let w = worse_by(&now, &base, 100, 0).unwrap();
        assert!(
            w.contains("1 design rules that held before (2 violations after 2)"),
            "{w}"
        );
        // The same pin on its other edge, or in another class, is another violation.
        now.rules = [rule(0), (1, DrcClass::Transition, Some(Rf::Fall))]
            .into_iter()
            .collect();
        assert!(worse_by(&now, &base, 100, 0).is_some());
        now.rules = [rule(0), (1, DrcClass::Capacitance, None)]
            .into_iter()
            .collect();
        assert!(worse_by(&now, &base, 100, 0).is_some());
    }

    #[test]
    fn the_hold_floor_of_the_start_allows_the_ripple_once() {
        // An endpoint with hold slack at the start is not in the floor list: its floor is 0.
        let start = hold_base(&[]);
        let (one, two) = ([(7_usize, -0.4)], [(7_usize, -0.8)]);
        assert_eq!(hold_harm(&start, &one, 0.5).endpoints, 0);
        assert_eq!(hold_harm(&start, &two, 0.5).endpoints, 1);
        // Against the state the first part left, the second fall would pass: the floor of a
        // run is that of its start.
        assert_eq!(hold_harm(&hold_base(&one), &two, 0.5).endpoints, 0);
    }

    /// The figures of a part read from its cone are those the timer gives after its commit, as
    /// far as the keep rule reads them.
    #[test]
    fn the_figures_of_a_cone_move_by_the_endpoints_it_reached() {
        let fixed = |ps: f64| TNS_SCALE.to_fixed(ps).unwrap();
        // Two endpoints below the margin of 10 ps (at -5 and at 4), the worst at -5.
        let base = Figures {
            wns_fixed: Some(fixed(-5.0)),
            tns_fixed: fixed(-15.0) + fixed(-6.0),
            wns_ps: Some(-5.0),
            tns_ps: -5.0,
            tns_boundary_ps: 0.0,
            violators: 2,
        };
        // An endpoint falls from 12 to 9 ps (below the margin now), one rises from 4 to 11
        // (above it now), one with no slack on either side counts nothing.
        let moved = [(12.0, 9.0), (4.0, 11.0), (f64::INFINITY, f64::INFINITY)];
        let f = moved_figures(&base, &moved, 10.0).unwrap();
        assert_eq!(f.violators, 2);
        assert_eq!(f.tns_fixed, fixed(-15.0) + fixed(-1.0));
        assert_eq!(f.wns_fixed, Some(fixed(-5.0)));
        // The keep rule: the worst slack is not below the base, the total is better.
        assert!(no_worse_above(&f, &base, fixed(10.0)));
        // An endpoint that falls below the worst one makes the part worse, with its slack.
        let f = moved_figures(&base, &[(3.0, -6.0)], 10.0).unwrap();
        assert_eq!((f.wns_fixed, f.wns_ps), (Some(fixed(-6.0)), Some(-6.0)));
        assert_eq!(f.violators, 2);
        assert_eq!(f.tns_fixed, base.tns_fixed + fixed(-16.0) - fixed(-7.0));
        assert!(!no_worse_above(&f, &base, fixed(10.0)));
        // One more endpoint below the margin is worse though the worst slack stays.
        let f = moved_figures(&base, &[(10.0, 9.5)], 10.0).unwrap();
        assert_eq!(f.violators, 3);
        assert!(!no_worse_above(&f, &base, fixed(10.0)));
        // With a margin of 0 the total is the total negative slack.
        let zero = Figures {
            wns_fixed: Some(fixed(2.0)),
            tns_fixed: 0,
            wns_ps: Some(2.0),
            tns_ps: 0.0,
            tns_boundary_ps: 0.0,
            violators: 0,
        };
        let f = moved_figures(&zero, &[(2.0, -1.0)], 0.0).unwrap();
        assert_eq!((f.tns_fixed, f.violators), (fixed(-1.0), 1));
        // A design-rule count stands in for the keys only under the test fault.
        let b = judged(Some(500), 0, 0, 2);
        let mut now = judged(Some(500), 0, 0, 2);
        now.rules = [rule(1), rule(7)].into_iter().collect();
        assert!(worse_by_with(&now, &b, 100, 0, true).is_none());
        assert!(worse_by_with(&now, &b, 100, 0, false).is_some());
    }

    #[test]
    fn a_part_is_worse_by_its_slack_its_rules_or_its_hold_endpoints() {
        let base = judged(Some(500), 0, 0, 2);
        // The worst slack may fall to the margin (100), never below it.
        assert!(worse_by(&judged(Some(100), 0, 0, 2), &base, 100, 0).is_none());
        let w = worse_by(&judged(Some(99), 0, 0, 2), &base, 100, 0).unwrap();
        assert!(w.contains("setup figures"), "{w}");
        // A worst slack below the margin at the start may not fall at all.
        let low = judged(Some(-50), -50, 1, 2);
        assert!(worse_by(&judged(Some(-50), -50, 1, 2), &low, 100, 0).is_none());
        assert!(worse_by(&judged(Some(-51), -51, 1, 2), &low, 100, 0).is_some());
        // The total below the margin and the endpoints below it may not grow.
        assert!(worse_by(&judged(Some(-50), -60, 1, 2), &low, 100, 0).is_some());
        assert!(worse_by(&judged(Some(-50), -50, 2, 2), &low, 100, 0).is_some());
        // One more design-rule violation on the nets around the cells.
        let w = worse_by(&judged(Some(500), 0, 0, 3), &base, 100, 0).unwrap();
        assert!(
            w.contains("1 design rules that held before (3 violations after 2)"),
            "{w}"
        );
        assert!(worse_by(&judged(Some(500), 0, 0, 1), &base, 100, 0).is_none());
        // A harmed hold endpoint.
        let w = worse_by(&judged(Some(500), 0, 0, 2), &base, 100, 4).unwrap();
        assert!(w.contains("4 hold endpoints"), "{w}");
    }
}
