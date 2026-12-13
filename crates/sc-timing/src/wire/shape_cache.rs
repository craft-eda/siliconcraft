//! The driving-point waveform of one arc on one pi, solved once for all the sinks of a net.
//!
//! The sinks of a net are timed one at a time, each asking for the shape of the same driver arcs
//! at the same merged slew on the same pi. The solve ([`super::wave::solve`], the hold resistance
//! and [`Shape::of`]) is the cost of the driver, not of a sink, so its result is kept in a
//! per-thread direct-mapped cache, as the driver side of the sink rule is
//! (`wire::sink::driver_cached`).
//!
//! - The key holds every input by value: the library (`LibId`) and the record of
//!   the waveform in it, the edge, the input slew, the pi, and the thresholds and derate of the
//!   driver pin. The result is a pure function of the key, so a hit gives the bits of a fresh
//!   solve, at any thread count and in any order. A failure is cached as well.
//! - The delay of the driver (`cell_hop_with`, through [`arc_solve`]) and the shape of its sinks
//!   are one solve: the entry holds the solve and, once asked, the shape read from it.
//! - The cache has `SHAPE_CACHE` entries per thread (an entry is the key, the solve and the shape,
//!   under 4 MB in all), so the memory is bounded by the threads times that, and it is made on
//!   first use.

use std::cell::RefCell;

use super::ceff::progress;
use super::pi::Pi;
use super::shape::Shape;
use super::wave::{Solved, WaveFail, hold_resistance, solve};
use crate::delay::{ArcRec, PackedLib, PinThr};
use crate::types::Rf;

/// Entries of the per-thread cache (direct mapped).
pub const SHAPE_CACHE: usize = 4096;

/// What a result depends on, by bits.
#[derive(Clone, Copy, PartialEq)]
struct Key([u64; 11]);

impl Key {
    fn slot(&self) -> usize {
        let h = self.0.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, w| {
            (h ^ w).wrapping_mul(0x0100_0000_01b3).rotate_left(23)
        });
        usize::try_from(h % SHAPE_CACHE as u64).unwrap_or(0)
    }
}

/// What a key holds: the solve (or why it failed) and, once a sink has asked, the shape read from
/// it.
#[derive(Clone, Copy)]
struct Cached {
    solved: Result<Solved, WaveFail>,
    /// Whether a sink has asked for the shape; `shape` is then its answer.
    shaped: bool,
    shape: Option<(f64, Shape)>,
}

type Entry = Option<(Key, Cached)>;

thread_local! {
    static CACHE: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    /// The solves this thread made, for the tests.
    #[cfg(test)]
    static SOLVES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The solves this thread made so far.
#[cfg(test)]
pub(crate) fn solves() -> u64 {
    SOLVES.with(std::cell::Cell::get)
}

/// Empties the cache of this thread, for the tests.
#[cfg(test)]
pub(crate) fn clear() {
    CACHE.with(|c| c.borrow_mut().clear());
}

/// The key of an arc solve, or `None` when the arc has no waveform for the edge (no entry).
fn key_of(
    lib: &PackedLib,
    rec: &ArcRec,
    thr: &PinThr,
    rf: Rf,
    in_slew: f64,
    pi: Pi,
) -> Option<Key> {
    let wave = rec.wave[rf.idx()].as_ref()?;
    let fr = progress(thr, rf);
    Some(Key([
        lib.id.0,
        u64::from(wave.t),
        rf.idx() as u64,
        in_slew.to_bits(),
        pi.r.to_bits(),
        pi.c1.to_bits(),
        pi.c2.to_bits(),
        fr.lo.to_bits(),
        fr.out.to_bits(),
        fr.hi.to_bits(),
        thr.derate.to_bits(),
    ]))
}

/// Runs `f` on the entry of `key`, solved first when the entry is not there.
fn with_entry<R>(
    key: Key,
    solve_it: impl FnOnce() -> Result<Solved, WaveFail>,
    f: impl FnOnce(&mut Cached) -> R,
) -> R {
    let i = key.slot();
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_empty() {
            c.resize(SHAPE_CACHE, None);
        }
        if !matches!(&c[i], Some((k, _)) if *k == key) {
            #[cfg(test)]
            SOLVES.with(|n| n.set(n.get() + 1));
            c[i] = Some((
                key,
                Cached {
                    solved: solve_it(),
                    shaped: false,
                    shape: None,
                },
            ));
        }
        match &mut c[i] {
            Some((_, e)) => f(e),
            None => unreachable!("the entry was just made"),
        }
    })
}

/// The waveform solve of arc `rec` for output edge `rf`, input slew `in_slew` and load `pi`, kept
/// for the key: the delay of the driver and the shape its sinks see read one solve. The result is
/// the bits of [`solve`].
///
/// # Errors
/// [`WaveFail`] as [`solve`] gives it; an arc with no waveform for the edge is
/// [`WaveFail::NoWave`] and has no entry.
pub fn arc_solve(
    lib: &PackedLib,
    rec: &ArcRec,
    thr: &PinThr,
    rf: Rf,
    in_slew: f64,
    pi: Pi,
) -> Result<Solved, WaveFail> {
    let Some(key) = key_of(lib, rec, thr, rf, in_slew, pi) else {
        return Err(WaveFail::NoWave);
    };
    with_entry(key, || solve(lib, rec, thr, rf, in_slew, pi), |e| e.solved)
}

/// The slew and the driving-point waveform of arc `rec` for output edge `rf`, input slew
/// `in_slew` and load `pi`: the waveform solve with the shape of its result and its hold
/// resistance. `None` when the arc has no waveform, the solve fails or the hold resistance is not
/// usable. Solved once for each key on a thread, shared with [`arc_solve`].
#[must_use]
pub fn arc_shape(
    lib: &PackedLib,
    rec: &ArcRec,
    thr: &PinThr,
    rf: Rf,
    in_slew: f64,
    pi: Pi,
) -> Option<(f64, Shape)> {
    let key = key_of(lib, rec, thr, rf, in_slew, pi)?;
    with_entry(
        key,
        || solve(lib, rec, thr, rf, in_slew, pi),
        |e| {
            let Ok(solved) = e.solved else {
                return None;
            };
            if !e.shaped {
                e.shape = shape_of(lib, rec, rf, in_slew, &solved);
                e.shaped = true;
            }
            e.shape
        },
    )
}

fn shape_of(
    lib: &PackedLib,
    rec: &ArcRec,
    rf: Rf,
    in_slew: f64,
    solved: &Solved,
) -> Option<(f64, Shape)> {
    let hold = hold_resistance(lib, rec, rf, in_slew, solved)?;
    Some((solved.anchored_slew(), Shape::of(solved, hold)?))
}

/// A fresh solve with its shape, for the tests.
#[cfg(test)]
fn solve_once(
    lib: &PackedLib,
    rec: &ArcRec,
    thr: &PinThr,
    rf: Rf,
    in_slew: f64,
    pi: Pi,
) -> Option<(f64, Shape)> {
    let solved = solve(lib, rec, thr, rf, in_slew, pi).ok()?;
    shape_of(lib, rec, rf, in_slew, &solved)
}

#[cfg(test)]
#[path = "shape_cache_tests.rs"]
mod tests;
