//! The inline of flat synthesis (`hier.mode = flat`): the design as one body.
//!
//! [`plan_flat`] and [`build_flat`] are `sc_bit::flat::FlatPlan` behind the refusals of the step:
//! a kept module below the top ([`SYN1003`]) and, as a code of its own, each case that the copy
//! refuses ([`FlatRefusal`]). [`inline_flat`] is both in one call, with no region tags. The
//! copy runs on the pool of the kernel ([`KernelPar`]); its result does not depend on the number
//! of threads. The stage `lower` and `synth.check` (which inlines the golden Bit IR) use the same
//! copy, so both sides of the check are the same function.
//!
//! The copy is parallel by block of rows, and carries the origin (the occurrence) and, when the
//! caller gives the first id of the regions it created, the region tags; see `sc_bit::flat`
//! for the layout, the memory bound and the parts that are not parallel.

use std::collections::BTreeSet;

use sc_api::diag::{Code, Diagnostic};
use sc_bit::flat::{
    FlatError, FlatPlan, FlatRefusal, FlatStats, Par, PinBuffer, PinMatches, PinPick,
};
use sc_bit::{BModuleId, BitIr};
use sc_db::LibSet;

/// The parallel map of the flat copy: the one of the kernel, on the pool the caller runs in.
pub use sc_logic::KernelPar;

use crate::codes::{
    SYN1002, SYN1003, SYN1004, SYN1005, SYN1006, SYN1007, SYN1008, SYN1009, SYN1011, SYN1012,
    SYN1013, SYN1014, SYN1015, SYN1016, SYN1019,
};

/// The code of a refusal of the copy.
#[must_use]
pub fn refusal_code(r: FlatRefusal) -> Code {
    match r {
        FlatRefusal::TriState => SYN1004,
        FlatRefusal::PortCount => SYN1005,
        FlatRefusal::Unbound => SYN1006,
        FlatRefusal::Name => SYN1007,
        FlatRefusal::NoOutputs => SYN1008,
        FlatRefusal::Loop => SYN1009,
        FlatRefusal::Wire => SYN1011,
        FlatRefusal::Segment => SYN1013,
        FlatRefusal::Pin => SYN1016,
    }
}

/// The one module of `tops` to inline into.
///
/// # Errors
/// `SYN1002` unless `tops` has exactly one module.
pub fn single_top(tops: &[BModuleId]) -> Result<BModuleId, Diagnostic> {
    match tops {
        [t] => Ok(*t),
        _ => Err(Diagnostic::new(
            SYN1002,
            format!(
                "the design has {} top modules, the stage `lower` needs exactly one: name one `top` in `elaborate`",
                tops.len()
            ),
        )),
    }
}

/// The modules instantiated, at any depth, below `top`.
fn below(ir: &BitIr, top: BModuleId) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![top];
    while let Some(m) = stack.pop() {
        for i in ir.insts_of(m) {
            let c = ir.inst_callee(i);
            if seen.insert(c.raw()) {
                stack.push(c);
            }
        }
    }
    seen
}

fn diag(e: FlatError) -> Diagnostic {
    match e {
        FlatError::Refused(kind, message) => Diagnostic::new(refusal_code(kind), message),
        FlatError::Build(d) => d,
    }
}

/// The layout and checks of the copy of `top` of `ir`.
///
/// `kept` are the keep boundaries (`applied_in`); one that is instantiated below `top` is
/// refused, because the copy cannot leave it as an instance. A kept top is copied as any top.
/// `stop` are the modules whose instances the copy keeps as instances (the boundaries of
/// `hier.mode = shared`); nothing below them is walked, and no `SYN1003` applies to them. With
/// an empty `stop` the copy has no instance.
/// `libs` gives the combinational arcs of the fixed cells to every loop check of the copy (an
/// output reads the inputs that have an arc to it; without data it reads every input, see
/// [`arc_notes`]).
///
/// # Errors
/// `SYN1003` for a kept module below the top; `SYN1004` to `SYN1009` for what the copy refuses;
/// the diagnostic of a builder (for example `BIT0002`, the node limit) as it is.
pub fn plan_flat<'a>(
    ir: &'a BitIr,
    top: BModuleId,
    kept: &[BModuleId],
    stop: &[BModuleId],
    libs: Option<&LibSet>,
) -> Result<FlatPlan<'a>, Diagnostic> {
    let tree = below(ir, top);
    for &k in kept {
        if tree.contains(&k.raw()) {
            return Err(Diagnostic::new(
                SYN1003,
                format!(
                    "the module {} is a keep boundary and is instantiated below the top {}",
                    ir.module_name(k),
                    ir.module_name(top)
                ),
            ));
        }
    }
    FlatPlan::new_with(ir, top, &KernelPar, libs, stop).map_err(diag)
}

/// The modules whose body a shared copy rewrites: the top and every boundary below it that has
/// an instance of its own, in ID order. A boundary without an instance is a leaf and stays as
/// it is.
#[must_use]
pub fn shared_parents(ir: &BitIr, top: BModuleId, stop: &[BModuleId]) -> Vec<BModuleId> {
    let stops: BTreeSet<u32> = stop.iter().map(|s| s.raw()).collect();
    let mut parents: BTreeSet<u32> = below(ir, top)
        .into_iter()
        .filter(|&m| stops.contains(&m) && !ir.insts_of(BModuleId::new(m)).is_empty())
        .collect();
    parents.insert(top.raw());
    parents.into_iter().map(BModuleId::new).collect()
}

/// Whether an instance of a module of `stop` is reachable below `top`. Without one the shared
/// copy copies every instance, which is the flat copy: callers take that path, so the result is
/// the flat result byte for byte.
#[must_use]
pub fn reaches_boundary(ir: &BitIr, top: BModuleId, stop: &[BModuleId]) -> bool {
    let below = below(ir, top);
    stop.iter().any(|s| below.contains(&s.raw()))
}

/// What the shared copy did to one parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Copied {
    /// The module whose body was replaced.
    pub parent: BModuleId,
    /// The occurrences of its copy, the parent included.
    pub occurrences: u64,
    /// The first region the copy created for it, and how many (`regions` made them).
    pub first: Option<u32>,
    /// The number of regions.
    pub made: u32,
}

/// The shared copy of `top`: the top and each boundary below it ([`shared_parents`]) that has an
/// instance outside `stop` get their body replaced by the partial copy that keeps the instances
/// of the modules in `stop`; the modules that nothing below `top` instantiates any more are
/// retired. A parent with nothing to copy is left as it is.
///
/// The parents go in waves of the number of threads, in ID order. For each wave the plans are
/// made in parallel (each on its own module tree), `regions` is called for each plan of the wave
/// in ID order up to the first plan that failed (it creates the region tags of the copy and
/// returns the first id and the count), those bodies are built in parallel (each parallel
/// inside) and written back in ID order, and the plans and bodies are dropped. The error is the
/// first in parent order, whichever step of its parent failed (plan, regions, build or
/// write-back), so the result and the error do not depend on the thread count. The write-back
/// is serial and costs the rows of the body.
///
/// Memory: at most threads times the largest parent content (the layouts of its tree and its
/// built body) at one time, plus the clone of `ir` that is written to; a module below two parents
/// is laid out in both.
///
/// # Errors
/// As [`plan_flat`] without `SYN1003`, as [`build_flat`], the error of `regions`, and `BIT0105`
/// or `BIT0115` from the write-back.
pub fn copy_shared(
    ir: &BitIr,
    top: BModuleId,
    stop: &[BModuleId],
    libs: Option<&LibSet>,
    mut regions: impl FnMut(&FlatPlan<'_>) -> Result<(Option<u32>, u32), Diagnostic>,
) -> Result<(BitIr, Vec<Copied>), Diagnostic> {
    let parents = shared_parents(ir, top, stop);
    let wave = sc_kernel::threads().max(1);
    let mut out = ir.clone();
    let mut done = Vec::new();
    for chunk in parents.chunks(wave) {
        let made = KernelPar.map(chunk.len(), |k| {
            FlatPlan::new_with(ir, chunk[k], &KernelPar, libs, stop).map_err(diag)
        });
        // The plans before the first that fails, in parent order; that error comes after
        // every error of the parents before it, so it waits until they are built.
        let mut plans = Vec::new();
        let mut failed = None;
        for p in made {
            match p {
                Ok(plan) if plan.occurrences() > 1 => plans.push(plan),
                Ok(_) => {}
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        let mut tags = Vec::with_capacity(plans.len());
        for plan in &plans {
            tags.push(regions(plan)?);
        }
        let built = KernelPar.map(plans.len(), |k| build_flat(&plans[k], tags[k].0));
        for ((plan, part), (first, made)) in plans.iter().zip(built).zip(tags) {
            out.replace_body(plan.top(), &part?)?;
            done.push(Copied {
                parent: plan.top(),
                occurrences: plan.occurrences(),
                first,
                made,
            });
        }
        if let Some(e) = failed {
            return Err(e);
        }
    }
    if !done.is_empty() {
        out.retire_unreachable(top);
    }
    Ok((out, done))
}

/// One note `SYN1012` for each library cell of the fixed cells in the tree of `top` that has an
/// output the loop checks of the copy take as reading every input, in library cell order, with
/// the reasons. It looks at the tree, not at a plan, so a refused plan has its notes too.
#[must_use]
pub fn arc_notes(ir: &BitIr, top: BModuleId, libs: Option<&LibSet>) -> Vec<Diagnostic> {
    sc_bit::flat::cells_without_arcs(ir, top, libs)
        .into_iter()
        .map(|(id, n, whys)| {
            let what = match libs {
                Some(l) if id.raw() < l.cell_count() => format!("`{}`", l.master(id).name),
                _ => format!("#{}", id.raw()),
            };
            let why: Vec<&str> = whys.iter().map(|w| w.reason()).collect();
            Diagnostic::new(
                SYN1012,
                format!(
                    "the library cell {what} of a fixed cell has outputs that read every input in the loop checks: {} (fixed cells of it in the modules of the tree: {n})",
                    why.join("; ")
                ),
            )
        })
        .collect()
}

// ---- the boundary pins of the constraints -------------------------------------------------------
//
// A hierarchy pin that a constraint names keeps its port bit as a buffer, so the constraint has
// an object after the hierarchy is dissolved. These functions are the whole of the choice: they
// find the matched port bits of a plan, pick the buffer, say which port bits take no fact and
// put the buffers into the plan. A pass calls them in this order.

/// The steps that the matching of the pin patterns may spend in all, for a caller that has no
/// design to size it by: the glob steps that one lookup of the timer may spend before it adds the
/// allowance per vertex (`sc_timing::cons::LOOKUP_STEPS`, `2^30`). Over the budget the matching
/// fails with `SYN1019`; it is a limit on hostile patterns, not a default of the model.
pub const PIN_MATCH_STEPS: u64 = 1 << 30;

/// The patterns of the pin queries as one index: the patterns by their literal prefix.
struct PinIndex {
    pats: Vec<sc_text::glob::Pattern>,
    /// The patterns by the text they start with, up to the first wildcard.
    by_lit: std::collections::BTreeMap<String, Vec<usize>>,
    /// The distinct lengths (in bytes) of those prefixes.
    lens: BTreeSet<usize>,
    /// The last levels `name` of the patterns `*/name` with no other wildcard: a pin matches
    /// when its text ends with `/name`, which is one lookup in the sorted set, no glob step.
    last_levels: BTreeSet<String>,
    /// The glob steps spent so far, over all threads. The sum of the steps of every match does
    /// not depend on the order of the matches, so whether it passes `budget` does not either.
    spent: std::sync::atomic::AtomicU64,
    budget: u64,
}

impl PinIndex {
    fn new(patterns: &[String], budget: u64) -> Self {
        let mut ix = PinIndex {
            pats: Vec::with_capacity(patterns.len()),
            by_lit: std::collections::BTreeMap::new(),
            lens: BTreeSet::new(),
            last_levels: BTreeSet::new(),
            spent: std::sync::atomic::AtomicU64::new(0),
            budget,
        };
        for (i, t) in patterns.iter().enumerate() {
            if let Some(last) = t.strip_prefix("*/")
                && !last.is_empty()
                && !last.contains(['*', '?', '\\', '/'])
            {
                ix.last_levels.insert(last.to_owned());
                ix.pats.push(sc_text::glob::Pattern::parse(t));
                continue;
            }
            let p = sc_text::glob::Pattern::parse(t);
            let lit = p.literal_prefix();
            ix.lens.insert(lit.len());
            ix.by_lit.entry(lit).or_default().push(i);
            ix.pats.push(p);
        }
        ix
    }

    /// Whether some pin below the scope `path` can match: a prefix of the scope text is the
    /// start of a pattern, or a pattern starts with the scope text.
    fn scope_ok(&self, path: &str) -> bool {
        let dir = format!("{path}/");
        if self
            .by_lit
            .range(dir.clone()..)
            .next()
            .is_some_and(|(k, _)| k.starts_with(&dir))
        {
            return true;
        }
        self.lens.iter().any(|&l| {
            l <= dir.len() && dir.is_char_boundary(l) && self.by_lit.contains_key(&dir[..l])
        })
    }

    /// Whether a pattern matches the pin text. The patterns that start with the text of the
    /// pin up to a length of a literal prefix are the only ones tried (the sorted index); a
    /// literal pattern is one step. Every glob step is counted in `spent`; once it is over the
    /// budget nothing is matched any more and [`PinIndex::over`] says so.
    fn pin_ok(&self, pin: &str) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if self.over() {
            return false;
        }
        let mut found = pin
            .rsplit_once('/')
            .is_some_and(|(_, last)| self.last_levels.contains(last));
        for &l in &self.lens {
            if l > pin.len() || !pin.is_char_boundary(l) {
                continue;
            }
            let Some(v) = self.by_lit.get(&pin[..l]) else {
                continue;
            };
            for &i in v {
                let mut steps = u64::MAX;
                let hit = self.pats[i].matches(pin, &mut steps);
                self.spent.fetch_add(u64::MAX - steps, Relaxed);
                if hit == Some(true) {
                    found = true;
                }
            }
        }
        found
    }

    /// The steps spent, when they passed the budget.
    fn over(&self) -> bool {
        self.spent.load(std::sync::atomic::Ordering::Relaxed) > self.budget
    }
}

/// The port bits of the occurrences of `plan` that a pin pattern of the constraints matches
/// (`sc_timing::cons::pin_patterns`). A pattern may match more than a lookup of the same query
/// finds; it never matches less. Parallel by block of occurrences, the same at any thread count.
/// The matching may spend `budget` glob steps in all ([`PIN_MATCH_STEPS`]).
///
/// # Errors
/// `SYN1019` when the matching spent more than `budget` steps; the refusals of the pool (a lost
/// task) as the pool reports them.
pub fn find_pins(
    plan: &FlatPlan<'_>,
    patterns: &[String],
    budget: u64,
) -> Result<PinMatches, Diagnostic> {
    if patterns.is_empty() {
        return Ok(PinMatches::default());
    }
    let ix = PinIndex::new(patterns, budget);
    let found = plan
        .pin_matches(&KernelPar, &|p| ix.scope_ok(p), &|p| ix.pin_ok(p))
        .map_err(diag)?;
    if ix.over() {
        return Err(Diagnostic::new(
            SYN1019,
            format!(
                "matching {} pin patterns against the ports of the scopes took more than the budget of {budget} steps",
                patterns.len()
            ),
        ));
    }
    Ok(found)
}

/// The `inout` bits that a pin pattern matched, one warning for each: no buffer can stand on a
/// bidirectional port, so the constraint finds no pin there.
#[must_use]
pub fn inout_warnings(plan: &FlatPlan<'_>, matches: &PinMatches) -> Vec<Diagnostic> {
    matches
        .inouts
        .iter()
        .map(|p| {
            Diagnostic::new(
                SYN1014,
                format!(
                    "the pin {} of a constraint is an `inout` port bit: no buffer can keep it",
                    plan.pin_label(p)
                ),
            )
        })
        .collect()
}

/// The buffer of the boundary pins: the smallest usable buffer of the library under
/// `synth.dont_use` (`MatchLib::buffer`, among the cells that have a Liberty area), and its area
/// in square microns.
///
/// # Errors
/// `SYN1015` when no usable cell is a buffer.
pub fn pin_buffer(lib: &crate::matchlib::MatchLib) -> Result<(PinBuffer, f64), Diagnostic> {
    lib.buffer()
        .and_then(|b| {
            lib.cell_area(b.cell).map(|area| {
                (
                    PinBuffer {
                        cell: b.cell,
                        input: b.input,
                        output: b.output,
                    },
                    area,
                )
            })
        })
        .ok_or_else(|| {
            Diagnostic::new(
                SYN1015,
                "a constraint names pins of a hierarchy, and the library has no usable buffer to keep them",
            )
        })
}

/// The port bits of `picks` that take no fact in the propagation of the constants: the module,
/// whether the port is an output and its position among the inputs or the outputs.
#[must_use]
pub fn pin_keep(plan: &FlatPlan<'_>, picks: &[PinPick]) -> crate::specialise::PinKeep {
    picks
        .iter()
        .filter_map(|p| plan.pin_place(p))
        .map(|(m, out, ord)| (m, out, ord as usize))
        .collect()
}

/// `plan` with a buffer on each port bit of `picks`.
///
/// # Errors
/// `SYN1016` for a pick that has no binding at its occurrence, `SYN1007` for a name that another
/// cell has, `BIT0002` for a copy that would be too large.
pub fn hold_pins<'a>(
    plan: FlatPlan<'a>,
    picks: &[PinPick],
    buffer: PinBuffer,
    libs: Option<&LibSet>,
) -> Result<FlatPlan<'a>, Diagnostic> {
    plan.hold_pins(picks, buffer, libs).map_err(diag)
}

/// The step of the flat inline as a pass description: the facts of the ports of the instances,
/// the plan and the copy with a buffer on each hierarchy pin that a constraint names. The stage
/// `lower` runs the same functions in its transaction; the text cases run them through the
/// host (`inline{pins=[..]}`).
pub struct Inline;

impl Inline {
    /// The description of the pass.
    pub const META: sc_pass::PassMeta = sc_pass::PassMeta::new(
        "inline",
        "Copy every instance into the top, keeping a buffer on each hierarchy pin that a constraint names",
        sc_pass::IrKind::Bit,
    )
    .with_codes(&[
        "SYN1002", "SYN1003", "SYN1004", "SYN1005", "SYN1006", "SYN1007", "SYN1008", "SYN1009",
        "SYN1011", "SYN1012", "SYN1013", "SYN1014", "SYN1015", "SYN1016", "SYN1019",
    ])
    .with_check(sc_pass::CheckKind::Exempt {
        reason: "the result goes through the verifier, and the text cases compare it with the plain copy",
    });
}

/// A test-only fault of the boundary pins, by rule (a `MUTATE:` line of a pass case).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinFault {
    /// A matched port bit gets no buffer.
    BufferNotMade,
    /// The buffer of an output stands on the wrong side of the binding: the readers inside the
    /// scope read it, not only the readers outside.
    BufferOnTheWrongSide,
    /// A kept port bit takes the facts of the ports like any other bit.
    KeptBitTakesFact,
}

impl PinFault {
    /// Every fault, in a fixed order.
    pub const ALL: [PinFault; 3] = [
        PinFault::BufferNotMade,
        PinFault::BufferOnTheWrongSide,
        PinFault::KeptBitTakesFact,
    ];

    /// The name of the fault, as a `MUTATE:` line writes it after `inline.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PinFault::BufferNotMade => "buffer_not_made",
            PinFault::BufferOnTheWrongSide => "buffer_on_the_wrong_side",
            PinFault::KeptBitTakesFact => "kept_bit_takes_fact",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<PinFault> {
        PinFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// The flat body of a plan, with the region tags carried as the regions from `region_base` on,
/// or with none.
///
/// # Errors
/// As [`plan_flat`], for what only the rows show.
pub fn build_flat(plan: &FlatPlan<'_>, region_base: Option<u32>) -> Result<BitIr, Diagnostic> {
    plan.build(&KernelPar, region_base).map_err(diag)
}

/// The module `top` of `ir` with every instance copied into it, as a value of one module, with
/// the origins and no region tags.
///
/// # Errors
/// As [`plan_flat`].
pub fn inline_flat(
    ir: &BitIr,
    top: BModuleId,
    kept: &[BModuleId],
) -> Result<(BitIr, FlatStats), Diagnostic> {
    let plan = plan_flat(ir, top, kept, &[], None)?;
    let flat = build_flat(&plan, None)?;
    Ok((
        flat,
        FlatStats {
            occurrences: plan.occurrences(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::diag::Severity;

    #[test]
    fn each_refusal_has_its_own_error_code() {
        let all = [
            (FlatRefusal::TriState, "SYN1004"),
            (FlatRefusal::PortCount, "SYN1005"),
            (FlatRefusal::Unbound, "SYN1006"),
            (FlatRefusal::Name, "SYN1007"),
            (FlatRefusal::NoOutputs, "SYN1008"),
            (FlatRefusal::Loop, "SYN1009"),
            (FlatRefusal::Wire, "SYN1011"),
            (FlatRefusal::Segment, "SYN1013"),
            (FlatRefusal::Pin, "SYN1016"),
        ];
        for (r, code) in all {
            let c = refusal_code(r);
            assert_eq!(c.as_str(), code, "{r:?}");
            assert_eq!(Diagnostic::new(c, "x").severity(), Severity::Error);
        }
    }

    #[test]
    fn a_fixed_cell_with_no_library_data_is_a_note_with_its_count() {
        let mut ir = BitIr::new();
        let top = ir.add_module("top");
        let a = ir.add_input(top, "a", 0).unwrap();
        let cell = sc_core::id::LibCellId::new(7);
        let (_, q) = ir
            .fixed_cell(top, cell, "f", &[(0, a)], &[1], None)
            .unwrap();
        ir.add_output(top, "y", 0, q[0]).unwrap();
        let notes = arc_notes(&ir, top, None);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].code().as_str(), "SYN1012");
        assert_eq!(notes[0].severity(), Severity::Note);
        assert_eq!(
            notes[0].message,
            "the library cell #7 of a fixed cell has outputs that read every input in the loop checks: the library set has no data for the cell (fixed cells of it in the modules of the tree: 1)"
        );
    }

    /// A module with the flop `name` on its input `d` (clock `clk`), its output `o`.
    fn flop(ir: &mut BitIr, m: BModuleId, name: &str) {
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let d = ir.add_input(m, "d", 0).unwrap();
        let spec = sc_bit::DffSpec {
            clk,
            d,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(m, spec, name, None).unwrap();
        ir.add_output(m, "o", 0, q).unwrap();
    }

    /// An instance `name` of `callee` in `m` on the inputs of `m`, its output an output `o_<name>`.
    fn place(ir: &mut BitIr, m: BModuleId, callee: BModuleId, name: &str) {
        let ins: Vec<_> = ir
            .ports_of(m)
            .into_iter()
            .filter(|&p| ir.port_info(p).dir == sc_bit::BitPortDir::In)
            .map(|p| sc_bit::Lit::from_raw(ir.port_info(p).driver))
            .collect();
        let (_, outs) = ir.inst(m, callee, name, &ins[..2]).unwrap();
        ir.add_output(m, &format!("o_{name}"), 0, outs[0]).unwrap();
    }

    #[test]
    fn the_first_error_of_the_shared_copy_is_the_same_at_any_thread_count() {
        // `p1` (the lower ID) plans but fails to build: its flop `u/q` and the flop `q` of its
        // instance `u` have one flat name. `p2` fails to plan: a flop below it has a `/` in its
        // name. Both are boundaries below `top`; the error is the one of `p1` at any thread
        // count, though `p2` is planned in the same wave as `p1` with more than one thread.
        let mut ir = BitIr::new();
        let c1 = ir.add_module("c1");
        flop(&mut ir, c1, "q");
        let c2 = ir.add_module("c2");
        flop(&mut ir, c2, "x/y");
        let p1 = ir.add_module("p1");
        flop(&mut ir, p1, "u/q");
        place(&mut ir, p1, c1, "u");
        let p2 = ir.add_module("p2");
        flop(&mut ir, p2, "r");
        place(&mut ir, p2, c2, "v");
        let top = ir.add_module("top");
        flop(&mut ir, top, "t");
        place(&mut ir, top, p1, "a");
        place(&mut ir, top, p2, "b");
        let run = |threads: usize| {
            sc_kernel::run_at(threads, || {
                let e = copy_shared(&ir, top, &[p1, p2], None, |_| Ok((None, 0))).unwrap_err();
                (e.code().as_str().to_owned(), e.message)
            })
            .unwrap()
        };
        let one = run(1);
        assert_eq!(one.0, "SYN1007", "{one:?}");
        assert!(one.1.contains("u/q"), "{one:?}");
        assert_eq!(run(8), one);
    }

    #[test]
    fn a_kept_module_below_the_top_is_named() {
        let mut ir = BitIr::new();
        let leaf = ir.add_module("leaf");
        let a = ir.add_input(leaf, "a", 0).unwrap();
        ir.add_output(leaf, "y", 0, a).unwrap();
        let top = ir.add_module("top");
        let x = ir.add_input(top, "x", 0).unwrap();
        let (_, o) = ir.inst(top, leaf, "u", &[x]).unwrap();
        ir.add_output(top, "y", 0, o[0]).unwrap();
        assert!(inline_flat(&ir, top, &[]).is_ok());
        // A kept top is copied as any top.
        assert!(inline_flat(&ir, top, &[top]).is_ok());
        let e = inline_flat(&ir, top, &[leaf]).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1003");
        assert!(
            e.message.contains("leaf") && e.message.contains("top"),
            "{}",
            e.message
        );
    }
}
