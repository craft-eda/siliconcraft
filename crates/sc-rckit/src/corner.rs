//! A corner of a file, ready for questions.

use craft_api::diag::Diagnostic;
use sc_rcmodel::content::{Content, Corner as Sets, ResistanceSet, Role};
use sc_rcmodel::rule::{Covers, Lack, LayerId, Rule, Wire};
use sc_rcmodel::{Fault, Kit, Limits};

use crate::codes::{RCM0301, RCM0302, RCM0303, RCM0304, RCM0305, code};
use crate::metals::Metal;

/// The faults that one message has at most.
const FAULTS: usize = 5;

/// The metal around a cut below and above it: the ends along `x` and along `y` in um, from its middle.
pub type Pads = [[[f64; 2]; 2]; 2];

/// The reason where only the temperature is in the way.
const NOMINAL_ONLY: &str = "the source gives no temperature coefficients for it, and the temperature is not its nominal one (see `nominal_resistance`)";

/// A file that was read, with one of its corners.
#[derive(Debug)]
pub struct Corner {
    kit: Kit,
    rule: Rule,
    name: String,
    /// The layers and the kinds of vias whose resistance is taken as it is at the nominal temperature.
    nominal_wires: Vec<LayerId>,
    nominal_vias: Vec<String>,
    nominal_temperature: Option<f64>,
}

/// The faults as one diagnostic: the code of the first one, and all of them up to a limit in the text.
fn diagnostic(file: &str, first: &Fault, faults: &[Fault]) -> Diagnostic {
    let of = |f: &Fault| {
        if f.place.is_empty() {
            f.text.clone()
        } else {
            format!("{}: {}", f.place, f.text)
        }
    };
    let mut text: Vec<String> = faults.iter().take(FAULTS).map(of).collect();
    if faults.len() > FAULTS {
        text.push(format!("and {} more", faults.len() - FAULTS));
    }
    Diagnostic::new(code(first.code), format!("`{file}`: {}", text.join("; ")))
}

fn find<'a, T>(all: &'a [(String, T)], name: &str) -> Option<&'a T> {
    all.iter().find(|x| x.0 == name).map(|x| &x.1)
}

/// The set of resistance of a corner, and the one that it is like.
fn resistance<'a>(c: &'a Content, sets: &Sets) -> Vec<&'a ResistanceSet> {
    let own = find(&c.resistance, &sets.resistance);
    let like = own.and_then(|s| find(&c.resistance, s.like.as_ref()?));
    own.into_iter().chain(like).collect()
}

/// Whether the thickness of a layer follows the density of the metal around in a corner. Its own set of geometry has the
/// metal whole, or the set that it is like.
fn follows_density(c: &Content, sets: &Sets, layer: &str) -> bool {
    let own = find(&c.geometry, &sets.geometry);
    let like = own.and_then(|s| find(&c.geometry, s.like.as_ref()?));
    let metal = own
        .into_iter()
        .chain(like)
        .find_map(|s| find(&s.metals, layer));
    metal.is_some_and(|m| m.thickness_change.is_some())
}

/// The wires and the kinds of vias of a corner with a resistance, by name, each with whether it has
/// coefficients.
fn known(c: &Content, sets: &Sets) -> [Vec<(String, bool)>; 2] {
    let all = resistance(c, sets);
    let wires = c.layers.iter().filter_map(|(name, _)| {
        let w = all.iter().find_map(|s| find(&s.wires, name))?;
        Some((name.clone(), w.coefficients.is_some()))
    });
    let vias = c.vias.iter().filter_map(|(name, _)| {
        let v = all.iter().find_map(|s| find(&s.vias, name))?;
        Some((name.clone(), v.coefficients.is_some()))
    });
    [wires.collect(), vias.collect()]
}

impl Corner {
    /// Reads the bytes of a file and makes the corner `name` ready. `file` is the file in messages. The
    /// layers and kinds of vias `nominal` have the resistance of the nominal temperature at every one.
    ///
    /// # Errors
    /// What is wrong with the file (`RCM01`), a corner that it does not have (`RCM0301`), an entry of
    /// `nominal` that cannot be taken so (`RCM0302`), or a scale of the design (`RCM0304`).
    pub fn read(
        file: &str,
        bytes: &[u8],
        name: &str,
        nominal: &[String],
    ) -> Result<Self, Diagnostic> {
        let kit = match Kit::read(bytes, &Limits::default()) {
            Ok(kit) => kit,
            Err(faults) => {
                // The reader gives the warnings with the errors.
                let errors: Vec<Fault> = faults
                    .iter()
                    .filter(|f| f.code.severity == sc_rcmodel::Severity::Error)
                    .cloned()
                    .collect();
                let all = if errors.is_empty() { faults } else { errors };
                return Err(match all.first() {
                    Some(first) => diagnostic(file, first, &all),
                    None => Diagnostic::new(
                        code(sc_rcmodel::RCM0101),
                        format!("`{file}` cannot be read"),
                    ),
                });
            }
        };
        let c = kit.content();
        if c.drawn_scale.to_bits() != 1.0_f64.to_bits() {
            return Err(Diagnostic::new(
                RCM0304,
                format!("`{file}` has the `drawn_scale` {}", c.drawn_scale),
            ));
        }
        let Some(sets) = find(&c.corners, name) else {
            let all: Vec<&str> = c.corners.iter().map(|c| c.0.as_str()).collect();
            return Err(Diagnostic::new(
                RCM0301,
                format!(
                    "`{file}` has no corner `{name}`; its corners are {}",
                    all.join(", ")
                ),
            ));
        };
        let rule = Rule::new(&kit, Some(name))
            .map_err(|f| diagnostic(file, &f, std::slice::from_ref(&f)))?;
        let (wires, vias) = taken(file, &known(c, sets), nominal)?;
        let temperature = resistance(c, sets);
        let mut temperature = temperature.iter().filter_map(|s| s.nominal_temperature);
        Ok(Self {
            nominal_temperature: temperature.next(),
            nominal_wires: wires.iter().filter_map(|w| rule.layer(w)).collect(),
            nominal_vias: vias,
            name: name.to_owned(),
            rule,
            kit,
        })
    }

    /// The rule that answers for the corner.
    #[must_use]
    pub fn rule(&self) -> &Rule {
        &self.rule
    }

    /// The content of the file.
    #[must_use]
    pub fn content(&self) -> &Content {
        self.kit.content()
    }

    /// The name of the corner.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The names of the layers with wires, for a message.
    #[must_use]
    pub fn layer_names(&self) -> String {
        let wires = self.rule.layers();
        let wires = wires.filter(|(_, l)| matches!(l.role, Role::Routing | Role::Local));
        let names: Vec<&str> = wires.map(|(_, l)| l.name.as_str()).collect();
        names.join(", ")
    }

    /// The warnings of the reader about the file, which is `file` in messages: one for each code.
    #[must_use]
    pub fn notes(&self, file: &str) -> Vec<Diagnostic> {
        let notes = self.kit.notes();
        let mut codes: Vec<&str> = notes.iter().map(|n| n.code.id).collect();
        codes.sort_unstable();
        codes.dedup();
        let of = |id: &str| {
            let same: Vec<Fault> = notes.iter().filter(|n| n.code.id == id).cloned().collect();
            same.first().map(|first| diagnostic(file, first, &same))
        };
        codes.into_iter().filter_map(of).collect()
    }

    /// The warning about the layers and vias whose resistance is that of another temperature than `temp_c`;
    /// `None` when there are none.
    #[must_use]
    pub fn nominal_note(&self, temp_c: f64) -> Option<Diagnostic> {
        let wires = self.nominal_wires.iter();
        let wires = wires.filter_map(|w| Some(self.rule.info(*w)?.name.as_str()));
        let vias = self.nominal_vias.iter().map(String::as_str);
        let names: Vec<&str> = wires.chain(vias).collect();
        let at = self.nominal_temperature?;
        if names.is_empty() || at.total_cmp(&temp_c).is_eq() {
            return None;
        }
        Some(Diagnostic::new(
            RCM0303,
            format!(
                "the wires are for {temp_c} degrees Celsius and have the resistance of {} at {at} degrees; their values at {temp_c} degrees are not published",
                names.join(", ")
            ),
        ))
    }

    /// The warning about those of the metals of a design whose thickness follows the density of the metal around: it is
    /// taken as the nominal one. `None` when there are none.
    #[must_use]
    pub fn thickness_note(&self, metals: &[Metal]) -> Option<Diagnostic> {
        let c = self.content();
        let sets = find(&c.corners, &self.name)?;
        let names = metals.iter().filter_map(|m| self.rule.info(m.layer));
        let names = names.map(|l| l.name.as_str());
        let names: Vec<&str> = names.filter(|n| follows_density(c, sets, n)).collect();
        (!names.is_empty()).then(|| {
            Diagnostic::new(
                RCM0305,
                format!(
                    "in the corner `{}` the thickness of {} follows the density of the metal around; this is not applied, and the resistance and the capacitance are for the nominal thickness",
                    self.name,
                    names.join(", ")
                ),
            )
        })
    }

    /// The resistance of a wire in kOhm/um at a temperature in degrees Celsius.
    ///
    /// # Errors
    /// Why there is none.
    pub fn kohm_per_um(&self, wire: &Wire, temp_c: f64) -> Result<f64, &'static str> {
        let nominal = self.nominal_wires.contains(&wire.layer);
        self.at(temp_c, nominal, |t| {
            self.rule.ohm_per_um(wire, t, None).map(|(r, _)| r)
        })
    }

    /// An answer in ohm as kOhm, at `temp_c` or for `nominal` at the nominal temperature.
    fn at(
        &self,
        temp_c: f64,
        nominal: bool,
        ohm: impl Fn(f64) -> Result<f64, Lack>,
    ) -> Result<f64, &'static str> {
        let own = self.nominal_temperature;
        let found = ohm(own.filter(|_| nominal).unwrap_or(temp_c));
        found.map(|r| r / 1000.0).map_err(|lack| {
            if own.is_some_and(|t| ohm(t).is_ok()) {
                NOMINAL_ONLY
            } else {
                lack.why
            }
        })
    }

    /// The resistance in kOhm of one cut of `size` from the layer `lower` to `upper`, at a temperature in
    /// degrees Celsius.
    ///
    /// # Errors
    /// Why there is none.
    pub fn via_kohm(
        &self,
        [lower, upper]: [LayerId; 2],
        size: [f64; 2],
        [low, high]: Pads,
        temp_c: f64,
    ) -> Result<f64, &'static str> {
        let via = self.rule.via(Some(lower), upper, size);
        let via = via.ok_or("the file has no via of this size between the two layers")?;
        let length = |[a, b]: [f64; 2]| b - a;
        let both = [0, 1].map(|k| length([low[k][0].max(high[k][0]), low[k][1].min(high[k][1])]));
        if both.iter().any(|l| *l <= 0.0) {
            return Err("its two pads do not overlap");
        }
        // The length of metal over the cut is no longer than the metal, and can be longer than the cut.
        let covers = Covers {
            both: Some(both),
            upper: Some(high.map(length)),
        };
        let nominal = self.is_nominal([lower, upper], size);
        self.at(temp_c, nominal, |t| {
            self.rule.via_ohm(via, size, &covers, t)
        })
    }

    /// Whether the via between two layers with a cut of this size has its nominal resistance at every
    /// temperature.
    fn is_nominal(&self, layers: [LayerId; 2], size: [f64; 2]) -> bool {
        if self.nominal_vias.is_empty() {
            return false;
        }
        let [lower, upper] = layers.map(|l| self.rule.info(l).map(|l| l.name.as_str()));
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-6;
        let fits = |s: &[f64; 2]| {
            (close(s[0], size[0]) && close(s[1], size[1]))
                || (close(s[0], size[1]) && close(s[1], size[0]))
        };
        let mut kinds = self.content().vias.iter();
        let kind = kinds.find(|(_, v)| {
            let of_size = v.sizes.as_ref().is_none_or(|s| s.iter().any(fits));
            v.lower.as_deref() == lower && Some(v.upper.as_str()) == upper && of_size
        });
        kind.is_some_and(|(name, _)| self.nominal_vias.contains(name))
    }
}

/// The entries of `nominal` that are wires, and those that are vias.
fn taken(
    file: &str,
    [wires, vias]: &[Vec<(String, bool)>; 2],
    nominal: &[String],
) -> Result<(Vec<String>, Vec<String>), Diagnostic> {
    let without = |all: &[(String, bool)], name: &str| all.iter().any(|x| x.0 == name && !x.1);
    for (i, name) in nominal.iter().enumerate() {
        let why = if nominal[..i].contains(name) {
            "is there twice"
        } else if without(wires, name) || without(vias, name) {
            continue;
        } else {
            "is no layer or via with a resistance and without temperature coefficients"
        };
        let list = wires.iter().chain(vias).filter(|x| !x.1);
        let list: Vec<&str> = list.map(|x| x.0.as_str()).collect();
        let list = if list.is_empty() {
            "it has none".to_owned()
        } else {
            format!("those are {}", list.join(", "))
        };
        return Err(Diagnostic::new(
            RCM0302,
            format!("the entry `{name}` of `nominal_resistance` {why} in `{file}`; {list}"),
        ));
    }
    let of = |all: &[(String, bool)]| {
        let of = nominal.iter().filter(|n| without(all, n));
        of.cloned().collect()
    };
    Ok((of(wires), of(vias)))
}
