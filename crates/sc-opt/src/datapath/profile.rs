//! The candidates built for the arrival profile of a region: the prefix graphs of
//! `sc_synth::prefix_profile` (the bottom-up enumeration of Roy et al. \[@roy14adder\] with the
//! levels of Held and Spirkl \[@heldspirkl14\]) for the arrival of each operand bit in the
//! estimate.
//!
//! Only a region that misses a required time with every candidate of the catalogue gets them
//! ([`misses`]): a region that meets its times takes the smallest candidate that does, and the
//! enumeration costs far more than the rank of a catalogue graph. The graphs depend on the
//! arrival levels alone (the arrival of each position above the earliest one, in levels of
//! [`unit`]), so regions with equal levels share one enumeration.
//!
//! Cost and order: the levels of the regions are read serially (sized by the operands), the
//! enumerations run one task for each distinct level vector, by cost, and their results are in
//! the order of the first region of each vector, so the graphs and their order are the same at
//! any thread count. An enumeration keeps at most `KEEP` graphs of each size within `EPSILON`
//! of the least for a width (about 40 bytes a stored graph) plus its working wave, so the peak
//! memory is the threads times `KEEP * (EPSILON + 1)` stored graphs and one wave.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_db::LibSet;
use craft_kernel::Env;
use sc_synth::adders::{dead_low_bits, serial_step};
use sc_synth::datapath::AdderSite;
use sc_synth::prefix::PrefixGraph;
use sc_synth::prefix_profile::{
    Bounds, EPSILON, GateDelays, KEEP, LO_STEP, OFFERED, ProfileFault, arrival_levels,
    profile_graphs,
};
use sc_synth::timing::NoWire;
use sc_synth::{CellLine, CutRank, Fs, MapOpts, MatchDelay as _, MatchLib, RegionRun, Relax};
use sc_timing::TimingKnobs;

use super::trial::Times;
use crate::codes::ADDER_PROFILE_NO_MODEL;
use crate::hooks::{DatapathFault, armed};

/// The least live positions of a region that gets graphs of its profile: below it every graph of
/// least depth is in the catalogue.
pub(super) const MIN_POSITIONS: usize = 4;

/// The most cells that read one cell of a graph of the profile (the graphs are also built for
/// its halves down to 2): the smaller of the two bounds of the profile enumeration.
const FANOUT: usize = 8;

/// The level bounds above the least feasible one that graphs are built for.
const EXTRA_LEVELS: u32 = 1;

/// The faults of the tests, read once on the thread of the caller.
#[derive(Copy, Clone, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one independent switch for each fault hook of the pass"
)]
pub(super) struct Faults {
    /// The corners of the taxonomy are not added to the candidates (`datapath.no_corners`).
    pub(super) no_corners: bool,
    /// A region that meets its required times gets graphs of its profile too
    /// (`datapath.profile_for_met`).
    pub(super) for_met: bool,
    /// The graphs are built for equal arrivals (`datapath.profile_ignores_arrivals`).
    pub(super) ignore_arrivals: bool,
    /// A region above `datapath.profile_max_width` gets graphs of its profile too
    /// (`datapath.profile_any_width`).
    pub(super) any_width: bool,
    /// The serial adder is no candidate (`datapath.no_serial`).
    pub(super) no_serial: bool,
    /// The margin of the serial adder is read as 0 (`datapath.serial_no_margin`).
    pub(super) serial_no_margin: bool,
    /// A serial adder behind regions that move to a slower adder is not charged their cost
    /// (`datapath.serial_chains_free`).
    pub(super) serial_chains_free: bool,
    /// The serial adder is taken whatever area it saves (`datapath.serial_any_gain`).
    pub(super) serial_any_gain: bool,
    /// The slack a region keeps with the serial adder is its rank alone
    /// (`datapath.serial_judge_no_margin`).
    pub(super) serial_judge_no_margin: bool,
    /// With no clock period the serial adder is a candidate with the margin 0
    /// (`datapath.serial_without_period`).
    pub(super) serial_without_period: bool,
    /// The operand bits that have a role are read as the positions from 0
    /// (`datapath.pruned_operands_packed`).
    pub(super) pruned_packed: bool,
    /// The gates a region lends are removed with it (`datapath.shared_gates_killed`).
    pub(super) shared_killed: bool,
    /// The check of a rebuilt region reads its foreign gates as free inputs
    /// (`datapath.shared_check_blind`).
    pub(super) shared_check_blind: bool,
    /// The least gain of the serial adder is taken of the area of the whole adder
    /// (`datapath.shared_full_area`).
    pub(super) shared_full_area: bool,
}

impl Faults {
    /// The faults armed on this thread.
    pub(super) fn current() -> Faults {
        Faults {
            no_corners: armed(DatapathFault::NoCorners),
            for_met: armed(DatapathFault::ProfileForMet),
            ignore_arrivals: armed(DatapathFault::ProfileIgnoresArrivals),
            any_width: armed(DatapathFault::ProfileAnyWidth),
            no_serial: armed(DatapathFault::NoSerial),
            serial_no_margin: armed(DatapathFault::SerialNoMargin),
            serial_chains_free: armed(DatapathFault::SerialChainsFree),
            serial_any_gain: armed(DatapathFault::SerialAnyGain),
            serial_judge_no_margin: armed(DatapathFault::SerialJudgeNoMargin),
            serial_without_period: armed(DatapathFault::SerialWithoutPeriod),
            pruned_packed: armed(DatapathFault::PrunedOperandsPacked),
            shared_killed: armed(DatapathFault::SharedGatesKilled),
            shared_check_blind: armed(DatapathFault::SharedCheckBlind),
            shared_full_area: armed(DatapathFault::SharedFullArea),
        }
    }
}

/// Whether a region misses a required time with every candidate that was ranked (and one was).
pub(super) fn misses(ranks: &[Option<(Fs, f64)>]) -> bool {
    let mut any = false;
    for r in ranks.iter().flatten() {
        if r.0 >= 0 {
            return false;
        }
        any = true;
    }
    any
}

/// The graphs of the regions asked for: `sets[of_site[i]]` are the graphs of the `i`-th region.
#[derive(Debug, Default)]
pub(super) struct Made {
    /// The graphs of each distinct level vector, in the order of its first region.
    pub(super) sets: Vec<Vec<Arc<PrefixGraph>>>,
    /// The set of each region asked for.
    pub(super) of_site: Vec<usize>,
}

/// The arrival of each live position of `site` above its earliest one, in fs: the carry-in when
/// it is a signal, then the later operand of each bit above the dead low bits. A constant has no
/// arrival and counts as the earliest signal.
fn arrivals(site: &AdderSite, t: &Times) -> Vec<u64> {
    let at = |l: craft_bit::Lit| {
        (l.node().raw() != 0).then(|| t.arrive.get(&l.node().raw()).copied().unwrap_or(0))
    };
    let skip = dead_low_bits(&site.a, &site.b, site.cin);
    let mut v: Vec<Option<Fs>> = Vec::with_capacity(site.live());
    if site.cin != craft_bit::Lit::FALSE {
        v.push(at(site.cin));
    }
    for (x, y) in site.a.iter().zip(&site.b).skip(skip) {
        v.push(match (at(*x), at(*y)) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        });
    }
    let first = v.iter().flatten().copied().min().unwrap_or(0);
    v.into_iter()
        .map(|x| u64::try_from(x.unwrap_or(first) - first).unwrap_or(0))
        .collect()
}

/// The time of one level of the enumeration in the kit (fs) and the gate delays of its model, as the
/// profile selection takes them: the cell line of the flow at its gain, no wire, and the
/// serial step of the cover over the levels of a low operand. `Err` names what the library
/// lacks: an AND and an XOR cell, or a serial step that is positive.
fn model(
    libs: &LibSet,
    lib: &MatchLib,
    opts: &MapOpts,
    tk: &TimingKnobs,
) -> Result<Result<(GateDelays, u64), &'static str>, Diagnostic> {
    let line = CellLine::gain(libs, lib, tk);
    let pin = |c, p| {
        line.pin_delay(c, p, 0.0)
            .and_then(|x| u64::try_from(x).ok())
    };
    let c_ref = line.c_ref_ff();
    let load = |c, n: usize| {
        let pins = f64::from(u32::try_from(n).unwrap_or(u32::MAX));
        u64::try_from(line.fanout_delay(pins * c_ref, c)).unwrap_or(0)
    };
    let Some(gd) = GateDelays::from_lib(lib, &pin, &load) else {
        return Ok(Err("it has no AND and XOR cell of two inputs"));
    };
    let wire = NoWire;
    let run = RegionRun {
        model: &line,
        wire: &wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: Relax::PerOutput,
        groups: opts.multi_output,
        group_margin: None,
    };
    let step = serial_step((lib, opts, &run))?;
    let unit = step / u64::from(LO_STEP);
    Ok(if unit > 0 {
        Ok((gd, unit))
    } else {
        Err("a ripple adder of 32 bits covered with it is no slower than one of 16")
    })
}

/// The graphs of the arrival profile of each region of `wanted` (indices into `sites`), from the
/// arrivals of the estimate `times`. `kit` is the library set, the usable cells, the map options
/// and the timing knobs of the step. A kit that gives no model is the note `OPT0154` and no graph.
///
/// # Errors
/// The errors of the serial step of the kit (`sc_synth::adders::serial_step`) and a stopped job.
pub(super) fn graphs(
    env: &mut Env,
    kit: (&LibSet, &MatchLib, &MapOpts, &TimingKnobs),
    sites: &[AdderSite],
    times: &[Times],
    wanted: &[usize],
    faults: Faults,
) -> Result<Made, Diagnostic> {
    if wanted.is_empty() {
        return Ok(Made::default());
    }
    env.job.check()?;
    let (libs, lib, opts, tk) = kit;
    let (gd, unit) = match model(libs, lib, opts, tk)? {
        Ok(m) => m,
        Err(why) => {
            env.emit(Diagnostic::new(
                ADDER_PROFILE_NO_MODEL,
                format!(
                    "{} adder regions miss a required time with every candidate and get no graph of their arrival profile: the usable library gives no model of a prefix cell, {why}",
                    wanted.len()
                ),
            ));
            return Ok(Made {
                sets: vec![Vec::new()],
                of_site: vec![0; wanted.len()],
            });
        }
    };
    // The levels of each region, and the distinct level vectors in the order of their first
    // region.
    let mut set_of: BTreeMap<Vec<u32>, usize> = BTreeMap::new();
    let mut keys: Vec<Vec<u32>> = Vec::new();
    let mut of_site: Vec<usize> = Vec::with_capacity(wanted.len());
    for &k in wanted {
        let levels = arrival_levels(&arrivals(&sites[k], &times[k]), unit);
        let n = keys.len();
        let set = *set_of.entry(levels).or_insert_with_key(|l| {
            keys.push(l.clone());
            n
        });
        of_site.push(set);
    }
    let bounds = Bounds {
        delays: &gd,
        fanout: FANOUT,
        unit,
        required: None,
        extra_levels: EXTRA_LEVELS,
        epsilon: EPSILON,
        keep: KEEP,
        offered: OFFERED,
        fault: if faults.ignore_arrivals {
            ProfileFault::IgnoreProfile
        } else {
            ProfileFault::None
        },
    };
    let sets = craft_kernel::try_map_costed(
        &keys,
        |l| (l.len() * l.len()) as u64,
        |_, levels| {
            // The arrivals as the levels give them, so the graphs are a function of the levels.
            let arrive: Vec<u64> = levels.iter().map(|&l| u64::from(l) * unit).collect();
            Ok(profile_graphs(&arrive, &bounds)
                .into_iter()
                .map(Arc::new)
                .collect::<Vec<_>>())
        },
    )?;
    Ok(Made { sets, of_site })
}

#[cfg(test)]
mod tests {
    use super::misses;
    use sc_synth::FS_INF;

    #[test]
    fn a_region_misses_only_when_every_ranked_candidate_does() {
        assert!(misses(&[Some((-5, 1.0)), None, Some((-1, 2.0))]));
        assert!(!misses(&[Some((-5, 1.0)), Some((0, 2.0))]));
        // No constraint: the slack is infinite, nothing misses.
        assert!(!misses(&[Some((FS_INF, 1.0))]));
        // Nothing ranked: nothing is known to miss.
        assert!(!misses(&[None]));
        assert!(!misses(&[]));
    }
}
