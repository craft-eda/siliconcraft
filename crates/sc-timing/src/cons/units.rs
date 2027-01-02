//! Units: the time and capacitance a constraint file is written in, and their conversion to ps
//! and fF.
//!
//! A `set_units` applies to the file it is in (SDC 2.2 p9 and p15: the command "specifies the
//! units used in the SDC file"). A file without one takes the units of the Liberty source
//! recorded in the libraries (`Library::source_units`) with note `TIM0207`: SDC 2.2 publishes no
//! default.

use craft_api::diag::Diagnostic;
use craft_db::constraints::{Cmd, Constraints, SrcSpan, Unit};

use super::Cx;
use crate::codes::{UNIT_NAME, UNITS_CONFLICT, UNITS_FROM_LIBRARY, UNITS_UNKNOWN};

/// Which quantity a value is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Quantity {
    Time,
    Cap,
}

impl Quantity {
    fn word(self) -> &'static str {
        match self {
            Quantity::Time => "time",
            Quantity::Cap => "capacitance",
        }
    }

    fn base(self) -> &'static str {
        match self {
            Quantity::Time => "ps",
            Quantity::Cap => "fF",
        }
    }
}

/// The units of one file as `set_units` declared them, in ps and fF.
#[derive(Clone, Copy, Debug, Default)]
struct FileUnits {
    time_ps: Option<f64>,
    cap_ff: Option<f64>,
    noted_time: bool,
    noted_cap: bool,
}

/// The units of every file, and what the libraries say.
#[derive(Debug, Default)]
pub(super) struct Units {
    files: Vec<FileUnits>,
    /// The library unit of each quantity once asked for: `None` when it could not be known
    /// (the error was raised).
    lib_time: Option<Result<f64, ()>>,
    lib_cap: Option<Result<f64, ()>>,
}

/// One unit in ps (`time`) or fF (`cap`), or `None` for a name the timer does not know.
fn factor(q: Quantity, u: &Unit) -> Option<f64> {
    let per = match q {
        Quantity::Time => match u.unit.as_str() {
            "s" => 1e12,
            "ms" => 1e9,
            "us" => 1e6,
            "ns" => 1e3,
            "ps" => 1.0,
            "fs" => 1e-3,
            _ => return None,
        },
        Quantity::Cap => match u.unit.as_str() {
            "F" => 1e15,
            "mF" => 1e12,
            "uF" => 1e9,
            "nF" => 1e6,
            "pF" => 1e3,
            "fF" => 1.0,
            _ => return None,
        },
    };
    Some(u.multiplier * per)
}

impl Units {
    /// Reads the `set_units` of every file. A unit name that is not known is `TIM0213`.
    pub(super) fn scan(cons: &Constraints, diags: &mut Vec<Diagnostic>) -> Units {
        let mut files = vec![FileUnits::default(); cons.files.len()];
        for k in &cons.cmds {
            let Cmd::SetUnits {
                time, capacitance, ..
            } = &k.cmd
            else {
                continue;
            };
            let Some(slot) = files.get_mut(k.file as usize) else {
                continue;
            };
            for (q, u) in [(Quantity::Time, time), (Quantity::Cap, capacitance)] {
                let Some(u) = u else { continue };
                match factor(q, u) {
                    Some(f) if f > 0.0 && f.is_finite() => {
                        let cur = match q {
                            Quantity::Time => &mut slot.time_ps,
                            Quantity::Cap => &mut slot.cap_ff,
                        };
                        match *cur {
                            Some(first) if first.to_bits() != f.to_bits() => diags.push(
                                Diagnostic::new(
                                    UNITS_CONFLICT,
                                    format!(
                                        "`{}` declares the {} unit as {first} {} and then as \
                                         {f} {}",
                                        cons.files.get(k.file as usize).map_or("", String::as_str),
                                        q.word(),
                                        q.base(),
                                        q.base()
                                    ),
                                )
                                .at(span(cons, k.file, k.at)),
                            ),
                            _ => *cur = Some(f),
                        }
                    }
                    _ => diags.push(
                        Diagnostic::new(
                            UNIT_NAME,
                            format!(
                                "`set_units` gives the {} unit `{} {}`; the timer knows {}",
                                q.word(),
                                u.multiplier,
                                u.unit,
                                match q {
                                    Quantity::Time => "s, ms, us, ns, ps and fs",
                                    Quantity::Cap => "F, mF, uF, nF, pF and fF",
                                }
                            ),
                        )
                        .at(span(cons, k.file, k.at)),
                    ),
                }
            }
        }
        Units {
            files,
            lib_time: None,
            lib_cap: None,
        }
    }
}

/// The location of a span in a file of `cons`.
pub(super) fn span(cons: &Constraints, file: u32, at: SrcSpan) -> craft_api::diag::Location {
    craft_api::diag::Location::Span {
        file: cons.files.get(file as usize).cloned().unwrap_or_default(),
        start: at.start.into(),
        end: at.end.into(),
    }
}

impl Cx<'_> {
    /// The factor that turns a value of `q` in file `file` into ps or fF, or `None` after a
    /// diagnostic when the unit cannot be known. `at` is the place of the value.
    pub(super) fn unit_factor(&mut self, q: Quantity, file: u32, at: SrcSpan) -> Option<f64> {
        let declared = self.units.files.get(file as usize).and_then(|f| match q {
            Quantity::Time => f.time_ps,
            Quantity::Cap => f.cap_ff,
        });
        if let Some(f) = declared {
            return Some(f);
        }
        let lib = self.library_unit(q, file, at)?;
        let slot = self.units.files.get_mut(file as usize)?;
        let noted = match q {
            Quantity::Time => &mut slot.noted_time,
            Quantity::Cap => &mut slot.noted_cap,
        };
        if !*noted {
            *noted = true;
            let name = self
                .cons
                .files
                .get(file as usize)
                .cloned()
                .unwrap_or_default();
            self.diags.push(
                Diagnostic::new(
                    UNITS_FROM_LIBRARY,
                    format!(
                        "`{name}` has no `set_units` for {}; using the library unit of {lib} {}",
                        q.word(),
                        q.base()
                    ),
                )
                .at(span(self.cons, file, at)),
            );
        }
        Some(lib)
    }

    /// The unit of `q` the libraries record, in ps or fF. Libraries without a record are left
    /// out; the rest must agree.
    fn library_unit(&mut self, q: Quantity, file: u32, at: SrcSpan) -> Option<f64> {
        let cache = match q {
            Quantity::Time => self.units.lib_time,
            Quantity::Cap => self.units.lib_cap,
        };
        if let Some(c) = cache {
            return c.ok();
        }
        let r = self.library_unit_uncached(q);
        let value = match r {
            Ok(v) => Some(v),
            Err(msg) => {
                let name = self
                    .cons
                    .files
                    .get(file as usize)
                    .cloned()
                    .unwrap_or_default();
                self.diags.push(
                    Diagnostic::new(
                        UNITS_UNKNOWN,
                        format!("`{name}` has no `set_units` for {} and {msg}", q.word()),
                    )
                    .at(span(self.cons, file, at)),
                );
                None
            }
        };
        match q {
            Quantity::Time => self.units.lib_time = Some(value.ok_or(())),
            Quantity::Cap => self.units.lib_cap = Some(value.ok_or(())),
        }
        value
    }

    fn library_unit_uncached(&self, q: Quantity) -> Result<f64, String> {
        let Some(libs) = self.libs else {
            return Err("the design has no libraries".to_owned());
        };
        let mut found: Option<(&str, f64)> = None;
        for l in &libs.libs {
            let Some(u) = l.library.source_units else {
                continue;
            };
            let v = match q {
                Quantity::Time => u.time_ps,
                Quantity::Cap => u.cap_ff,
            };
            match found {
                None => found = Some((&l.library.name, v)),
                Some((first, fv)) if fv.to_bits() != v.to_bits() => {
                    return Err(format!(
                        "the libraries disagree: `{first}` has {fv} {base}, `{}` has {v} {base}",
                        l.library.name,
                        base = q.base()
                    ));
                }
                Some(_) => {}
            }
        }
        found.map(|(_, v)| v).ok_or_else(|| {
            let names: Vec<_> = libs.libs.iter().map(|l| l.library.name.as_str()).collect();
            format!(
                "no library records the units of its source (libraries: {})",
                names.join(", ")
            )
        })
    }

    /// `value` of file `file` in ps, or `None` after a diagnostic.
    pub(super) fn ps(&mut self, value: f64, file: u32, at: SrcSpan) -> Option<f64> {
        let f = self.unit_factor(Quantity::Time, file, at)?;
        Some(value * f + 0.0)
    }

    /// `value` of file `file` in fF, or `None` after a diagnostic.
    pub(super) fn ff(&mut self, value: f64, file: u32, at: SrcSpan) -> Option<f64> {
        let f = self.unit_factor(Quantity::Cap, file, at)?;
        Some(value * f + 0.0)
    }
}
