//! One pass over the values of the file for a list of signals.
//!
//! A pass calls back for every change of the signals asked for, with the time, the position of
//! the signal in the list and one byte per bit (0, 1, 2 for X, 3 for Z, least significant bit
//! first). It never holds more than the value being delivered. A callback stops the pass early
//! with [`Flow::Stop`]. A VCD is read by the reader of this crate (`vcd`), an FST by `fst`.
//! A pass also reports when the dump went off (`$dumpoff`, a blackout of an FST) and on.

use sc_api::diag::Diagnostic;

use crate::codes::WAV0138;
use crate::vcd::body::{self, Sink};
use crate::wave::{Format, Wave};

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

/// What a pass hands its callback.
pub(crate) enum Ev<'a> {
    /// A signal of the pass changed: its position in the list of the pass and one state per
    /// bit.
    Change { slot: usize, states: &'a [u8] },
    /// The dump went off: the values from here on are not given until the dump is on again.
    Off,
    /// The dump went on.
    On,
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

impl<F: FnMut(u64, Ev<'_>) -> Flow> Sink for PassSink<'_, F> {
    fn time(&mut self, t: u64) -> Flow {
        self.t = t;
        Flow::Continue
    }

    fn change(&mut self, sig: u32, states: &[u8]) -> Flow {
        match self.slots[sig as usize] {
            u32::MAX => Flow::Continue,
            slot => (self.f)(
                self.t,
                Ev::Change {
                    slot: slot as usize,
                    states,
                },
            ),
        }
    }

    fn dump(&mut self, off: bool, t: u64) -> Flow {
        (self.f)(t, if off { Ev::Off } else { Ev::On })
    }
}

impl Wave {
    /// Runs one pass over the signals `signals` (indices in the file, each once, any order).
    /// `f` is called with the time and the event: a change with the position of the signal in
    /// `signals` and its value, or a change of the dump.
    pub(crate) fn pass(
        &self,
        signals: &[u32],
        f: impl FnMut(u64, Ev<'_>) -> Flow,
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
        f: impl FnMut(u64, Ev<'_>) -> Flow,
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

    /// The name of the first variable that has `signal`, for messages.
    pub(crate) fn signal_name(&self, signal: u32) -> String {
        self.vars()
            .iter()
            .position(|v| v.signal() == signal)
            .map_or_else(|| format!("signal {signal}"), |v| self.full_file_name(v))
    }
}
