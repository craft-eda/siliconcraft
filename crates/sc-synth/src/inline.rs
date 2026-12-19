//! The inline of flat synthesis (`hier.mode = flat`): the design as one body.
//!
//! [`plan_flat`] and [`build_flat`] are `sc_bit::flat::FlatPlan` behind the refusals of the step:
//! each case that the copy refuses, with a code of its own ([`FlatRefusal`]). The copy runs on
//! the pool of the kernel ([`KernelPar`]); its result does not depend on the number of threads.
//! The stage `lower` and `synth.check` (which inlines the golden Bit IR) use the same copy, so
//! both sides of the check are the same function.
//!
//! The copy is parallel by block of rows, and carries the origin (the occurrence) and, when the
//! caller gives the first id of the regions it created, the region tags; see `sc_bit::flat`
//! for the layout, the memory bound and the parts that are not parallel.

use std::collections::BTreeSet;

use sc_api::diag::{Code, Diagnostic};
use sc_bit::flat::{FlatError, FlatPlan, FlatRefusal, Par, PinBuffer, PinMatches, PinPick};
use sc_bit::{BModuleId, BitIr};
use sc_db::LibSet;

/// The parallel map of the flat copy: the one of the kernel, on the pool the caller runs in.
pub use sc_logic::KernelPar;

use crate::codes::{
    SYN1002, SYN1004, SYN1005, SYN1006, SYN1007, SYN1008, SYN1009, SYN1011, SYN1012, SYN1013,
    SYN1014, SYN1015, SYN1016, SYN1019, SYN1020,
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
/// `stop` are the modules whose instances the copy keeps as instances (the boundaries of the
/// shared copy); nothing below them is walked. With an empty `stop` the copy has no instance.
/// `libs` gives the combinational arcs of the fixed cells to every loop check of the copy (an
/// output reads the inputs that have an arc to it; without data it reads every input, see
/// [`arc_notes`]).
///
/// # Errors
/// `SYN1004` to `SYN1009` for what the copy refuses; the diagnostic of a builder (for example
/// `BIT0002`, the node limit) as it is.
pub fn plan_flat<'a>(
    ir: &'a BitIr,
    top: BModuleId,
    stop: &[BModuleId],
    libs: Option<&LibSet>,
) -> Result<FlatPlan<'a>, Diagnostic> {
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
/// retired. A parent with nothing to copy is left as it is. `with` puts the buffers of the
/// hierarchy pins into the plan of each parent that holds some.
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
/// As [`plan_flat`], as [`build_flat`], the error of `regions`, and `BIT0105`
/// or `BIT0115` from the write-back.
pub fn copy_shared(
    ir: &BitIr,
    top: BModuleId,
    stop: &[BModuleId],
    libs: Option<&LibSet>,
    with: &[(BModuleId, PinHold<'_>)],
    regions: impl FnMut(&FlatPlan<'_>) -> Result<(Option<u32>, u32), Diagnostic>,
) -> Result<(BitIr, Vec<Copied>), Diagnostic> {
    let parents = shared_parents(ir, top, stop);
    copy_parents(ir, top, (&parents, stop), libs, with, regions)
}

/// The buffers of the hierarchy pins that a copy puts into the plan of one parent: the picks, the
/// buffer cell, and the test-only fault of the wrong side.
pub struct PinHold<'a> {
    /// The pins found in the plan of the parent.
    pub picks: &'a [PinPick],
    /// The buffer put on each of them.
    pub buffer: PinBuffer,
    /// Test fault: the buffers are on the wrong side.
    pub wrong_side: bool,
}

impl PinHold<'_> {
    /// `plan` with the buffers put into it.
    ///
    /// # Errors
    /// As [`hold_pins`].
    pub fn apply<'p>(
        &self,
        plan: FlatPlan<'p>,
        libs: Option<&LibSet>,
    ) -> Result<FlatPlan<'p>, Diagnostic> {
        let plan = hold_pins(plan, self.picks, self.buffer, libs)?;
        Ok(if self.wrong_side {
            plan.buffers_on_the_wrong_side()
        } else {
            plan
        })
    }
}

fn copy_parents(
    ir: &BitIr,
    top: BModuleId,
    (parents, stop): (&[BModuleId], &[BModuleId]),
    libs: Option<&LibSet>,
    with: &[(BModuleId, PinHold<'_>)],
    mut regions: impl FnMut(&FlatPlan<'_>) -> Result<(Option<u32>, u32), Diagnostic>,
) -> Result<(BitIr, Vec<Copied>), Diagnostic> {
    let wave = sc_kernel::threads().max(1);
    let mut out = ir.clone();
    let mut done = Vec::new();
    for chunk in parents.chunks(wave) {
        let made = KernelPar.map(chunk.len(), |k| {
            let plan = FlatPlan::new_with(ir, chunk[k], &KernelPar, libs, stop).map_err(diag)?;
            // The pins were found in the plan of each parent, so only that plan holds them.
            match with.iter().find(|(m, _)| *m == chunk[k]) {
                Some((_, h)) => h.apply(plan, libs),
                None => Ok(plan),
            }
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
    // A buffer that was planned and that no copy took is a pin that the netlist would lack: the
    // search and the copy disagree on the parents.
    if let Some((m, _)) = with
        .iter()
        .find(|(m, _)| !done.iter().any(|c| c.parent == *m))
    {
        return Err(Diagnostic::new(
            SYN1020,
            format!(
                "the buffers of the hierarchy pins were planned for the module {} that the copy did not write",
                ir.module_name(*m)
            ),
        ));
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
                && !(last.contains(['*', '?', '\\']) || sc_core::hier_name::has_sep(last))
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
        // A pattern `*/name` has no literal prefix: it can match a pin of any scope.
        if !self.last_levels.is_empty() {
            return true;
        }
        let dir = sc_core::hier_name::prefix_of(path);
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
        let mut found = sc_core::hier_name::split_pin(pin)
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
    find_pins_under(plan, &ix, &[String::new()])
}

/// As [`find_pins`] for the plan of a module whose content stands at each scope of `prefixes`
/// (the flat paths of its occurrences; `""` for the top): a port bit of the plan is a match when
/// the pin it has under any of the prefixes is named. The bit is one bit of the one content, so a
/// match at one occurrence is a match for all.
fn find_pins_under(
    plan: &FlatPlan<'_>,
    ix: &PinIndex,
    prefixes: &[String],
) -> Result<PinMatches, Diagnostic> {
    let any = |test: &dyn Fn(&str) -> bool, p: &str| {
        prefixes.iter().any(|q| {
            if q.is_empty() {
                test(p)
            } else {
                test(&sc_core::hier_name::object(q, p))
            }
        })
    };
    let found = plan
        .pin_matches(&KernelPar, &|p| any(&|t| ix.scope_ok(t), p), &|p| {
            any(&|t| ix.pin_ok(t), p)
        })
        .map_err(diag)?;
    if ix.over() {
        return Err(over_budget(ix));
    }
    Ok(found)
}

/// The port bits of the instances of the modules `kept` that a pin pattern of the constraints
/// matches, as the bits that take no fact ([`pin_keep`] gives them for the scopes the copy
/// dissolves). The instance tree below `top` is walked level by level, the instances of one
/// level in parallel by block; an instance of a kept module is matched at every occurrence
/// (its path is the path of the occurrence), and a bit named at any occurrence is sealed for the
/// whole module, since the module is one definition. No buffer is made: the port is a real
/// port of an instance that stays. An `inout` bit is left out. With no pattern or no kept module
/// nothing is walked.
///
/// Cost: only the instances on a path to a kept module are visited (a module with no kept
/// module below it is not entered), and an instance is entered only when a pattern can match a
/// pin at or below its scope (`PinIndex::scope_ok`, the literal prefixes of the patterns). With
/// patterns that start with a wildcard every such instance is visited once. The budget counts
/// the glob steps of the matches that are made, so it follows the matching work. Memory: one
/// level of the walk (a path and a module for each occurrence of the level).
///
/// # Errors
/// `SYN1019` when the matching spent more than `budget` steps.
pub fn surviving_pin_keep(
    ir: &BitIr,
    top: BModuleId,
    kept: &[BModuleId],
    patterns: &[String],
    budget: u64,
) -> Result<crate::specialise::PinKeep, Diagnostic> {
    if patterns.is_empty() || kept.is_empty() {
        return Ok(crate::specialise::PinKeep::new());
    }
    let ix = PinIndex::new(patterns, budget);
    Ok(walk_kept(ir, top, kept, &ix, false)?.0)
}

/// The instance paths of the occurrences of each kept module that a pattern can reach, by module.
type KeptPaths = std::collections::BTreeMap<BModuleId, Vec<String>>;

/// The walk of [`surviving_pin_keep`]: the bits that take no fact, and, with `paths`, the flat
/// path of every occurrence of a kept module that some pattern can match a pin at or below (the
/// prefixes under which the pins of the scopes a kept module's content dissolves are named).
fn walk_kept(
    ir: &BitIr,
    top: BModuleId,
    kept: &[BModuleId],
    ix: &PinIndex,
    paths: bool,
) -> Result<(crate::specialise::PinKeep, KeptPaths), Diagnostic> {
    use sc_core::hier_name::{self, HierPath};
    let mut keep = crate::specialise::PinKeep::new();
    let mut found = KeptPaths::new();
    let kept: BTreeSet<BModuleId> = kept.iter().copied().collect();
    let reaches = modules_reaching(ir, top, &kept);
    let mut frontier: Vec<(BModuleId, HierPath)> = vec![(top, HierPath::root())];
    while !frontier.is_empty() && !ix.over() {
        const BLOCK: usize = 64;
        let blocks: Vec<&[(BModuleId, HierPath)]> = frontier.chunks(BLOCK).collect();
        let parts = KernelPar.map(blocks.len(), |b| {
            let mut next = Vec::new();
            let mut bits = Vec::new();
            let mut at = Vec::new();
            let mut locals: std::collections::BTreeMap<BModuleId, Vec<(String, bool, usize)>> =
                std::collections::BTreeMap::new();
            for (m, path) in blocks[b] {
                for i in ir.insts_of(*m) {
                    let Ok(seg) = hier_name::seg(ir.str(ir.inst_name(i))) else {
                        continue;
                    };
                    let c = ir.inst_callee(i);
                    // Nothing below this instance is kept: no pin of a kept instance there.
                    if !reaches.contains(&c) {
                        continue;
                    }
                    let here = path.join(seg);
                    // No pattern can match a pin at or below this scope.
                    if !ix.scope_ok(here.as_flat()) {
                        continue;
                    }
                    if kept.contains(&c) {
                        if paths {
                            at.push((c, here.as_flat().to_owned()));
                        }
                        let ports = locals.entry(c).or_insert_with(|| port_locals(ir, c));
                        for (local, out, ord) in ports.iter() {
                            let pin = hier_name::object_parts(here.as_flat(), local).concat();
                            if ix.pin_ok(&pin) {
                                bits.push((c, *out, *ord));
                            }
                        }
                    }
                    next.push((c, here));
                }
            }
            (next, bits, at)
        });
        frontier = Vec::new();
        for (next, bits, at) in parts {
            frontier.extend(next);
            keep.extend(bits);
            for (c, p) in at {
                found.entry(c).or_default().push(p);
            }
        }
    }
    if ix.over() {
        return Err(over_budget(ix));
    }
    Ok((keep, found))
}

fn over_budget(ix: &PinIndex) -> Diagnostic {
    Diagnostic::new(
        SYN1019,
        format!(
            "matching {} pin patterns against the ports of the scopes took more than the budget of {} steps",
            ix.pats.len(),
            ix.budget
        ),
    )
}

/// The pins that one parent content of the shared copy keeps as buffers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParentPins {
    /// The module whose content the copy makes: the top, or a boundary below it.
    pub module: BModuleId,
    /// The port bits of the occurrences in the plan of `module`.
    pub picks: Vec<PinPick>,
    /// The occurrences of `module` in the design: the top is one, a boundary stands once for
    /// each instance path that reaches it. Each of them has the buffers of `picks`.
    pub copies: u64,
}

/// What [`find_shared_pins`] found.
#[derive(Clone, Debug, Default)]
pub struct SharedPins {
    /// The parents that hold buffers, in module order.
    pub parents: Vec<ParentPins>,
    /// The bits that take no fact: the modules of the dissolved scopes the picks are ports of.
    pub keep: crate::specialise::PinKeep,
    /// The warnings for the `inout` bits that a pattern matched, in parent and port order.
    pub inouts: Vec<Diagnostic>,
}

/// The port bits that the pin patterns name in the scopes the copy of `top` dissolves, for the
/// top and for each boundary below it that has its own content ([`shared_parents`]). The top is
/// planned as [`plan_flat`] does and each boundary on its own module tree; a pin of a dissolved
/// scope of a boundary is named by the path of each instance of the boundary (the walk of
/// [`surviving_pin_keep`] lists them), and a bit named at any of them is a bit of the one content,
/// so every occurrence has its buffer and the whole module takes no fact there. The matching is
/// parallel by block of occurrences, one budget of `budget` glob steps for all parents.
///
/// Memory: one plan at a time, and the paths of the occurrences of the boundaries that a pattern
/// can reach.
///
/// # Errors
/// As [`plan_flat`], and `SYN1019` when the matching spent more than `budget` steps.
pub fn find_shared_pins(
    ir: &BitIr,
    top: BModuleId,
    stop: &[BModuleId],
    libs: Option<&LibSet>,
    patterns: &[String],
    budget: u64,
) -> Result<SharedPins, Diagnostic> {
    let mut out = SharedPins::default();
    if patterns.is_empty() {
        return Ok(out);
    }
    let ix = PinIndex::new(patterns, budget);
    let paths = if reaches_boundary(ir, top, stop) {
        walk_kept(ir, top, stop, &ix, true)?.1
    } else {
        KeptPaths::new()
    };
    let counts = occurrence_counts(ir, top);
    for parent in shared_parents(ir, top, stop) {
        let prefixes: Vec<String> = if parent == top {
            vec![String::new()]
        } else {
            match paths.get(&parent) {
                Some(v) => v.clone(),
                None => continue,
            }
        };
        let plan = plan_flat(ir, parent, stop, libs)?;
        // A parent with nothing to copy keeps its body, so it holds no buffer.
        if plan.occurrences() <= 1 {
            continue;
        }
        let found = find_pins_under(&plan, &ix, &prefixes)?;
        // The pin as a pattern named it: under the first instance where one of them matches.
        out.inouts.extend(inout_warnings(&plan, &found, &|label| {
            let under = |q: &String| sc_core::hier_name::object(q, label);
            let at = prefixes
                .iter()
                .find(|q| ix.pin_ok(&under(q)))
                .unwrap_or(&prefixes[0]);
            under(at)
        }));
        if found.picks.is_empty() {
            continue;
        }
        out.keep.extend(pin_keep(&plan, &found.picks));
        out.parents.push(ParentPins {
            module: parent,
            picks: found.picks,
            copies: counts.get(&parent).copied().unwrap_or(1),
        });
    }
    Ok(out)
}

/// How many times each module below `top` (the top included) occurs in the instance tree: the
/// top once, a module as often as its instances in each parent times the occurrences of that
/// parent. One walk of the definition graph (each module once, not each occurrence); a count
/// saturates instead of overflowing.
fn occurrence_counts(ir: &BitIr, top: BModuleId) -> std::collections::BTreeMap<BModuleId, u64> {
    let mut order = Vec::new();
    let mut seen: BTreeSet<BModuleId> = BTreeSet::new();
    // Post-order of the definition graph, so reversed it has every parent before its callees.
    let mut stack = vec![(top, false)];
    while let Some((m, done)) = stack.pop() {
        if done {
            order.push(m);
            continue;
        }
        if !seen.insert(m) {
            continue;
        }
        stack.push((m, true));
        for i in ir.insts_of(m) {
            stack.push((ir.inst_callee(i), false));
        }
    }
    let mut counts = std::collections::BTreeMap::new();
    counts.insert(top, 1_u64);
    for &m in order.iter().rev() {
        let n = counts.get(&m).copied().unwrap_or(0);
        for i in ir.insts_of(m) {
            let c = counts.entry(ir.inst_callee(i)).or_insert(0);
            *c = c.saturating_add(n);
        }
    }
    counts
}

/// The modules that are in `kept` or instantiate, at any depth, a module of `kept`, among those
/// below `top`. One walk of the definition graph (each module once, not each occurrence).
fn modules_reaching(ir: &BitIr, top: BModuleId, kept: &BTreeSet<BModuleId>) -> BTreeSet<BModuleId> {
    // The definition graph below `top`, parents by callee, then the closure upwards from `kept`.
    let mut parents: std::collections::BTreeMap<BModuleId, Vec<BModuleId>> =
        std::collections::BTreeMap::new();
    let mut seen: BTreeSet<BModuleId> = BTreeSet::new();
    let mut stack = vec![top];
    seen.insert(top);
    while let Some(m) = stack.pop() {
        for i in ir.insts_of(m) {
            let c = ir.inst_callee(i);
            parents.entry(c).or_default().push(m);
            if seen.insert(c) {
                stack.push(c);
            }
        }
    }
    let mut reach: BTreeSet<BModuleId> =
        kept.iter().copied().filter(|m| seen.contains(m)).collect();
    let mut up: Vec<BModuleId> = reach.iter().copied().collect();
    while let Some(m) = up.pop() {
        for &p in parents.get(&m).map_or(&[][..], Vec::as_slice) {
            if reach.insert(p) {
                up.push(p);
            }
        }
    }
    reach
}

/// The input and output bits of module `m` as a pin names them (`port` for a scalar port,
/// `port[bit]` otherwise, as `FlatPlan::pin_matches` writes them): the local name, whether the
/// bit is an output and its place among the inputs or the outputs of the module.
fn port_locals(ir: &BitIr, m: BModuleId) -> Vec<(String, bool, usize)> {
    use sc_bit::BitPortDir;
    let ports: Vec<_> = ir
        .ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .collect();
    let mut groups: std::collections::BTreeMap<u32, (u32, u32, bool)> =
        std::collections::BTreeMap::new();
    for p in &ports {
        let g = groups.entry(p.name.raw()).or_insert((0, 0, false));
        g.0 += 1;
        g.1 = g.1.max(p.bit);
        g.2 |= p.vector;
    }
    let (mut ins, mut outs) = (0usize, 0usize);
    ports
        .iter()
        .filter_map(|p| {
            let g = groups.get(&p.name.raw())?;
            let name = ir.str(p.name);
            let local = if g.0 == 1 && g.1 == 0 && !g.2 {
                name.to_owned()
            } else {
                format!("{name}[{}]", p.bit)
            };
            match p.dir {
                BitPortDir::In => {
                    ins += 1;
                    Some((local, false, ins - 1))
                }
                BitPortDir::Out => {
                    outs += 1;
                    Some((local, true, outs - 1))
                }
                _ => None,
            }
        })
        .collect()
}

/// The `inout` bits that a pin pattern matched, one warning for each: no buffer can stand on a
/// bidirectional port, so the constraint finds no pin there. `full` gives the pin as the
/// constraint names it from the pin text in the plan (the same text for the top, the path of the
/// instance where a pattern matched for a boundary).
#[must_use]
pub fn inout_warnings(
    plan: &FlatPlan<'_>,
    matches: &PinMatches,
    full: &dyn Fn(&str) -> String,
) -> Vec<Diagnostic> {
    matches
        .inouts
        .iter()
        .map(|p| {
            Diagnostic::new(
                SYN1014,
                format!(
                    "the pin {} of a constraint is an `inout` port bit: no buffer can keep it",
                    full(&plan.pin_label(p))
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

pub use crate::inline_pass::{BoundaryPins, Inline, InlineOut, PlanRegions, boundary_pins};

/// A test-only fault of the inline, by rule (a `MUTATE:` line of a pass case).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinFault {
    /// A matched port bit gets no buffer.
    BufferNotMade,
    /// The buffer of an output stands on the wrong side of the binding: the readers inside the
    /// scope read it, not only the readers outside.
    BufferOnTheWrongSide,
    /// The first instance with two different inputs gets them the other way round: a port is
    /// bound to the wrong literal.
    PortBoundWrong,
    /// The copy gives every row the origin 0.
    OriginNotCarried,
    /// The copy drops the region tag of every row.
    TagDropped,
    /// The buffers of a boundary parent are not put into the plan of that parent: only the plan
    /// of the top holds buffers.
    HoldsOnlyAtTop,
}

impl PinFault {
    /// Every fault, in a fixed order.
    pub const ALL: [PinFault; 6] = [
        PinFault::BufferNotMade,
        PinFault::BufferOnTheWrongSide,
        PinFault::PortBoundWrong,
        PinFault::OriginNotCarried,
        PinFault::TagDropped,
        PinFault::HoldsOnlyAtTop,
    ];

    /// The name of the fault, as a `MUTATE:` line writes it after `inline.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PinFault::BufferNotMade => "buffer_not_made",
            PinFault::BufferOnTheWrongSide => "buffer_on_the_wrong_side",
            PinFault::PortBoundWrong => "port_bound_wrong",
            PinFault::OriginNotCarried => "origin_not_carried",
            PinFault::TagDropped => "tag_dropped",
            PinFault::HoldsOnlyAtTop => "holds_only_at_top",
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
                let e = copy_shared(&ir, top, &[p1, p2], None, &[], |_| Ok((None, 0))).unwrap_err();
                (e.code().as_str().to_owned(), e.message)
            })
            .unwrap()
        };
        let one = run(1);
        assert_eq!(one.0, "SYN1007", "{one:?}");
        assert!(one.1.contains("u/q"), "{one:?}");
        assert_eq!(run(8), one);
    }
}
