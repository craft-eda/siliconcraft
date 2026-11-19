//! One pass over the values of the file for a list of signals.
//!
//! A pass calls back for every change of the signals asked for, with the time, the position of
//! the signal in the list and one byte per bit (0, 1, 2 for X, 3 for Z, least significant bit
//! first). It never holds more than the value being delivered. A callback stops the pass early
//! with [`Flow::Stop`]. A VCD is read by the reader of this crate (`vcd`), an FST by the library
//! `wellen`; the FST path owns its reader and its copy of the header in every pass.

use sc_api::diag::Diagnostic;
use wellen::stream::{Filter, StreamError};
use wellen::{SignalRef, SignalValueRef};

use crate::codes::{WAV0104, WAV0123, WAV0138};
use crate::vcd::body::{self, Sink};
use crate::wave::{Format, Wave, guard, load_options, wellen_error};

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

impl State {
    /// The state of a byte of a delivered value (0 to 3).
    #[inline]
    pub(crate) fn of(b: u8) -> Self {
        match b {
            0 => State::Zero,
            1 => State::One,
            2 => State::X,
            _ => State::Z,
        }
    }
}

/// The state of a bit of the FST library, and whether it is one of the other states of a nine
/// state signal (those are mapped to X).
#[inline]
fn state_of(bit: u8) -> (u8, bool) {
    match bit {
        0..=3 => (bit, false),
        _ => (2, true),
    }
}

/// What a pass found besides the values.
#[derive(Debug, Default)]
pub(crate) struct PassOut {
    /// Values of the other states of a nine state signal (FST only), and the first signal.
    pub other: u64,
    pub first_other: Option<u32>,
    /// Notes about the file (a VCD: codes that no variable declares).
    pub diagnostics: Vec<Diagnostic>,
}

/// The diagnostic for value changes of undeclared codes.
pub(crate) fn undeclared_note(count: u64, first: &[String]) -> Option<Diagnostic> {
    (count > 0).then(|| {
        Diagnostic::new(
            WAV0138,
            format!(
                "{count} value changes have identifier codes that no variable declares, first: {}",
                first
                    .iter()
                    .map(|c| format!("`{c}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
    })
}

/// The sink of a pass over a VCD.
struct PassSink<'a, F> {
    slots: &'a [u32],
    t: u64,
    f: F,
}

impl<F: FnMut(u64, usize, &[u8]) -> Flow> Sink for PassSink<'_, F> {
    fn time(&mut self, t: u64) -> Flow {
        self.t = t;
        Flow::Continue
    }

    fn change(&mut self, sig: u32, states: &[u8]) -> Flow {
        match self.slots[sig as usize] {
            u32::MAX => Flow::Continue,
            slot => (self.f)(self.t, slot as usize, states),
        }
    }
}

impl Wave {
    /// Runs one pass over the signals `signals` (indices in the file, any order). `f` is called
    /// with the time, the position of the signal in `signals` and the value.
    pub(crate) fn pass(
        &self,
        signals: &[u32],
        f: impl FnMut(u64, usize, &[u8]) -> Flow,
    ) -> Result<PassOut, Diagnostic> {
        if signals.is_empty() {
            return Ok(PassOut::default());
        }
        match self.format() {
            Format::Vcd => self.vcd_pass(signals, f),
            Format::Fst => self.fst_pass(signals, f),
        }
    }

    fn vcd_pass(
        &self,
        signals: &[u32],
        f: impl FnMut(u64, usize, &[u8]) -> Flow,
    ) -> Result<PassOut, Diagnostic> {
        let v = self.vcd_info();
        // One slot per signal of the file: 4 bytes per declared code, never by a code value.
        let mut slots = vec![u32::MAX; v.sigs.len()];
        for (i, &s) in signals.iter().enumerate() {
            if let Some(x) = slots.get_mut(s as usize) {
                *x = u32::try_from(i).unwrap_or(u32::MAX);
            }
        }
        let mut sink = PassSink {
            slots: &slots,
            t: 0,
            f,
        };
        let info = body::scan(
            &self.src,
            &v.ids,
            &v.sigs,
            v.body_offset,
            v.len,
            true,
            &mut sink,
        )?;
        if !info.errors.is_empty() {
            return Err(crate::wave::errors_of(
                info.errors,
                info.more_errors,
                &self.src.name(),
            ));
        }
        let mut out = PassOut::default();
        out.diagnostics
            .extend(undeclared_note(info.undeclared, &info.undeclared_first));
        Ok(out)
    }

    fn fst_pass(
        &self,
        signals: &[u32],
        mut f: impl FnMut(u64, usize, &[u8]) -> Flow,
    ) -> Result<PassOut, Diagnostic> {
        let first = self.signal_name(signals[0]);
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
        let mut out = PassOut::default();
        let mut scratch: Vec<u8> = Vec::new();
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
                scratch.clear();
                for bit in bv.iter_lsb_to_msb() {
                    let (s, other) = state_of(u8::from(bit));
                    if other {
                        out.other += 1;
                        out.first_other =
                            Some(out.first_other.map_or(signals[at], |x| x.min(signals[at])));
                    }
                    scratch.push(s);
                }
                match f(t, at, &scratch) {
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
            Ok(_) => Ok(out),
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
