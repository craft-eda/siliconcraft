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
//! - The cache has `SHAPE_CACHE` entries per thread (about 2 MB), so the memory is bounded by the
//!   threads times that, and it is made on first use.

use std::cell::RefCell;

use super::ceff::progress;
use super::pi::Pi;
use super::shape::Shape;
use super::wave::{hold_resistance, solve};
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

type Entry = Option<(Key, Option<(f64, Shape)>)>;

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

/// The slew and the driving-point waveform of arc `rec` for output edge `rf`, input slew
/// `in_slew` and load `pi`: the waveform solve with the shape of its result and its hold
/// resistance. `None` when the arc has no waveform, the solve fails or the hold resistance is not
/// usable. Solved once for each key on a thread.
#[must_use]
pub fn arc_shape(
    lib: &PackedLib,
    rec: &ArcRec,
    thr: &PinThr,
    rf: Rf,
    in_slew: f64,
    pi: Pi,
) -> Option<(f64, Shape)> {
    let wave = rec.wave[rf.idx()].as_ref()?;
    let fr = progress(thr, rf);
    let key = Key([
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
    ]);
    let i = key.slot();
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_empty() {
            c.resize(SHAPE_CACHE, None);
        }
        if let Some((k, v)) = c[i]
            && k == key
        {
            return v;
        }
        #[cfg(test)]
        SOLVES.with(|n| n.set(n.get() + 1));
        let v = solve_once(lib, rec, thr, rf, in_slew, pi);
        c[i] = Some((key, v));
        v
    })
}

fn solve_once(
    lib: &PackedLib,
    rec: &ArcRec,
    thr: &PinThr,
    rf: Rf,
    in_slew: f64,
    pi: Pi,
) -> Option<(f64, Shape)> {
    let solved = solve(lib, rec, thr, rf, in_slew, pi).ok()?;
    let hold = hold_resistance(lib, rec, rf, in_slew, &solved)?;
    Some((solved.anchored_slew(), Shape::of(&solved, hold)?))
}

#[cfg(test)]
#[path = "shape_cache_tests.rs"]
mod tests;
