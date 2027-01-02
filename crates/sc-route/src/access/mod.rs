//! Pin access analysis: legal access points of every pin, chosen so that neighbouring pins do
//! not conflict, after the pin access oracle `[@pao20]` with a selection by incremental SAT after
//! `FastPass` `[@fastpass24]`.
//!
//! - [`unique`]: instances with one signature share one analysis (per unique instance).
//! - [`points`]: step 1, access points per pin, by coordinate type.
//! - [`patterns`]: step 2, the conflict graph of a unique instance and its access patterns.
//! - [`cluster`]: step 3, the choice per cluster of neighbours in a row.
//! - [`sat`]: the incremental SAT selection.
//! - [`rules`]: the [`AccessRules`] interface every check goes through, and [`DrcRules`] over the
//!   rule engine `sc-drc`.
//! - [`data`]: [`AccessData`], the result the detailed router reads, and its file form.
//!
//! Parallel: the signature pass in fixed chunks of instances, then one task per unique instance,
//! one per pair of neighbouring unique instances, and chunks of clusters sized by their points.
//! The serial parts are small: merging the distinct signatures and pair keys of the chunks, finding
//! the rows, one copy of the choices per chunk (2 bytes per pin). The output does not depend on the
//! thread count: tasks are cut by data and results join in task order.
//!
//! Memory: 16 bytes per instance and 2 per pin in the result; per chunk of the signature pass its
//! distinct signatures; per unique instance its frame, points (20 bytes each) and conflict graph;
//! per pair key its table. A running task adds what the largest unit it holds needs (one unique
//! instance, or one chunk of clusters with its largest cluster), so peak memory is bounded by these
//! tables plus threads times the largest unit.

#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "geometry and tables: a rectangle r, points a and b; a pin index reads several tables"
)]

pub mod cluster;
pub mod data;
pub mod geom;
pub mod model;
pub mod patterns;
pub mod points;
pub mod rules;
pub mod sat;
pub mod unique;

pub use cluster::{Conflict, NoAccess};
pub use data::{AccessData, AccessPoint, NO_POINT, NO_VIA, PinFailure, PlacedPoint, UniqueAccess};
pub use model::{
    AccessCell, AccessInput, AccessInst, AccessLayer, AccessOptions, AccessPin, AccessVia,
    LayerClass, Piece, PinPort, Selection,
};
pub use points::Reason;
pub use rules::{AccessRules, DrcRules, Hit, Item};

use std::sync::atomic::{AtomicU32, Ordering};

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_kernel::{Job, try_map, try_map_costed};

use crate::codes;
use cluster::{
    Analysed, ChunkOut, chunk_by_cost, chunk_keys, clusters, join_keys, solve_chunk, table,
};
use unique::{Frame, Prep, group};

/// The counts of a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessStats {
    /// The placed cells analysed, I/O pins included.
    pub insts: u64,
    /// The unique instances.
    pub uniques: u64,
    /// The access points of the unique instances.
    pub points: u64,
    /// The patterns of the unique instances.
    pub patterns: u64,
    /// The conflicting pairs inside the unique instances.
    pub conflict_pairs: u64,
    /// The pair keys of neighbouring unique instances.
    pub pair_keys: u64,
    /// The clusters of neighbours.
    pub clusters: u64,
    /// The signal pins of all placed cells.
    pub pins: u64,
    /// The pins with no access.
    pub no_access: u64,
    /// The pairs of chosen points that conflict.
    pub conflicts: u64,
    /// The chosen points blocked by a fixed shape.
    pub blocked: u64,
    /// The sum of the costs of the chosen points.
    pub cost: u64,
    /// The components a SAT solver ran on.
    pub sat_components: u64,
    /// The SAT calls.
    pub sat_calls: u64,
    /// The components without a conflict-free choice.
    pub sat_unsat: u64,
}

/// The result of the analysis.
#[derive(Clone, Debug, Default)]
pub struct AccessResult {
    /// What the detailed router reads.
    pub data: AccessData,
    /// The instance pins with no access, by instance and pin.
    pub no_access: Vec<NoAccess>,
    /// The pairs of chosen points that conflict, in cluster order.
    pub conflicts: Vec<Conflict>,
    /// The chosen points blocked by a fixed shape that could have chosen another.
    pub blocked: Vec<(u32, u16)>,
    /// The (cell, pin) pairs whose points are all off-track.
    pub off_track: Vec<(u32, u16)>,
    /// The (cell, orientation name) of unique instances without a clean pattern.
    pub dirty: Vec<u32>,
    /// The counts.
    pub stats: AccessStats,
}

/// Runs the phases of a pass: each one is a `Live::phase`, so the phase layer records its
/// time. The phases open on the calling thread, outside the parallel tasks.
pub(crate) struct Phased<'a>(pub(crate) &'a Live);

impl Phased<'_> {
    /// `try_map` over `items`, as phase `name`.
    pub(crate) fn map<T: Sync, R: Send>(
        &self,
        name: &'static str,
        items: &[T],
        f: impl Fn(usize, &T) -> Result<R, Diagnostic> + Sync,
    ) -> Result<Vec<R>, Diagnostic> {
        let _p = self.0.phase(name);
        try_map(items, f)
    }

    /// `try_map_costed` over `items`, as phase `name`: the items start in order of falling
    /// `cost` from one shared queue, for items of very different cost.
    pub(crate) fn map_costed<T: Sync, R: Send>(
        &self,
        name: &'static str,
        items: &[T],
        cost: impl Fn(usize) -> u64,
        f: impl Fn(usize, &T) -> Result<R, Diagnostic> + Sync,
    ) -> Result<Vec<R>, Diagnostic> {
        let _p = self.0.phase(name);
        let at: Vec<(usize, &T)> = items.iter().enumerate().collect();
        try_map_costed(&at, |x| cost(x.0), |_, x| f(x.0, x.1))
    }

    /// `f` as phase `name`: a serial step, or blocks that run in parallel inside.
    pub(crate) fn serial<R>(&self, name: &'static str, f: impl FnOnce() -> R) -> R {
        let _p = self.0.phase(name);
        f()
    }
}

/// Runs the analysis of `input` under `rules`.
///
/// # Errors
/// `KRN0003` when `job` is cancelled, `KRN0002` when its budget is used up.
#[allow(clippy::too_many_lines, reason = "the steps of the analysis, in order")]
pub fn analyse(
    input: &AccessInput,
    rules: &dyn AccessRules,
    options: &AccessOptions,
    job: &Job,
    live: &Live,
) -> Result<AccessResult, Diagnostic> {
    let phases = Phased(live);
    let prep = Prep::new(input, rules)?;
    let chunks = unique::key_chunks(input.insts.len());
    let parts = phases.map("unique", &chunks, |_, &(s, e)| {
        Ok(unique::keys(&prep, s, e))
    })?;
    let groups = phases.serial("group", || group(&parts, input.insts.len()));
    job.charge(input.insts.len() as u64)?;

    // Steps 1 and 2: one task per unique instance.
    let sat = options.selection == Selection::Sat;
    let units: Vec<Analysed> = phases.map("points", &groups.rep, |_, &rep| {
        job.check()?;
        let inst = &input.insts[rep as usize];
        let frame = Frame::new(&prep, inst);
        let points = points::generate(&prep, &frame, options.points.max(options.candidates));
        let conf = patterns::conflicts(&prep, &frame, &points);
        let patterns = if sat {
            patterns::Patterns::default()
        } else {
            patterns::patterns(
                &prep,
                &frame,
                &points,
                &conf,
                options.patterns,
                options.alpha,
            )
        };
        Ok(Analysed {
            frame,
            points,
            conf,
            patterns,
        })
    })?;
    let total_points: u64 = units.iter().map(|u| u.points.points.len() as u64).sum();
    job.charge(total_points)?;

    // Step 3.
    // The largest gap at which neighbours in use can meet: a via past the box of each, and reach.
    let gap_limit = 2 * groups
        .rep
        .iter()
        .map(|&r| i64::from(prep.cell_margin[input.insts[r as usize].cell as usize]))
        .max()
        .unwrap_or(0);
    let cl = phases.serial("clusters", || clusters(&prep, gap_limit))?;
    let chunks = chunk_by_cost(&cl, &groups.of_inst, &units);
    let key_parts = phases.map("pairs", &chunks, |_, chunk| {
        Ok(chunk_keys(&prep, &groups.of_inst, chunk, gap_limit))
    })?;
    let keys = phases.serial("pair keys", || join_keys(&key_parts));
    let tables = phases.map("tables", &keys, |_, &k| {
        job.check()?;
        Ok(table(&prep, &units, k))
    })?;
    job.charge(keys.len() as u64)?;
    let parts: Vec<ChunkOut> = phases.map("select", &chunks, |_, chunk| {
        solve_chunk(
            &prep,
            &units,
            &groups.of_inst,
            &keys,
            &tables,
            chunk,
            gap_limit,
            options.selection,
            job,
        )
    })?;

    let res = phases.serial("result", || {
        assemble(input, &prep, groups, units, &cl, parts, &keys)
    })?;
    job.charge(res.stats.pins)?;
    Ok(res)
}

/// Joins the results. The choices are one copy per chunk, the start of each instance is written
/// in parallel; everything else is per unique instance, or per instance only for pins without
/// access, in parallel chunks.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "what the steps made, joined here"
)]
fn assemble(
    input: &AccessInput,
    prep: &Prep<'_>,
    groups: unique::Groups,
    units: Vec<Analysed>,
    cl: &[cluster::Cluster],
    parts: Vec<ChunkOut>,
    keys: &[cluster::PairKey],
) -> Result<AccessResult, Diagnostic> {
    let n = input.insts.len();
    let mut res = AccessResult::default();
    let mut bases = Vec::with_capacity(parts.len());
    let mut total = 0u32;
    for p in &parts {
        bases.push((total, &p.starts));
        total += u32::try_from(p.choice.len()).unwrap_or(0);
    }
    let starts: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(u32::MAX)).collect();
    try_map(&bases, |_, &(base, list)| {
        for &(i, s) in list {
            starts[i as usize].store(base + s, Ordering::Relaxed);
        }
        Ok(())
    })?;
    let choice_start: Vec<u32> = starts.into_iter().map(AtomicU32::into_inner).collect();
    let mut choice = Vec::with_capacity(total as usize);
    for part in parts {
        choice.extend_from_slice(&part.choice);
        res.conflicts.extend(part.conflicts);
        res.blocked.extend(part.blocked);
        res.no_access.extend(part.no_access);
        res.stats.cost += part.cost;
        res.stats.sat_components += part.solved;
        res.stats.sat_calls += part.calls;
        res.stats.sat_unsat += part.unsat;
    }
    // Pins without a point at their unique instance, for every instance of it.
    if units.iter().any(|u| !u.points.failures.is_empty()) {
        let chunks = unique::key_chunks(n);
        let failed = try_map(&chunks, |_, &(s, e)| {
            let mut out = Vec::new();
            for i in s..e {
                for f in &units[groups.of_inst[i] as usize].points.failures {
                    out.push(NoAccess {
                        inst: u32::try_from(i).unwrap_or(u32::MAX),
                        pin: f.pin,
                        reason: f.reason,
                    });
                }
            }
            Ok(out)
        })?;
        res.no_access.extend(failed.into_iter().flatten());
    }
    res.no_access.sort_unstable_by_key(|a| (a.inst, a.pin));
    let mut uniques = Vec::with_capacity(units.len());
    let mut off_track = Vec::new();
    for (g, u) in units.into_iter().enumerate() {
        let rep = groups.rep[g];
        let inst = &input.insts[rep as usize];
        res.stats.points += u.points.points.len() as u64;
        res.stats.patterns += u.patterns.rows.len() as u64;
        res.stats.conflict_pairs += u.conf.pairs() as u64;
        for (pin, w) in u.points.pin_off.windows(2).enumerate() {
            let pts = &u.points.points[w[0] as usize..w[1] as usize];
            if !pts.is_empty() && pts.iter().all(|p| p.t0 > 0 || p.t1 > 0) {
                off_track.push((inst.cell, u16::try_from(pin).unwrap_or(u16::MAX)));
            }
        }
        if u.patterns.dirty {
            res.dirty.push(inst.cell);
        }
        uniques.push(UniqueAccess {
            cell: inst.cell,
            orient: inst.orient,
            rep,
            count: groups.size[g],
            pin_off: u.points.pin_off,
            points: u.points.points,
            patterns: u.patterns.rows,
            failures: u.points.failures,
        });
    }
    off_track.sort_unstable();
    off_track.dedup();
    res.off_track = off_track;
    res.dirty.sort_unstable();
    res.dirty.dedup();
    res.stats.insts = n as u64;
    res.stats.uniques = uniques.len() as u64;
    res.stats.pair_keys = keys.len() as u64;
    res.stats.clusters = cl.len() as u64;
    res.stats.pins = uniques
        .iter()
        .map(|u| {
            let c = &input.cells[u.cell as usize];
            u64::from(u.count) * c.pins.iter().filter(|p| p.signal).count() as u64
        })
        .sum();
    res.stats.no_access = res.no_access.len() as u64;
    res.stats.conflicts = res.conflicts.len() as u64;
    res.stats.blocked = res.blocked.len() as u64;
    res.data = AccessData {
        via_names: input.vias.iter().map(|v| v.name.clone()).collect(),
        via_lists: prep.via_lists.clone(),
        uniques,
        inst_unique: groups.of_inst,
        inst_at: input.insts.iter().map(|i| i.at).collect(),
        choice_start,
        choice,
    };
    Ok(res)
}

impl AccessResult {
    /// One warning (`RTE0014`) per pair of chosen points that conflict, in the order of the pairs.
    #[must_use]
    pub fn conflict_diagnostics(
        &self,
        input: &AccessInput,
        inst_name: &dyn Fn(u32) -> String,
    ) -> Vec<Diagnostic> {
        let pin_name = |inst: u32, pin: u16| -> (&str, String) {
            let cell = &input.cells[input.insts[inst as usize].cell as usize];
            (
                cell.name.as_str(),
                cell.pins
                    .get(usize::from(pin))
                    .map_or_else(|| "?".to_owned(), AccessPin::label),
            )
        };
        self.conflicts
            .iter()
            .map(|c| {
                let (ca, pa) = pin_name(c.inst_a, c.pin_a);
                let (cb, pb) = pin_name(c.inst_b, c.pin_b);
                Diagnostic::new(
                    codes::ACCESS_CONFLICT,
                    format!(
                        "the chosen points of pin `{pa}` of `{}` (master `{ca}`) and pin `{pb}` of `{}` (master `{cb}`) conflict",
                        inst_name(c.inst_a),
                        inst_name(c.inst_b)
                    ),
                )
            })
            .collect()
    }

    /// The diagnostics of the run: per instance pin with no access an error when it has a net
    /// and a note when it has none, per conflict left a warning, and notes for the pins with
    /// only off-track points and the cells without a clean pattern.
    /// `inst_name` names an instance, `connected` tells whether a pin has a net.
    #[must_use]
    #[allow(clippy::too_many_lines, reason = "one block per kind of report")]
    pub fn diagnostics(
        &self,
        input: &AccessInput,
        inst_name: &dyn Fn(u32) -> String,
        connected: &dyn Fn(u32, u16) -> bool,
    ) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let layer_name = |l: u16| {
            input
                .layers
                .get(usize::from(l))
                .map_or("?", |x| x.name.as_str())
        };
        let pin_name = |inst: u32, pin: u16| -> (&str, String) {
            let cell = &input.cells[input.insts[inst as usize].cell as usize];
            (
                cell.name.as_str(),
                cell.pins
                    .get(usize::from(pin))
                    .map_or_else(|| "?".to_owned(), AccessPin::label),
            )
        };
        for a in &self.no_access {
            let (cell, pin) = pin_name(a.inst, a.pin);
            let why = match a.reason {
                Reason::NoLayer => {
                    "it has no shape on a layer that reaches the routing range".to_owned()
                }
                Reason::NoCoordinate { layer } => {
                    format!("no point of any coordinate type on {}", layer_name(layer))
                }
                Reason::Rule { rule, layer, tried } => format!(
                    "each of {tried} points breaks a rule, most often {} on {}",
                    sc_drc::Rule::ALL
                        .get(usize::from(rule))
                        .map_or("?", |r| r.name()),
                    layer_name(layer)
                ),
                Reason::Blocked => "every point is blocked by a fixed shape near it".to_owned(),
                Reason::NoCutInside { layer, tried } => format!(
                    "it is reached by a via inside it only (VIAINPINONLY), and none of {tried} points on {} has a via with a cut inside the pin and no violation",
                    layer_name(layer)
                ),
            };
            let port = input.cells[input.insts[a.inst as usize].cell as usize]
                .pins
                .get(usize::from(a.pin))
                .is_some_and(|p| p.port.is_some());
            let code = match (connected(a.inst, a.pin), port) {
                (false, _) => codes::NO_ACCESS_UNCONNECTED,
                (true, false) => codes::NO_ACCESS,
                (true, true) => codes::PORT_NO_ACCESS,
            };
            out.push(Diagnostic::new(
                code,
                format!(
                    "pin `{pin}` of instance `{}` (master `{cell}`) has no access: {why}",
                    inst_name(a.inst)
                ),
            ));
        }
        out.extend(self.conflict_diagnostics(input, inst_name));
        for &(i, pin) in &self.blocked {
            let (cell, p) = pin_name(i, pin);
            out.push(Diagnostic::new(
                codes::ACCESS_BLOCKED,
                format!(
                    "the chosen point of pin `{p}` of `{}` (master `{cell}`) is blocked by a fixed shape",
                    inst_name(i)
                ),
            ));
        }
        for &cell in &self.dirty {
            out.push(Diagnostic::new(
                codes::NO_CLEAN_PATTERN,
                format!(
                    "master `{}` has no access pattern without a violation in some orientation",
                    input.cells[cell as usize].name
                ),
            ));
        }
        if let Some(&(cell, pin)) = self.off_track.first() {
            let c = &input.cells[cell as usize];
            out.push(Diagnostic::new(
                codes::OFF_TRACK_ONLY,
                format!(
                    "{} master pins have off-track points only; first: pin `{}` of master `{}`",
                    self.off_track.len(),
                    c.pins
                        .get(usize::from(pin))
                        .map_or_else(|| "?".to_owned(), AccessPin::label),
                    c.name
                ),
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Phased;
    use craft_api::live::Live;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    const THREADS: usize = 8;
    const ITEMS: usize = 160;
    /// The first of the costly items, which come last in the list: one for each thread.
    const HEAVY: usize = ITEMS - THREADS;

    /// The item that started first and the results, of a phase by cost or of a split of the list.
    /// `at` is called for each costly item.
    fn run(threads: usize, costed: bool, at: &(impl Fn() + Sync)) -> (usize, Vec<usize>) {
        let items: Vec<usize> = (0..ITEMS).collect();
        let (started, first) = (AtomicUsize::new(0), AtomicUsize::new(ITEMS));
        let work = |i: usize, &x: &usize| {
            if started.fetch_add(1, Ordering::SeqCst) == 0 {
                first.store(i, Ordering::SeqCst);
            }
            if i >= HEAVY {
                at();
            }
            Ok(x * 2)
        };
        let live = Live::none();
        let phases = Phased(&live);
        let out = craft_kernel::run_at(threads, || {
            if costed {
                phases.map_costed("t", &items, |k| u64::from(k >= HEAVY), work)
            } else {
                phases.map("t", &items, work)
            }
        })
        .unwrap()
        .unwrap();
        (first.load(Ordering::SeqCst), out)
    }

    #[test]
    fn the_costly_items_of_a_phase_start_first_and_run_on_all_threads() {
        // Each costly item waits until as many of them run as there are threads. The time is only
        // the end of a run that fails: a loaded host reaches the count later, not never.
        let (running, all) = (Mutex::new(0_usize), Condvar::new());
        let meet = || {
            let mut n = running.lock().unwrap();
            *n += 1;
            all.notify_all();
            let (_n, wait) = all
                .wait_timeout_while(n, Duration::from_secs(60), |n| *n < THREADS)
                .unwrap();
            assert!(!wait.timed_out(), "a thread took no costly item");
        };
        let (first, out) = run(THREADS, true, &meet);
        assert!(first >= HEAVY, "item {first} started first");
        // A split of the list starts at the front of its parts, with items that cost little.
        let (plain, same) = run(THREADS, false, &|| {});
        assert!(plain < HEAVY, "item {plain} started first");
        // The results do not depend on the schedule or on the thread count.
        assert_eq!(out, same);
        assert_eq!(out, run(1, true, &|| {}).1);
        assert_eq!(out[5], 10);
    }
}
