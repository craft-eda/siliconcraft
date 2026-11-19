//! Sampling: the value of signals at the edges of a clock, in blocks of words per bit.
//!
//! For the replay of a trace. A sample at an edge at time `t` holds the value each bit had
//! just before `t`, the value a flop captures: a change at `t` itself is not in it. A bit
//! without a value yet, or at X or Z, has its bit set in the unknown plane and clear in the
//! value plane.
//!
//! # Memory and parallelism
//!
//! One call is one pass over the file. The cycles are in order, so the pass is serial (the
//! parse of a VCD is serial in any case, and the scan of the time stamps runs after it); a caller with many signals splits them over several
//! calls on its own threads, each with the same clock, and gets the same cycles in each. A
//! call keeps 10 bytes of state per bit of the pass (current value, value before the last change,
//! time of the last change), 4 bytes per sampled bit to find it, and one block of
//! `2 * bits * words` words, so its peak is `bits * (14 + 16 * words)` bytes plus one copy of
//! the header.

use sc_api::diag::Diagnostic;

use crate::codes::{WAV0118, WAV0120, WAV0121, WAV0122};
use crate::stream::{Flow, State, state_of};
use crate::wave::{VarKind, Wave};

/// Which edge of the clock starts a cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// 0 to 1.
    Rising,
    /// 1 to 0.
    Falling,
    /// Both.
    Both,
}

/// The options of [`Wave::sample`].
#[derive(Clone, Copy, Debug)]
pub struct SampleOptions {
    /// The index of the clock variable in [`Wave::vars`]; it must have one bit.
    pub clock: usize,
    /// The edge that starts a cycle.
    pub edge: Edge,
    /// The words per bit of a block: a block holds `64 * words` cycles. At least 1.
    pub words: usize,
    /// The first time of an edge to sample, in ticks (default 0).
    pub begin: Option<u64>,
    /// The last time of an edge to sample (default the end of the file).
    pub end: Option<u64>,
}

/// A block of sampled cycles.
///
/// Bit `k` (the bits are those of the sampled variables in order, each from its least
/// significant bit) of cycle `first_cycle + 64 * w + c` is bit `c` of word `w` of
/// `value[k * words + w]` and `unknown[k * words + w]`. Cycles past `cycles` are zero.
#[derive(Clone, Debug, Default)]
pub struct SampleBlock {
    /// The number of the first cycle of the block, from 0.
    pub first_cycle: u64,
    /// The cycles in the block (at most `64 * words`).
    pub cycles: usize,
    /// The bits per cycle.
    pub bits: usize,
    /// The words per bit.
    pub words: usize,
    /// 1 where the bit was 1.
    pub value: Vec<u64>,
    /// 1 where the bit was X, Z or had no value.
    pub unknown: Vec<u64>,
}

/// The result of [`Wave::sample`].
#[derive(Clone, Debug, Default)]
pub struct SampleReport {
    /// The cycles sampled.
    pub cycles: u64,
    /// The bits per cycle.
    pub bits: usize,
    /// The bits of all cycles that were X, Z or without a value.
    pub unknown_samples: u64,
    /// Changes of the clock to or from X or Z, which are not edges.
    pub clock_unknown_changes: u64,
    /// What was not exact, with its codes.
    pub diagnostics: Vec<Diagnostic>,
}

/// A sampler, the signals of its pass, and the notes about variables not counted.
type Setup<'a, F> = (Sampler<'a, F>, Vec<u32>, Vec<Diagnostic>);

struct Sampler<'a, F: FnMut(&SampleBlock)> {
    opts: SampleOptions,
    begin: u64,
    end: Option<u64>,
    /// Index in the pass of the clock signal.
    clock_slot: usize,
    /// First unique bit and width of each signal of the pass.
    slots: Vec<(usize, usize)>,
    /// Unique bit of every output bit.
    out_map: Vec<u32>,
    cur: Vec<State>,
    prev: Vec<State>,
    last: Vec<u64>,
    clock_state: State,
    pending: Option<u64>,
    block: SampleBlock,
    cycle: u64,
    report: SampleReport,
    on_block: &'a mut F,
}

impl<F: FnMut(&SampleBlock)> Sampler<'_, F> {
    fn emit_cycle(&mut self, tp: u64) {
        let words = self.opts.words;
        let c = self.block.cycles;
        let (w, b) = (c / 64, c % 64);
        for (k, &u) in self.out_map.iter().enumerate() {
            let u = u as usize;
            let st = if self.last[u] == tp {
                self.prev[u]
            } else {
                self.cur[u]
            };
            let at = k * words + w;
            match st {
                State::One => self.block.value[at] |= 1 << b,
                State::Zero => {}
                State::X | State::Z | State::Unset => {
                    self.block.unknown[at] |= 1 << b;
                    self.report.unknown_samples += 1;
                }
            }
        }
        self.block.cycles += 1;
        self.cycle += 1;
        self.report.cycles += 1;
        if self.block.cycles == 64 * words {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.block.cycles == 0 {
            return;
        }
        (self.on_block)(&self.block);
        self.block.first_cycle = self.cycle;
        self.block.cycles = 0;
        self.block.value.fill(0);
        self.block.unknown.fill(0);
    }

    fn change(&mut self, t: u64, slot: usize, bv: wellen::BitVecRef<'_>) -> Flow {
        if let Some(tp) = self.pending
            && t > tp
        {
            self.emit_cycle(tp);
            self.pending = None;
        }
        if self.end.is_some_and(|e| t > e) {
            return Flow::Stop;
        }
        let (base, width) = self.slots[slot];
        if slot == self.clock_slot {
            let (new, _) = state_of(u8::from(bv.get_bit(0)));
            let old = self.clock_state;
            let edge = match (old, new) {
                (State::Zero, State::One) => self.opts.edge != Edge::Falling,
                (State::One, State::Zero) => self.opts.edge != Edge::Rising,
                (a, b) if a != b && a != State::Unset => {
                    if matches!(a, State::X | State::Z) || matches!(b, State::X | State::Z) {
                        self.report.clock_unknown_changes += 1;
                    }
                    false
                }
                _ => false,
            };
            self.clock_state = new;
            if edge && t >= self.begin {
                self.pending = Some(t);
            }
        }
        for (p, bit) in bv.iter_lsb_to_msb().take(width).enumerate() {
            let u = base + p;
            let (s, _) = state_of(u8::from(bit));
            if self.last[u] != t {
                self.prev[u] = self.cur[u];
                self.last[u] = t;
            }
            self.cur[u] = s;
        }
        Flow::Continue
    }
}

impl Wave {
    /// Samples the bits of `vars` at the edges of the clock, calling `on_block` for every full
    /// block and for the last partial one, in cycle order.
    ///
    /// # Errors
    ///
    /// `WAV0121` for a clock that is not a variable of one bit, `WAV0118` for an index not in
    /// the file, and the errors of a pass (`WAV0104`, `WAV0105`, `WAV0123`).
    pub fn sample(
        &self,
        vars: &[usize],
        opts: &SampleOptions,
        mut on_block: impl FnMut(&SampleBlock),
    ) -> Result<SampleReport, Diagnostic> {
        let (mut sampler, signals, mut diagnostics) = self.sampler(vars, opts, &mut on_block)?;
        // The scan of the time stamps runs after the pass: the pass is serial, and the scan is
        // a read of the file in blocks, much cheaper than the parse.
        self.pass(&signals, |t, slot, bv| sampler.change(t, slot, bv))?;
        diagnostics.extend(self.time_regressions()?);
        if let Some(tp) = sampler.pending.take()
            && sampler.end.is_none_or(|e| tp <= e)
        {
            sampler.emit_cycle(tp);
        }
        sampler.flush();
        let mut report = sampler.report;
        if report.clock_unknown_changes > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0120,
                format!(
                    "{} changes of clock {} to or from X or Z are not edges",
                    report.clock_unknown_changes,
                    self.full_file_name(opts.clock)
                ),
            ));
        }
        if report.unknown_samples > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0122,
                format!(
                    "{} sampled bits of {} cycles are X, Z or without a value",
                    report.unknown_samples, report.cycles
                ),
            ));
        }
        report.diagnostics = diagnostics;
        Ok(report)
    }

    /// The state of a sampling: the pass's signals (the clock and the sampled ones, unique,
    /// sorted), the notes about variables not counted, and the sampler.
    fn sampler<'a, F: FnMut(&SampleBlock)>(
        &self,
        vars: &[usize],
        opts: &SampleOptions,
        on_block: &'a mut F,
    ) -> Result<Setup<'a, F>, Diagnostic> {
        let n_vars = self.vars().len();
        if let Some(&v) = vars.iter().find(|&&v| v >= n_vars) {
            return Err(Diagnostic::new(
                WAV0118,
                format!("variable {v} of {n_vars} variables"),
            ));
        }
        let words = opts.words.max(1);
        let clock = self.vars().get(opts.clock).ok_or_else(|| {
            Diagnostic::new(
                WAV0121,
                format!("clock variable {} is not in the file", opts.clock),
            )
        })?;
        if clock.kind() != VarKind::Bits || clock.width() != 1 {
            return Err(Diagnostic::new(
                WAV0121,
                format!(
                    "clock {} is not a variable of one bit with values",
                    self.full_file_name(opts.clock)
                ),
            ));
        }
        let diagnostics = self.uncounted(vars);
        let counted: Vec<usize> = vars
            .iter()
            .copied()
            .filter(|&v| self.vars()[v].kind() == VarKind::Bits)
            .collect();
        let mut uniq: Vec<(u32, u32)> = counted
            .iter()
            .map(|&v| (self.vars()[v].signal(), self.vars()[v].width()))
            .collect();
        uniq.push((clock.signal(), 1));
        uniq.sort_unstable();
        uniq.dedup();
        let signals: Vec<u32> = uniq.iter().map(|&(s, _)| s).collect();
        let mut slots = Vec::with_capacity(uniq.len());
        let mut total = 0usize;
        for &(_, w) in &uniq {
            slots.push((total, w as usize));
            total += w as usize;
        }
        let slot_of = |sig: u32| signals.binary_search(&sig).unwrap_or(0);
        let mut out_map: Vec<u32> = Vec::new();
        for &v in &counted {
            let var = &self.vars()[v];
            let (base, _) = slots[slot_of(var.signal())];
            for p in 0..var.width() as usize {
                out_map.push(
                    u32::try_from(base + p)
                        .map_err(|_| Diagnostic::new(WAV0118, "more than 2^32 bits".to_owned()))?,
                );
            }
        }
        let bits = out_map.len();
        let sampler = Sampler {
            opts: SampleOptions { words, ..*opts },
            begin: opts.begin.unwrap_or(0),
            end: opts.end,
            clock_slot: slot_of(clock.signal()),
            slots,
            out_map,
            cur: vec![State::Unset; total],
            prev: vec![State::Unset; total],
            last: vec![u64::MAX; total],
            clock_state: State::Unset,
            pending: None,
            block: SampleBlock {
                first_cycle: 0,
                cycles: 0,
                bits,
                words,
                value: vec![0; bits * words],
                unknown: vec![0; bits * words],
            },
            cycle: 0,
            report: SampleReport {
                bits,
                ..SampleReport::default()
            },
            on_block,
        };
        Ok((sampler, signals, diagnostics))
    }
}
