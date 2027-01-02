//! The waveform source of the match: the signals of a VCD or FST file under a scope as the
//! instances and entries of the matcher (see the parent module for the rules).
//!
//! # Entries
//!
//! A scope of the trace is an instance, a bit of a signal is an entry (a `NET` entry; a trace has
//! no ports). The instances are the runs of the counted signals under the scope that are in one
//! scope, in the order of the file, and the entries of an instance are the bits of its signals
//! in the order of the file, each vector from its least significant bit. That order is the walk
//! order of the matcher: the first usable entry of a net owns it. A signal outside the scope or
//! of a kind the activity does not count (real, string, event) is classed before the match
//! ([`Pre`]) and never read.
//!
//! The name of a bit is the name of the signal in the normalised form of `craft_wave::names`
//! (escapes removed, `\/` and `\\` for a `/` or `\` in a name) with `[index]` of the declared
//! range, so the key of the match is the text the design writes. The divider of the file does
//! not matter: the trace is read in the normalised form with `/`.
//!
//! # Values
//!
//! The window is `[begin, end]` in ticks of the file, and the activity of a bit is the one of
//! `craft_wave` (its module comment has the definitions): `T0 = zero`, `T1 = one`, `TX = x`,
//! `TZ = z`, `TC = transitions`, the time with no value (before the first value, or with the dump
//! off) is unobserved, and it is kept apart from X time. The probability `T1 / (T0 + T1)` leaves
//! the unknown and the unobserved time out. Excursions through X or Z are a field of their own.
//!
//! # Cost, parallelism and bounds
//!
//! The reader does one parallel scan of the file for the counted signals under the scope. The
//! instances are built in parallel by run (the boundaries are an integer pass), the classes of
//! the signals outside the scope and of the uncounted kinds in one parallel pass over the
//! signals of the file, the entries in parallel tasks of the shared matcher. Everything else
//! is the serial part of the shared matcher. The result is the same at any thread count. Memory
//! is the one of the reader (`craft_wave::activity`: 64 bytes for each counted bit and the
//! ranges in flight), a record of the matcher for each counted bit (about 80 bytes), a few words
//! for each instance, 17 bytes for each bit vector of the file (an alias flag and an entry of the
//! sort that finds the signals with one identifier), one chunk result for each chunk of signals
//! and the lists of names when a list is asked for;
//! a task holds only the entries of one chunk of one instance.

use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_db::Design;
use craft_wave::names::push_segment;
use craft_wave::{
    Activity as WaveActivity, ActivityOptions, Timescale, Var, VarKind, VarSpan, Wave,
};
use sc_saif::EntryKind;

use super::{
    Body, Class, Entry, FIRST, FLAG_ALIAS, FLAG_MULTI_BIT, Input, Inst, Local, Matched, Pre,
    SourceKind, Values, run,
};
use crate::codes::{WAVE_NO_TIMESCALE, WAVE_NO_WINDOW, WAVE_SCOPE_EMPTY};

/// The window of a read and the unit of its ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// The begin in ticks of the file.
    pub begin: u64,
    /// The end in ticks of the file.
    pub end: u64,
    /// One tick in femtoseconds.
    pub unit_fs: u64,
}

/// The result of [`annotate_wave`].
#[derive(Debug)]
pub struct WaveMatched {
    /// The matched activity, the report and the list.
    pub matched: Matched,
    /// The window that was read.
    pub window: Window,
    /// The notes of the reader (the window, the values the reader did not know).
    pub notes: Vec<Diagnostic>,
}

/// The bits of the counted signals of one scope, a run of consecutive signals of the selection.
pub(super) struct Run<'a> {
    wave: &'a Wave,
    act: &'a WaveActivity,
    /// The spans of the signals of the run, in `act.vars`; the first bit of the run is
    /// `act.bits[bit0]`.
    spans: &'a [VarSpan],
    bit0: usize,
    /// For each signal of the file: it shares its trace identifier with another bit vector of
    /// the file.
    alias: &'a [bool],
}

impl Run<'_> {
    pub(super) fn len(&self) -> usize {
        self.spans
            .last()
            .map_or(0, |s| s.first + s.width as usize - self.bit0)
    }

    /// The signal of entry `i` (its index in the file) and the position of the bit in it.
    fn locate(&self, i: usize) -> (usize, &Var, u32) {
        let k = self
            .spans
            .partition_point(|s| s.first - self.bit0 <= i)
            .saturating_sub(1);
        let s = &self.spans[k];
        let position = u32::try_from(i + self.bit0 - s.first).unwrap_or(u32::MAX);
        (s.var, &self.wave.vars()[s.var], position)
    }

    /// The name of a bit in the normalised form: the signal, then `[index]`.
    fn norm(var: &Var, position: u32) -> String {
        let mut s = String::with_capacity(var.name().len() + 8);
        push_segment(&mut s, var.name());
        if let Some(i) = var.bit_index(position) {
            let _ = write!(s, "[{i}]");
        }
        s
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "ticks of a trace are far below 2^52"
    )]
    pub(super) fn entry(&self, i: usize) -> Entry<'_> {
        let (k, var, position) = self.locate(i);
        let b = &self.act.bits[self.bit0 + i];
        let to_f = |t: u64| t as f64;
        Entry {
            kind: EntryKind::Net,
            local: Local::Wave {
                norm: Self::norm(var, position),
                escaped: var.escaped(),
            },
            values: Values {
                t0: Some(to_f(b.zero)),
                t1: Some(to_f(b.one)),
                tx: Some(to_f(b.x)),
                tz: Some(to_f(b.z)),
                tc: Some(to_f(b.transitions)),
                ig: None,
                tg: None,
                unset: to_f(b.unset),
                exc: to_f(b.excursions),
            },
            flags: if self.alias[k] { FLAG_ALIAS } else { 0 }
                | if var.width() > 1 { FLAG_MULTI_BIT } else { 0 },
        }
    }

    /// The name of a bit as the file spells it: the scope, then the signal and `[index]`.
    pub(super) fn file_name(&self, scope: &str, i: usize) -> String {
        let (_, var, position) = self.locate(i);
        let mut s = String::with_capacity(scope.len() + var.name().len() + 10);
        if !scope.is_empty() {
            s.push_str(scope);
            s.push('.');
        }
        s.push_str(var.name());
        if let Some(i) = var.bit_index(position) {
            let _ = write!(s, "[{i}]");
        }
        s
    }
}

/// One tick of `ts` in femtoseconds, or `None` when it is not a whole number of them that fits.
fn unit_fs(ts: Timescale) -> Option<u64> {
    let e = u32::try_from(i32::from(ts.exponent) + 15).ok()?;
    10u64
        .checked_pow(e)?
        .checked_mul(u64::from(ts.factor))
        .filter(|v| *v > 0)
}

/// The signals of the file that are not under the scope, and those under it that are not
/// counted, with the names of the first of each: one parallel pass over the signals, in chunks.
struct Classed {
    outside: Pre,
    uncounted: Pre,
}

/// What one chunk of signals gives [`classify`]: for the classes outside the scope and
/// uncounted, the bits, the first signals and the list lines.
struct Part {
    bits: [u64; 2],
    first: [Vec<usize>; 2],
    lines: [Vec<String>; 2],
}

fn classify(wave: &Wave, selected: &[usize], want_list: bool) -> Classed {
    let n = wave.vars().len();
    let chunk = craft_kernel::GRAIN;
    // Per chunk: the bits and the first signals of each class, and the list lines.
    let parts: Vec<Part> = craft_kernel::map_range(n.div_ceil(chunk), |c| {
        let mut p = Part {
            bits: [0; 2],
            first: [Vec::new(), Vec::new()],
            lines: [Vec::new(), Vec::new()],
        };
        for v in c * chunk..((c + 1) * chunk).min(n) {
            let var = &wave.vars()[v];
            let class = if selected.binary_search(&v).is_err() {
                0
            } else if var.kind() != VarKind::Bits {
                1
            } else {
                continue;
            };
            let bits = if var.kind() == VarKind::Bits {
                u64::from(var.width())
            } else {
                1
            };
            p.bits[class] += bits;
            if p.first[class].len() < FIRST {
                p.first[class].push(v);
            }
            if want_list {
                let name = if class == 0 {
                    "outside_scope"
                } else {
                    "uncounted_kind"
                };
                for_each_name(wave, v, |n| {
                    p.lines[class].push(format!("entry\t{n}\t{name}\t"));
                });
            }
        }
        p
    });
    let mut out = [
        Pre {
            class: Class::Outside,
            count: 0,
            first: Vec::new(),
            lines: Vec::new(),
        },
        Pre {
            class: Class::Uncounted,
            count: 0,
            first: Vec::new(),
            lines: Vec::new(),
        },
    ];
    let mut firsts: [Vec<usize>; 2] = [Vec::new(), Vec::new()];
    for p in parts {
        for c in 0..2 {
            out[c].count += p.bits[c];
            firsts[c].extend(p.first[c].iter().take(FIRST - firsts[c].len().min(FIRST)));
            out[c].lines.extend(p.lines[c].iter().cloned());
        }
    }
    for c in 0..2 {
        for &v in &firsts[c] {
            if out[c].first.len() >= FIRST {
                break;
            }
            for_each_name(wave, v, |name| {
                if out[c].first.len() < FIRST {
                    out[c].first.push(name.to_owned());
                }
            });
        }
    }
    let [outside, uncounted] = out;
    Classed { outside, uncounted }
}

/// Calls `f` with the name as the file spells it of every bit of signal `v` (one name for a
/// signal that is not a bit vector).
fn for_each_name(wave: &Wave, v: usize, mut f: impl FnMut(&str)) {
    if wave.vars()[v].kind() == VarKind::Bits {
        wave.walk_bits(&[v], |b| f(b.file));
    } else {
        f(&wave.full_file_name(v));
    }
}

/// Matches the bits of the signals of the trace `wave` under `scope` to the nets of the design
/// `d`, over the window `[begin, end]` in ticks of the file.
///
/// `scope` is the path of the scope whose subtree is the top of the netlist, with `/` between
/// the names (empty for the whole file). `file` is the name of the file, kept in the annotation.
/// `want_list` asks for the lines of every signal bit and net in `Matched::list`.
///
/// # Errors
/// `PWR0090` for a trace without a usable time scale, `WAV0117` for a scope that is not in the
/// trace, `PWR0088` when no signal under it is a bit vector, `PWR0089` for a window of no
/// length, the errors of the reader, and `DB0225` for a design with a module of two instances.
#[allow(
    clippy::too_many_lines,
    reason = "the selection, the runs, the classes and the call of the matcher, in order"
)]
pub fn annotate_wave(
    wave: &Wave,
    scope: &str,
    begin: Option<u64>,
    end: Option<u64>,
    file: &str,
    d: &Design,
    want_list: bool,
) -> Result<WaveMatched, Diagnostic> {
    let ts = wave.timescale().ok_or_else(|| {
        Diagnostic::new(
            WAVE_NO_TIMESCALE,
            format!(
                "{file} has no time scale, so its ticks have no length and no toggle count can \
                 become a density per ns"
            ),
        )
    })?;
    let unit = unit_fs(ts).ok_or_else(|| {
        Diagnostic::new(
            WAVE_NO_TIMESCALE,
            format!(
                "the time scale of {file} (1 tick = {} x 10^{} s) is not a whole number of \
                 femtoseconds that fits in 64 bits",
                ts.factor, ts.exponent
            ),
        )
    })?;
    let selected = wave.select_scope(scope)?;
    let counted: Vec<usize> = selected
        .iter()
        .copied()
        .filter(|&v| wave.vars()[v].kind() == VarKind::Bits)
        .collect();
    if counted.is_empty() {
        return Err(Diagnostic::new(
            WAVE_SCOPE_EMPTY,
            format!(
                "no signal of {file} under the scope `{scope}` is a bit vector ({} signals of \
                 other kinds are there)",
                selected.len()
            ),
        ));
    }
    let act = wave.activity(
        &counted,
        &ActivityOptions {
            begin,
            end,
            range_bytes: 0,
        },
    )?;
    if act.end <= act.begin {
        return Err(Diagnostic::new(
            WAVE_NO_WINDOW,
            format!(
                "the window of {file} is [{}, {}] ticks, which has no length",
                act.begin, act.end
            ),
        ));
    }

    // The counted signals that share a trace identifier with another bit vector of the file,
    // under the scope or not (a port of the netlist top and the net of the testbench are one
    // signal in a trace). The flags are by signal of the file, in the order of the signals.
    let mut pairs: Vec<(u32, usize)> = (0..wave.vars().len())
        .filter(|&v| wave.vars()[v].kind() == VarKind::Bits)
        .map(|v| (wave.vars()[v].signal(), v))
        .collect();
    craft_kernel::sort_by_key(&mut pairs, |p| p.0);
    let mut alias = vec![false; wave.vars().len()];
    for w in pairs.windows(2) {
        if w[0].0 == w[1].0 {
            alias[w[0].1] = true;
            alias[w[1].1] = true;
        }
    }

    // The runs: consecutive counted signals in one scope. The boundaries are an integer pass;
    // the paths of the runs are built in parallel.
    debug_assert_eq!(act.vars.len(), counted.len());
    let mut starts: Vec<usize> = Vec::new();
    for k in 0..counted.len() {
        if k == 0 || wave.vars()[counted[k]].scope() != wave.vars()[counted[k - 1]].scope() {
            starts.push(k);
        }
    }
    let scope_segments = if scope.is_empty() {
        0
    } else {
        sc_saif::names::segments(scope, craft_core::hier_name::SEP).count()
    };
    let mut insts: Vec<Inst<'_>> = craft_kernel::map_range(starts.len(), |r| {
        let (k0, k1) = (
            starts[r],
            starts.get(r + 1).copied().unwrap_or(counted.len()),
        );
        let v0 = counted[k0];
        let norm = wave.scope_normalised_path(v0);
        let rel = if scope.is_empty() {
            norm.as_str()
        } else {
            norm.get(scope.len() + 1..).unwrap_or("")
        };
        Inst {
            body: Body::Wave(Run {
                wave,
                act: &act,
                spans: &act.vars[k0..k1],
                bit0: act.vars[k0].first,
                alias: &alias,
            }),
            scope: wave.scope_file_path(v0),
            under: true,
            rel_path: sc_saif::names::decode(rel),
            esc: wave.scope_escaped_below(v0, scope_segments),
            seq0: 0,
        }
    });
    let mut seq = 0;
    for i in &mut insts {
        i.seq0 = seq;
        seq += i.len();
    }

    let classed = classify(wave, &selected, want_list);
    #[allow(
        clippy::cast_precision_loss,
        reason = "ticks of a trace are far below 2^52"
    )]
    let duration = (act.end - act.begin) as f64;
    let input = Input {
        kind: SourceKind::Waveform,
        insts,
        pre: vec![classed.outside, classed.uncounted],
        divider: '/',
        duration,
        unit_fs: unit,
        file,
        scope,
        design: "",
    };
    let matched = run(input, d, want_list)?;
    // The notes of opening that count the signals of a kind the activity does not count are
    // left out: the class `uncounted_kind` counts the ones under the scope, with their names.
    let notes: Vec<Diagnostic> = wave
        .diagnostics()
        .iter()
        .filter(|n| !craft_wave::codes::is_uncounted_kind(n.code()))
        .cloned()
        .chain(act.diagnostics.iter().cloned())
        .collect();
    Ok(WaveMatched {
        matched,
        window: Window {
            begin: act.begin,
            end: act.end,
            unit_fs: unit,
        },
        notes,
    })
}
