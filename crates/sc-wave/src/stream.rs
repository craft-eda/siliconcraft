//! One pass over the values of the file for a list of signals.
//!
//! A pass opens the file again (so a pass owns its reader and its copy of the header), asks the
//! reader library for the changes of the given signals only and calls back for every change of
//! a bit vector with its time and its bits. The pass never holds more than the value being
//! delivered. A callback stops the pass early with [`Flow::Stop`].

use sc_api::diag::Diagnostic;
use wellen::stream::{Filter, StreamError};
use wellen::{BitVecRef, SignalRef, SignalValueRef};

use crate::codes::{WAV0104, WAV0123};
use crate::wave::{Wave, guard, load_options, wellen_error};

/// What a callback tells the pass.
pub(crate) enum Flow {
    /// Go on.
    Continue,
    /// Stop reading: nothing later is needed.
    Stop,
}

/// The state of one bit of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum State {
    Zero = 0,
    One = 1,
    X = 2,
    Z = 3,
    /// Not yet given.
    Unset = 4,
}

/// The state of a bit of the reader library, and whether it is one of the other states of a
/// nine state signal (those are mapped to X).
#[inline]
pub(crate) fn state_of(bit: u8) -> (State, bool) {
    match bit {
        0 => (State::Zero, false),
        1 => (State::One, false),
        2 => (State::X, false),
        3 => (State::Z, false),
        _ => (State::X, true),
    }
}

impl Wave {
    /// Runs one pass over the signals `signals` (indices in the file, any order). `f` is called
    /// with the time, the position of the signal in `signals` and the value. `first` names the
    /// first signal in a failure message.
    pub(crate) fn pass(
        &self,
        signals: &[u32],
        mut f: impl FnMut(u64, usize, BitVecRef<'_>) -> Flow,
    ) -> Result<(), Diagnostic> {
        if signals.is_empty() {
            return Ok(());
        }
        let first = self.signal_name(signals[0]);
        // A dense table from the index of a signal in the file to its position in `signals`
        // (a pass owns one: 4 bytes per signal of the file up to the largest asked for).
        let max = signals.iter().copied().max().unwrap_or(0) as usize;
        let mut slot: Vec<u32> = vec![u32::MAX; max + 1];
        for (i, &s) in signals.iter().enumerate() {
            slot[s as usize] = u32::try_from(i).unwrap_or(u32::MAX);
        }
        let mut sorted: Vec<SignalRef> = signals
            .iter()
            .filter_map(|&s| SignalRef::from_index(s as usize))
            .collect();
        sorted.sort();
        let mut kind_error = false;
        let failure = |what: &str| {
            Diagnostic::new(
                WAV0104,
                format!(
                    "{what} in {} while reading {} signals, the first is {first}",
                    self.path.display(),
                    signals.len()
                ),
            )
        };
        let result = guard("the values", || {
            let mut stream = wellen::stream::read_from_file(&self.path, &load_options())
                .map_err(|e| wellen_error(WAV0104, &e))?;
            let r = stream.stream_changes::<()>(Filter::include_signals(&sorted), |t, s, v| {
                let at = match slot.get(s.index()) {
                    Some(&i) if i != u32::MAX => i as usize,
                    _ => return Ok(()),
                };
                let SignalValueRef::BitVec(bv) = v else {
                    kind_error = true;
                    return Err(());
                };
                match f(t, at, bv) {
                    Flow::Continue => Ok(()),
                    Flow::Stop => Err(()),
                }
            });
            match r {
                Ok(()) => Ok(false),
                Err(StreamError::Callback(())) => Ok(true),
                Err(StreamError::Wellen(e)) => Err(wellen_error(WAV0104, &e)),
            }
        })?;
        match result {
            Ok(_) | Err(_) if kind_error => Err(Diagnostic::new(
                WAV0123,
                format!("a value of the wrong kind in {}", self.path.display()),
            )),
            Ok(_) => Ok(()),
            Err(mut d) => {
                d.message = format!("{}; {}", d.message, failure("failure").message);
                Err(d)
            }
        }
    }

    /// The name of the first variable that has `signal`, for messages.
    pub(crate) fn signal_name(&self, signal: u32) -> String {
        self.vars()
            .iter()
            .position(|v| v.signal() == signal)
            .map_or_else(|| format!("signal {signal}"), |v| self.full_file_name(v))
    }
}
