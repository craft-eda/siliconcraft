//! The FST reader: the hierarchy and the pass over the values.
//!
//! The format is read by `fst-reader` (`third-party/fst-reader`), a pinned copy whose read path
//! reports every fault of a file as an error and never allocates by a number of the file. The
//! file is described once on opening ([`FstMeta`]: header, geometry, blackouts and the data
//! sections, no values and no time table); a pass opens its own handle on the file and reads
//! the sections of the signals it was asked for, one at a time.

use std::sync::Arc;

use fst_reader::{FstFilter, FstHierarchyEntry, FstMeta, FstSignalValue, FstVarKind, ReaderError};
use sc_api::diag::{Code, Diagnostic};

use crate::codes::{
    WAV0101, WAV0103, WAV0104, WAV0107, WAV0123, WAV0130, WAV0146, WAV0147, WAV0148, WAV0149,
};
use crate::names::push_segment;
use crate::stream::{Ev, Flow, PassOut};
use crate::vcd::Source;
use crate::vcd::header::{MAX_SCOPE_DEPTH, MAX_TOTAL_BITS, MAX_VAR_WIDTH};
use crate::wave::{ROOT, ScopeInfo, Timescale, Var, VarKind, Wave};

/// What the header and the hierarchy of an FST give.
pub(crate) struct Opened {
    pub meta: Arc<FstMeta>,
    pub scopes: Vec<ScopeInfo>,
    pub vars: Vec<Var>,
    pub timescale: Option<Timescale>,
    pub notes: Vec<Diagnostic>,
}

/// What the read of an FST was doing when it failed.
#[derive(Clone, Copy)]
pub(crate) enum Stage {
    Header,
    Values,
}

/// The diagnostic for an error of the reader.
pub(crate) fn error(e: &ReaderError, stage: Stage, name: &str) -> Diagnostic {
    let code: Code = match (e, stage) {
        (ReaderError::Io(_), _) => WAV0146,
        (ReaderError::Limit(_), _) => WAV0148,
        (ReaderError::Unsupported(_), _) => WAV0147,
        (ReaderError::Corrupt(_), Stage::Header) => WAV0103,
        (ReaderError::Corrupt(_), Stage::Values) => WAV0104,
    };
    Diagnostic::new(code, format!("{e} in {name}"))
}

fn open_error(name: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(WAV0101, format!("cannot open {name}: {e}"))
}

/// The time scale of an exponent of the header: one tick is `10^exponent` seconds. The unit
/// is the largest of s, ms, us, ns, ps, fs, as and zs that gives a factor of 1, 10 or 100.
fn timescale(exponent: i8, notes: &mut Vec<Diagnostic>) -> Option<Timescale> {
    let e = i32::from(exponent);
    let (unit, factor_exp) = if e >= 0 {
        (0, e)
    } else {
        // The unit is a multiple of 3 at or below the exponent.
        let unit = -3 * ((-e + 2) / 3);
        (unit, e - unit)
    };
    if unit < -21 {
        notes.push(Diagnostic::new(
            WAV0107,
            format!("the timescale of the file is 10^{e} seconds, a unit the reader does not know"),
        ));
        return None;
    }
    if factor_exp > 2 {
        notes.push(Diagnostic::new(
            WAV0130,
            format!("the timescale of the file is 10^{e} seconds, its factor is not 1, 10 or 100"),
        ));
        return None;
    }
    Some(Timescale {
        factor: 10u32.pow(factor_exp.unsigned_abs()),
        exponent: i8::try_from(unit).ok()?,
    })
}

/// A variable name without its trailing index and the index, when the index is `[i]` or
/// `[msb:lsb]` of the width of the variable. An escaped identifier (a leading `\`) keeps its
/// brackets as part of the name.
fn split_index(name: &str, width: u32) -> (&str, Option<(i64, i64)>) {
    if name.starts_with('\\') {
        return (name, None);
    }
    let Some(head) = name.strip_suffix(']') else {
        return (name, None);
    };
    let Some(open) = head.rfind('[') else {
        return (name, None);
    };
    let inner = &head[open + 1..];
    let parsed = match inner.split_once(':') {
        Some((a, b)) => a.parse::<i64>().ok().zip(b.parse::<i64>().ok()),
        None => inner.parse::<i64>().ok().map(|a| (a, a)),
    };
    match parsed {
        Some((msb, lsb)) if u64::from(width) == msb.abs_diff(lsb).saturating_add(1) => {
            let base = head[..open].trim_end_matches(' ');
            if base.is_empty() {
                (name, None)
            } else {
                (base, Some((msb, lsb)))
            }
        }
        _ => (name, None),
    }
}

/// Opens `src` as an FST: reads the header blocks and the hierarchy.
#[allow(clippy::too_many_lines, reason = "one walk over the hierarchy")]
pub(crate) fn open(src: &Source) -> Result<Opened, Diagnostic> {
    let name = src.name();
    let mut input = src.open_seek().map_err(|e| open_error(&name, &e))?;
    let meta = FstMeta::read(&mut input).map_err(|e| error(&e, Stage::Header, &name))?;
    let mut notes = Vec::new();
    let timescale = timescale(meta.header().timescale_exponent, &mut notes);
    let mut scopes: Vec<ScopeInfo> = Vec::new();
    let mut vars: Vec<Var> = Vec::new();
    let mut stack: Vec<u32> = Vec::new();
    let mut attributes = 0u64;
    let mut total_bits = 0u64;
    meta.read_hierarchy(&mut input, |entry| {
        match entry {
            FstHierarchyEntry::Scope { name } => {
                if stack.len() >= MAX_SCOPE_DEPTH {
                    return Err(ReaderError::Limit(format!(
                        "scopes nested deeper than {MAX_SCOPE_DEPTH}"
                    )));
                }
                let (mut file_path, mut norm) = match stack.last() {
                    Some(&p) => {
                        let p = &scopes[p as usize];
                        (p.file.clone(), p.norm.clone())
                    }
                    None => (String::new(), String::new()),
                };
                if !file_path.is_empty() {
                    file_path.push('.');
                }
                file_path.push_str(&name);
                push_segment(&mut norm, &name);
                let idx = u32::try_from(scopes.len())
                    .map_err(|_| ReaderError::Limit("more than 2^32 scopes".to_owned()))?;
                scopes.push(ScopeInfo {
                    name,
                    file: file_path,
                    norm,
                });
                stack.push(idx);
            }
            FstHierarchyEntry::UpScope => {
                if stack.pop().is_none() {
                    return Err(ReaderError::Corrupt(
                        "a scope closes that was not opened".to_owned(),
                    ));
                }
            }
            FstHierarchyEntry::Var {
                kind,
                name,
                length,
                signal,
                is_alias,
            } => {
                let (vkind, width) = match kind {
                    FstVarKind::Bits => (VarKind::Bits, length),
                    FstVarKind::Real => (VarKind::Real, 0),
                    FstVarKind::Text => (VarKind::Text, 0),
                    FstVarKind::Event => (VarKind::Event, 0),
                };
                if u64::from(width) > MAX_VAR_WIDTH {
                    return Err(ReaderError::Limit(format!(
                        "variable `{name}` has {width} bits, the limit is {MAX_VAR_WIDTH}"
                    )));
                }
                if !is_alias {
                    total_bits += u64::from(width);
                    if total_bits > MAX_TOTAL_BITS {
                        return Err(ReaderError::Limit(format!(
                            "the variables have more than {MAX_TOTAL_BITS} bits in all"
                        )));
                    }
                }
                if vkind == VarKind::Bits && meta.signal_bits(signal) != Some(width) {
                    return Err(ReaderError::Corrupt(format!(
                        "variable `{name}` has {width} bits, its signal {} has {:?}",
                        signal + 1,
                        meta.signal_bits(signal)
                    )));
                }
                let (base, range) = if vkind == VarKind::Bits {
                    split_index(&name, width)
                } else {
                    (name.as_str(), None)
                };
                vars.push(Var {
                    scope: stack.last().copied().unwrap_or(ROOT),
                    name: base.to_owned(),
                    width,
                    range,
                    kind: vkind,
                    sref: signal,
                });
            }
            FstHierarchyEntry::Attribute => attributes += 1,
        }
        Ok(())
    })
    .map_err(|e| error(&e, Stage::Header, &name))?;
    if attributes > 0 {
        notes.push(Diagnostic::new(
            WAV0149,
            format!(
                "{attributes} attributes of the hierarchy (source locations, comments, enum tables, types of VHDL, pack and array notes) are not used"
            ),
        ));
    }
    Ok(Opened {
        meta: Arc::new(meta),
        scopes,
        vars,
        timescale,
        notes,
    })
}

/// Why the callback of a pass stopped it.
enum Halt {
    Stop,
    Kind,
    Char(u8),
}

impl Wave {
    /// A pass over an FST. See [`Wave::pass`]; the dump events are the blackouts of the file.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass: the callback, the blackouts and the errors"
    )]
    pub(crate) fn fst_pass(
        &self,
        signals: &[u32],
        mut f: impl FnMut(u64, Ev<'_>) -> Flow,
    ) -> Result<PassOut, Diagnostic> {
        let meta = self.fst_meta();
        let first = self.signal_name(signals[0]);
        let mut by_signal: Vec<(u32, u32)> = signals
            .iter()
            .enumerate()
            .map(|(i, &s)| (s, u32::try_from(i).unwrap_or(u32::MAX)))
            .collect();
        by_signal.sort_unstable();
        by_signal.dedup_by_key(|p| p.0);
        let include: Vec<u32> = by_signal.iter().map(|p| p.0).collect();
        let name = self.src.name();
        let mut input = self.src.open_seek().map_err(|e| open_error(&name, &e))?;
        let blackouts = meta.blackouts();
        let mut next = 0usize;
        let mut out = PassOut::default();
        let mut scratch: Vec<u8> = Vec::new();
        let mut stopped = false;
        let result = meta.read_signals(
            &mut input,
            &FstFilter {
                end: None,
                include: &include,
            },
            |t, sig, value| {
                // The dump events before this change: a dump on comes before the changes of
                // its time, a dump off after them.
                while let Some(b) = blackouts.get(next)
                    && (b.time < t || (b.time == t && b.active))
                {
                    next += 1;
                    let ev = if b.active { Ev::On } else { Ev::Off };
                    if matches!(f(b.time, ev), Flow::Stop) {
                        stopped = true;
                        return Err(Halt::Stop);
                    }
                }
                let at = match by_signal.binary_search_by_key(&sig, |p| p.0) {
                    Ok(i) => by_signal[i].1 as usize,
                    Err(_) => return Ok(()),
                };
                let FstSignalValue::String(chars) = value else {
                    return Err(Halt::Kind);
                };
                // The X that a writer dumps for every variable when it turns the dump off is
                // the listing of that command, as in a VCD: it is not read. A blackout of the
                // file at the time of the change is the mark of it.
                if chars.iter().all(|&c| c == b'x' || c == b'X')
                    && blackouts
                        .get(next)
                        .is_some_and(|b| b.time == t && !b.active)
                {
                    return Ok(());
                }
                scratch.clear();
                for &c in chars.iter().rev() {
                    scratch.push(match c {
                        b'0' => 0,
                        b'1' => 1,
                        b'x' | b'X' => 2,
                        b'z' | b'Z' => 3,
                        b'h' | b'u' | b'w' | b'l' | b'-' | b'?' | b'H' | b'U' | b'W' | b'L' => {
                            out.other += 1;
                            out.first_other =
                                Some(out.first_other.map_or(sig, |x: u32| x.min(sig)));
                            2
                        }
                        other => return Err(Halt::Char(other)),
                    });
                }
                match f(
                    t,
                    Ev::Change {
                        slot: at,
                        states: &scratch,
                    },
                ) {
                    Flow::Continue => Ok(()),
                    Flow::Stop => {
                        stopped = true;
                        Err(Halt::Stop)
                    }
                }
            },
        );
        match result {
            Ok(()) | Err(fst_reader::ReadSignalsError::Callback(Halt::Stop)) => {}
            Err(fst_reader::ReadSignalsError::Callback(Halt::Kind)) => {
                return Err(Diagnostic::new(
                    WAV0123,
                    format!("a value of the wrong kind in {name}"),
                ));
            }
            Err(fst_reader::ReadSignalsError::Callback(Halt::Char(c))) => {
                return Err(Diagnostic::new(
                    WAV0104,
                    format!(
                        "the value character {:?} is none of 0 1 x z h u w l - in {name} while reading {} signals, the first is {first}",
                        c as char,
                        signals.len()
                    ),
                ));
            }
            Err(fst_reader::ReadSignalsError::Read(e)) => {
                let mut d = error(&e, Stage::Values, &name);
                d.message = format!(
                    "{}; while reading {} signals, the first is {first}",
                    d.message,
                    signals.len()
                );
                return Err(d);
            }
        }
        // The dump events after the last change.
        if !stopped {
            for b in &blackouts[next..] {
                let ev = if b.active { Ev::On } else { Ev::Off };
                if matches!(f(b.time, ev), Flow::Stop) {
                    break;
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_of_the_reader_has_its_own_code_and_names_the_file() {
        let io = ReaderError::Io(std::io::Error::other("disk gone"));
        let cases = [
            (io, Stage::Values, "WAV0146", "disk gone in t.fst"),
            (
                ReaderError::Limit("a count".to_owned()),
                Stage::Header,
                "WAV0148",
                "a count in t.fst",
            ),
            (
                ReaderError::Unsupported("a wrapper".to_owned()),
                Stage::Header,
                "WAV0147",
                "a wrapper in t.fst",
            ),
            (
                ReaderError::Corrupt("cut".to_owned()),
                Stage::Header,
                "WAV0103",
                "cut in t.fst",
            ),
            (
                ReaderError::Corrupt("cut".to_owned()),
                Stage::Values,
                "WAV0104",
                "cut in t.fst",
            ),
        ];
        for (e, stage, code, text) in cases {
            let d = error(&e, stage, "t.fst");
            assert_eq!(d.code().as_str(), code);
            assert_eq!(d.message, text);
        }
    }

    #[test]
    fn the_time_scale_is_the_unit_and_factor_of_the_vcd_forms() {
        let mut notes = Vec::new();
        let t = |e: i8, notes: &mut Vec<Diagnostic>| {
            timescale(e, notes).map(|t| (t.factor, t.exponent))
        };
        assert_eq!(t(-12, &mut notes), Some((1, -12)));
        assert_eq!(t(-11, &mut notes), Some((10, -12)));
        assert_eq!(t(-10, &mut notes), Some((100, -12)));
        assert_eq!(t(-9, &mut notes), Some((1, -9)));
        assert_eq!(t(-3, &mut notes), Some((1, -3)));
        assert_eq!(t(0, &mut notes), Some((1, 0)));
        assert_eq!(t(2, &mut notes), Some((100, 0)));
        assert_eq!(notes.len(), 0);
        // 1000 s is no factor of the VCD; below zeptoseconds is no unit.
        assert_eq!(t(3, &mut notes), None);
        assert_eq!(t(-22, &mut notes), None);
        let codes: Vec<&str> = notes.iter().map(|n| n.code().as_str()).collect();
        assert_eq!(codes, ["WAV0130", "WAV0107"]);
    }

    #[test]
    fn an_index_is_split_off_when_it_matches_the_width() {
        assert_eq!(split_index("cnt[3:0]", 4), ("cnt", Some((3, 0))));
        assert_eq!(split_index("cnt [0:3]", 4), ("cnt", Some((0, 3))));
        assert_eq!(split_index("q[5]", 1), ("q", Some((5, 5))));
        // The width does not match, the name is an escaped identifier, or no name is left.
        assert_eq!(split_index("cnt[3:0]", 8), ("cnt[3:0]", None));
        assert_eq!(split_index("\\q[5]", 1), ("\\q[5]", None));
        assert_eq!(split_index("[5]", 1), ("[5]", None));
        assert_eq!(split_index("mem[3][0]", 1), ("mem[3]", Some((0, 0))));
        assert_eq!(split_index("a[x]", 1), ("a[x]", None));
    }
}
