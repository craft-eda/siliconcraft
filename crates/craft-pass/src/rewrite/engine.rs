//! One round of the driver: see the module documentation.

use craft_api::live::{Live, PhaseSpan};
use craft_kernel::try_map;

use super::claims::{ClaimIndex, Footprint};
use super::dirty::{Edits, dirty_nodes};
use super::target::{Fail, Gain, Generator, Layout, Priority, Seeding, Target};

/// The windows of a `Disjoint` wave, as a multiple of the thread count: enough that work
/// stealing has many small tasks, few enough that a wave stays small.
const WAVE_PER_THREAD: usize = 4;

/// The settings of a round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundCfg {
    /// The windows in a wave under [`Layout::Claims`]: a constant, so that the result does not
    /// depend on the thread count. At least 1.
    pub claim_wave: usize,
}

impl Default for RoundCfg {
    fn default() -> Self {
        RoundCfg { claim_wave: 256 }
    }
}

/// What a round did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundOut<S> {
    /// The sites of the round.
    pub sites: usize,
    /// The windows the target made.
    pub windows: usize,
    /// The windows with a replacement.
    pub proposed: usize,
    /// The splices the target made.
    pub spliced: usize,
    /// The windows dropped for a conflict of claims.
    pub conflicts: usize,
    /// The windows dropped for a cycle.
    pub cycles: usize,
    /// The windows the splice refused (what they read had changed): not tried again in the round.
    pub refused_at_splice: usize,
    /// The sites of the next round, ascending: empty unless the generator seeds from the dirty
    /// sites. The sites whose window was dropped are in it.
    pub dirty: Vec<S>,
}

/// One window of a wave with its replacement.
struct Proposal<T: Target> {
    at: usize,
    gain: Gain,
    replacement: T::Replacement,
}

/// Puts the seeds in the order of the claims: priority first, then the site. A stable parallel
/// sort of the kernel: the order does not depend on the thread count, and sites with the same
/// priority and key keep the order the generator gave them. A generator that gives the seeds in
/// that order already (one priority, sites ascending: every generator of the Bit IR) has nothing
/// to sort, and the stable sort would give the same list, so the merge buffer is not made.
/// Memory otherwise: the merge buffer of the sort, one entry for each seed.
fn sort_claims<T: Target>(seeds: &mut [(T::Site, Priority)]) {
    let claim_order =
        |a: &(T::Site, Priority), b: &(T::Site, Priority)| b.1.cmp(&a.1).then(a.0.cmp(&b.0));
    if !seeds
        .windows(2)
        .all(|w| claim_order(&w[0], &w[1]) != std::cmp::Ordering::Greater)
    {
        craft_kernel::sort_by(seeds, claim_order);
    }
}

/// Runs one round of `g` on `t`. `dirty` is what the round before left (`None` seeds from the
/// whole target). `live` takes the phases of the parallel parts.
///
/// # Errors
/// The diagnostics of the first failure of the target or the generator.
pub fn run_round<T: Target + Sync, G: Generator<T>>(
    target: &mut T,
    g: &G,
    live: &Live,
    dirty: Option<&[T::Site]>,
    cfg: &RoundCfg,
) -> Result<RoundOut<T::Site>, Fail> {
    let mut seeds = g.seeds(target, dirty)?;
    let layout = g.layout();
    if layout == Layout::Claims {
        sort_claims::<T>(&mut seeds);
    }
    let per_wave = match layout {
        Layout::Disjoint => craft_kernel::threads().max(1) * WAVE_PER_THREAD,
        Layout::Claims => cfg.claim_wave.max(1),
    };
    let mut sites: Vec<T::Site> = seeds.iter().map(|s| s.0).collect();
    // the priorities are not read again: free the seeds before the waves allocate
    drop(seeds);
    let mut out = RoundOut {
        sites: sites.len(),
        windows: 0,
        proposed: 0,
        spliced: 0,
        conflicts: 0,
        cycles: 0,
        refused_at_splice: 0,
        dirty: Vec::new(),
    };
    let track = g.seeding() == Seeding::DirtyAfterFirst;
    let mut edits = Edits::default();
    let mut lost: Vec<T::Site> = Vec::new();
    let in_place = target.splices_in_place();
    let mut index = ClaimIndex::new();
    let mut done = 0usize;
    // One span of each phase for the round, made at its first wave and entered once per wave:
    // a phase per wave would be one event pair per wave (millions on a large design).
    let mut rewrite_phase: Option<PhaseSpan> = None;
    let mut check_phase: Option<PhaseSpan> = None;
    while done < sites.len() {
        let end = (done + per_wave).min(sites.len());
        let chunk = &sites[done..end];
        let made = target.prepare(done, chunk)?;
        let wave: Vec<(T::Site, T::Window)> = chunk
            .iter()
            .copied()
            .zip(made)
            .filter_map(|(s, w)| w.map(|w| (s, w)))
            .collect();
        done = end;
        // A target that edits its live state in splices: the windows of a wave are made from
        // the state at its start, so only they can conflict, and an earlier wave is in the
        // state they read. Else the claims of the whole round stand.
        if in_place {
            index = ClaimIndex::new();
        }
        // The sites of this wave that lost a claim: retried in a later wave of this round.
        let mut retry: Vec<T::Site> = Vec::new();
        if wave.is_empty() {
            continue;
        }
        out.windows += wave.len();
        let proposals = propose(g, &*target, live, &mut rewrite_phase, &wave)?;
        out.proposed += proposals.iter().flatten().count();
        let order = resolution_order(layout, &wave, &proposals);
        let mut proposals = proposals;
        let mut spliced: Vec<(usize, T::Spliced)> = Vec::new();
        for k in order {
            let Some(prop) = proposals[k].take() else {
                continue;
            };
            let (site, win) = &wave[prop.at];
            if layout == Layout::Claims {
                let mut fp = Footprint::default();
                g.footprint(win, &prop.replacement, &mut fp);
                fp.normalise();
                if index.conflicts(&fp) {
                    out.conflicts += 1;
                    if in_place {
                        retry.push(*site);
                    } else {
                        lost.push(*site);
                    }
                    continue;
                }
                if target.closes_cycle(win, &prop.replacement) {
                    out.cycles += 1;
                    lost.push(*site);
                    continue;
                }
                index.accept(&fp);
            }
            if let Some(done_splice) = target.splice(win, prop.replacement)? {
                if track {
                    target.edits(&done_splice, &mut edits);
                }
                spliced.push((prop.at, done_splice));
            } else {
                // Refused at the splice (what it read has changed): the site is seen again in
                // the next round, from the state the splices left.
                out.refused_at_splice += 1;
                lost.push(*site);
            }
        }
        out.spliced += spliced.len();
        // Every wave retires its first proposal for good (it is spliced, refused at the splice,
        // or dropped for a cycle) and a retried site is the only one that comes back, so the
        // queue ends without a cap.
        sites.extend(retry);
        if g.checks() && !spliced.is_empty() {
            let phase = check_phase.get_or_insert_with(|| live.phase_span(g.phases().check));
            check_wave(g, phase, &wave, &spliced)?;
        }
    }
    target.end_round()?;
    if track {
        out.dirty = next_sites(target, g.levels(), &edits, lost);
    }
    Ok(out)
}

/// The sites of the next round: the dirty walk over the edits of the round, and the sites that
/// were dropped, ascending.
fn next_sites<T: Target>(target: &T, k: u32, edits: &Edits, lost: Vec<T::Site>) -> Vec<T::Site> {
    let nodes = dirty_nodes(edits, k, &mut |node, out_buf| {
        target.readers(node, out_buf);
    });
    let mut next: Vec<T::Site> = nodes
        .into_iter()
        .filter_map(|node| target.site_of(node))
        .collect();
    next.extend(lost);
    next.sort_unstable();
    next.dedup();
    next
}

/// The check of the splices of a wave, in parallel, in the phase `check`.
fn check_wave<T: Target + Sync, G: Generator<T>>(
    g: &G,
    phase: &PhaseSpan,
    wave: &[(T::Site, T::Window)],
    spliced: &[(usize, T::Spliced)],
) -> Result<(), Fail> {
    let _check = phase.enter();
    try_map(spliced, |_, (at, s)| g.check(&wave[*at].1, s))
        .map(|_| ())
        .map_err(|d| vec![d])
}

/// The replacements of a wave, in parallel, aligned with the wave.
fn propose<T: Target + Sync, G: Generator<T>>(
    g: &G,
    t: &T,
    live: &Live,
    phase: &mut Option<PhaseSpan>,
    wave: &[(T::Site, T::Window)],
) -> Result<Vec<Option<Proposal<T>>>, Fail> {
    let _rewrite = phase
        .get_or_insert_with(|| live.phase_span(g.phases().rewrite))
        .enter();
    let made = try_map(wave, |_, (_, w)| g.rewrite(t, w)).map_err(|d| vec![d])?;
    Ok(made
        .into_iter()
        .enumerate()
        .map(|(at, m)| {
            m.map(|(replacement, gain)| Proposal {
                at,
                gain,
                replacement,
            })
        })
        .collect())
}

/// The order the proposals of a wave are applied in: the order of the wave under `Disjoint`,
/// `(gain descending, site)` under `Claims`. The indices are those of `proposals`.
fn resolution_order<T: Target>(
    layout: Layout,
    wave: &[(T::Site, T::Window)],
    proposals: &[Option<Proposal<T>>],
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..proposals.len()).collect();
    if layout == Layout::Claims {
        order.sort_by(|&a, &b| {
            let ga = proposals[a].as_ref().map(|p| p.gain);
            let gb = proposals[b].as_ref().map(|p| p.gain);
            gb.cmp(&ga).then(wave[a].0.cmp(&wave[b].0))
        });
    }
    order
}
