//! The FST reader: the hierarchy and the pass over the values.
//!
//! The format is read by `fst-reader` (`third-party/fst-reader`), a pinned copy whose read path
//! reports every fault of a file as an error and never allocates by a number of the file. The
//! file is described once on opening ([`FstMeta`]: header, geometry, blackouts and the data
//! sections, no values and no time table); a pass opens its own handle on the file and reads
//! the sections of the signals it was asked for, one at a time.

use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use fst_reader::{FstHierarchyEntry, FstMeta, FstVarKind, ReaderError};

use crate::codes::{
    WAV0101, WAV0103, WAV0104, WAV0107, WAV0130, WAV0142, WAV0146, WAV0147, WAV0148, WAV0149,
    WAV0151,
};
use crate::names::split_index;
use crate::vcd::Source;
use crate::vcd::header::{MAX_SCOPE_DEPTH, MAX_TOTAL_BITS, MAX_VAR_WIDTH};
use crate::wave::{ROOT, ScopeInfo, Timescale, Var, VarKind};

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
        (ReaderError::NoMemory(_), _) => WAV0142,
        (ReaderError::Unsupported(_), _) => WAV0147,
        (ReaderError::Corrupt(_), Stage::Header) => WAV0103,
        (ReaderError::Corrupt(_), Stage::Values) => WAV0104,
    };
    Diagnostic::new(code, format!("{e} in {name}"))
}

pub(crate) fn open_error(name: &str, e: &std::io::Error) -> Diagnostic {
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

/// Opens `src` as an FST: reads the header blocks and the hierarchy.
#[allow(clippy::too_many_lines, reason = "one walk over the hierarchy")]
pub(crate) fn open(src: &Source) -> Result<Opened, Diagnostic> {
    let name = src.name();
    let mut input = src.open_seek().map_err(|e| open_error(&name, &e))?;
    let meta = FstMeta::read(&mut input).map_err(|e| error(&e, Stage::Header, &name))?;
    let mut notes = Vec::new();
    let timescale = timescale(meta.header().timescale_exponent, &mut notes);
    if meta.header().time_zero != 0 {
        notes.push(Diagnostic::new(
            WAV0151,
            format!(
                "the header of {name} has the time zero {}: the times are not shifted by it",
                meta.header().time_zero
            ),
        ));
    }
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
                let idx = u32::try_from(scopes.len())
                    .map_err(|_| ReaderError::Limit("more than 2^32 scopes".to_owned()))?;
                scopes.push(ScopeInfo {
                    name,
                    parent: stack.last().copied().unwrap_or(ROOT),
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
                ..
            } => {
                let (vkind, width) = match kind {
                    FstVarKind::Bits => (VarKind::Bits, length),
                    FstVarKind::Real => (VarKind::Real, 0),
                    FstVarKind::Text => (VarKind::Text, 0),
                    FstVarKind::Event => (VarKind::Event, 0),
                    FstVarKind::Port => {
                        return Err(ReaderError::Unsupported(format!(
                            "variable `{name}` is of the port type (extended VCD)"
                        )));
                    }
                };
                if u64::from(width) > MAX_VAR_WIDTH {
                    return Err(ReaderError::Limit(format!(
                        "variable `{name}` has {width} bits, the limit is {MAX_VAR_WIDTH}"
                    )));
                }
                // Every variable counts, an alias too: a read gives its bits for each of them.
                total_bits += u64::from(width);
                if total_bits > MAX_TOTAL_BITS {
                    return Err(ReaderError::Limit(format!(
                        "the variables have more than {MAX_TOTAL_BITS} bits in all, aliases included"
                    )));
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
                ReaderError::NoMemory("a block".to_owned()),
                Stage::Values,
                "WAV0142",
                "a block in t.fst",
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
}
