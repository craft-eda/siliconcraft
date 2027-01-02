//! The source of the rates of `timing.wire = table`: the extraction tables of the library or its
//! model of the wires.

use craft_db::library::{Direction, Layer, LayerKind, RcModel, ViaDef};
use craft_rckit::expected::{Expected, NoMean};
use craft_rckit::vias::Stacks;
use craft_rcx_rules::{Expect, Fill, MetalGeom, Rules};
use sc_grid::rates::{ViaCap, WireRates};

/// The wire data of a library.
#[derive(Clone, Copy)]
pub enum WireData<'a> {
    /// The extraction tables.
    Tables(&'a Rules),
    /// The model.
    Model(&'a RcModel),
}

impl<'a> From<&'a Rules> for WireData<'a> {
    fn from(r: &'a Rules) -> Self {
        WireData::Tables(r)
    }
}

/// The expected rates of the wires of each metal.
pub enum Rates {
    /// From the extraction tables.
    Tables(Expect),
    /// From the model.
    Model(ModelRates),
}

/// The expected capacitance from a model, by metal number.
pub struct ModelRates {
    expected: Expected,
    /// The via stacks between the metals of `expected`.
    stacks: Stacks,
    /// For each metal number less 1: its place in `expected`, `None` for a layer that the model
    /// leaves out.
    place: Vec<Option<usize>>,
    /// For each place in `expected` the metal number less 1.
    number: Vec<usize>,
    /// For each metal number less 1.
    horizontal: Vec<bool>,
    width_um: Vec<f64>,
}

impl ModelRates {
    /// The rates of the routing layers of `layers`, numbered from the lowest.
    ///
    /// # Errors
    /// The name of a layer that the model has no answer for. The build of a library asks for the
    /// same wires, but only at one fill.
    fn new(rc: &RcModel, layers: &[Layer], vias: &[ViaDef], dbu: f64) -> Result<Self, String> {
        let stack = rc
            .stack(layers, dbu)
            .map_err(|lost| format!("the model has no layer {}", lost.join(", ")))?;
        let routing = || {
            layers
                .iter()
                .zip(&stack.metal_of_layer)
                .filter(|(l, _)| l.kind == LayerKind::Routing)
        };
        let place: Vec<Option<usize>> = routing().map(|(_, m)| *m).collect();
        let number: Vec<usize> = (0..place.len()).filter(|&i| place[i].is_some()).collect();
        let lacks = |(m, why): (usize, NoMean)| {
            let name = routing()
                .find(|(_, p)| **p == Some(m))
                .map(|(l, _)| &l.name);
            format!(
                "the model has no capacitance for a default wire of {}: {why:?}",
                name.map_or("a layer", String::as_str)
            )
        };
        let expected = Expected::new(&stack.design(rc)).map_err(lacks)?;
        let stacks = stack.stacks(rc, layers, vias, dbu).map_err(lacks)?;
        Ok(Self {
            expected,
            stacks,
            place,
            number,
            horizontal: routing()
                .map(|(l, _)| l.direction == Some(Direction::Horizontal))
                .collect(),
            width_um: routing().map(|(l, _)| f64::from(l.width) / dbu).collect(),
        })
    }

    /// The share of the tracks of the metal at `place` of the model that lie across a wire of
    /// direction `horizontal` and are occupied: supply wires of every layer, signal wires only of
    /// one that runs across.
    fn cover(&self, place: Option<usize>, horizontal: bool, fills: &[Fill]) -> f64 {
        let Some(&k) = place.and_then(|p| self.number.get(p)) else {
            return 0.0;
        };
        let f = fills.get(k).copied().unwrap_or_default();
        let signal = if self.horizontal[k] == horizontal {
            0.0
        } else {
            f.signal
        };
        Fill {
            signal,
            supply: f.supply,
        }
        .total()
    }
}

impl ModelRates {
    /// The capacitance at the vias of `metal` (from 1); `lowest` for the lowest layer of a route, whose
    /// pins are on the metal below.
    fn via_cap(&self, metal: usize, lowest: bool) -> ViaCap {
        let k = metal.wrapping_sub(1);
        let Some(i) = self.place.get(k).copied().flatten() else {
            return ViaCap::default();
        };
        let s = &self.stacks;
        // The metal of the pins: nothing of the stack down to it is known when the model leaves it out.
        let pin = k.checked_sub(1).and_then(|p| self.place[p]);
        let down = |wire: bool| {
            let at = if wire {
                s.wire_end(i, false)
            } else {
                s.landing(i)
            };
            pin.filter(|_| lowest)
                .map_or(0.0, |pin| s.stack(pin, i, [false, wire]) - at)
        };
        ViaCap {
            end: s.more_end(i, self.width_um[k]),
            landing: s.more_landing(i, self.width_um[k]),
            cut: s.lost(i, 0),
            cut_wire: s.lost(i, 1) - s.lost(i, 0),
            down: [down(false), down(true)],
        }
    }
}

impl ModelRates {
    /// The metals of a route on `metals` (from 1, from the lowest) whose part of the capacitance of a via is
    /// not in the model: the layer of the pins that it leaves out, and one without ends or overlap.
    fn lacks(&self, metals: &[usize]) -> Vec<usize> {
        let pins = metals.first().and_then(|m| m.checked_sub(1));
        let all = pins
            .into_iter()
            .filter(|m| *m > 0)
            .chain(metals.iter().copied());
        all.filter(|m| match self.place.get(m - 1).copied().flatten() {
            Some(i) => self.stacks.unknown.contains(&i),
            None => true,
        })
        .collect()
    }
}

impl WireRates for ModelRates {
    fn metal_count(&self) -> usize {
        self.place.len()
    }

    fn rate(&self, metal: usize, neighbour: f64, fills: &[Fill]) -> f64 {
        let k = metal.wrapping_sub(1);
        // A route on a layer without data is refused before a rate is asked for.
        let Some(i) = self.place.get(k).copied().flatten() else {
            return f64::NAN;
        };
        let cover =
            [i.checked_sub(1), Some(i + 1)].map(|o| self.cover(o, self.horizontal[k], fills));
        self.expected
            .capacitance(i, neighbour, cover)
            .unwrap_or(f64::NAN)
    }
}

impl Rates {
    /// The rates of `data` on the layers `layers` of a library with `dbu` units per micron.
    ///
    /// # Errors
    /// The text of a model that does not answer for a layer.
    pub(super) fn new(
        data: WireData<'_>,
        (layers, vias): (&[Layer], &[ViaDef]),
        dbu: f64,
    ) -> Result<Self, String> {
        let rules = match data {
            WireData::Model(rc) => return ModelRates::new(rc, layers, vias, dbu).map(Rates::Model),
            WireData::Tables(r) => r,
        };
        let geoms: Vec<MetalGeom> = layers
            .iter()
            .filter(|l| l.kind == LayerKind::Routing)
            .map(|l| {
                let horizontal = l.direction == Some(Direction::Horizontal);
                let pitch = if horizontal { l.pitch.y } else { l.pitch.x };
                MetalGeom {
                    width_um: f64::from(l.width) / dbu,
                    pitch_um: f64::from(pitch) / dbu,
                    horizontal,
                }
            })
            .collect();
        Ok(Rates::Tables(Expect::new(rules, &geoms)))
    }

    /// The default width of a metal (from 1) in um; `None` for one without data.
    #[must_use]
    pub fn width_um(&self, metal: usize) -> Option<f64> {
        match self {
            Rates::Tables(e) => e.geom(metal).map(|g| g.width_um),
            Rates::Model(m) => {
                let k = metal.checked_sub(1)?;
                m.place.get(k).copied().flatten()?;
                m.width_um.get(k).copied()
            }
        }
    }

    /// The resistance per um of a metal (from 1) where the tables have one of their own. A model
    /// has given it to the layer of the library.
    #[must_use]
    pub fn res_per_um(&self, metal: usize) -> Option<f64> {
        match self {
            Rates::Tables(e) => e.res_per_um(metal),
            Rates::Model(_) => None,
        }
    }

    /// The capacitance at the vias of a metal (from 1) of a route, `lowest` for its lowest layer. The
    /// tables have none.
    #[must_use]
    pub fn via_cap(&self, metal: usize, lowest: bool) -> ViaCap {
        match self {
            Rates::Tables(_) => ViaCap::default(),
            Rates::Model(m) => m.via_cap(metal, lowest),
        }
    }

    /// The metals (from 1) among `metals`, those of a route from the lowest, and the metal of its pins whose part
    /// of the capacitance of a via is not in the model. The tables have none of any, which is no lack.
    #[must_use]
    pub fn lacks_via_cap(&self, metals: &[usize]) -> Vec<usize> {
        match self {
            Rates::Tables(_) => Vec::new(),
            Rates::Model(m) => m.lacks(metals),
        }
    }

    /// As the field of the rates asks them.
    #[must_use]
    pub fn as_rates(&self) -> &dyn WireRates {
        match self {
            Rates::Tables(e) => e,
            Rates::Model(m) => m,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Point;
    use craft_db::library::RcChoices;

    fn layer(name: &str, kind: LayerKind, horizontal: bool) -> Layer {
        Layer {
            name: name.to_owned(),
            kind,
            direction: Some(if horizontal {
                Direction::Horizontal
            } else {
                Direction::Vertical
            }),
            pitch: Point { x: 400, y: 400 },
            offset: Point { x: 0, y: 0 },
            width: 200,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
            masks: None,
        }
    }

    /// The rates of m1, m2 and m3 from a made-up file, without the layers `out`.
    fn rates(out: &[&str]) -> Rates {
        let names = ["m1", "m2", "m3"];
        let kept: Vec<&str> = names.into_iter().filter(|n| !out.contains(n)).collect();
        let second = craft_rckit::testing::Second::Plates;
        let bytes = craft_rckit::testing::bytes(craft_rckit::testing::content(&kept, second));
        let choices = RcChoices {
            corner: "test".to_owned(),
            temp_c: 25.0,
            track_fill: 0.5,
            nominal_resistance: Vec::new(),
            layers: names
                .iter()
                .map(|n| (!out.contains(n)).then(|| (*n).to_owned()))
                .collect(),
        };
        let rc = RcModel::new("m", bytes, choices).unwrap();
        let layers = [
            layer("m1", LayerKind::Routing, true),
            layer("v1", LayerKind::Cut, true),
            layer("m2", LayerKind::Routing, false),
            layer("v2", LayerKind::Cut, true),
            layer("m3", LayerKind::Routing, true),
        ];
        Rates::new(WireData::Model(&rc), (&layers, &[]), 1000.0).unwrap()
    }

    /// Breaks when the layer of the pins that the model leaves out is not named, or takes the value of another
    /// layer.
    #[test]
    fn the_layer_of_the_pins_is_named_when_the_model_leaves_it_out() {
        let whole = rates(&[]);
        assert_eq!(whole.lacks_via_cap(&[2, 3]), [] as [usize; 0]);
        assert!(whole.via_cap(2, true).down[1] > 0.0);
        let without = rates(&["m1"]);
        assert_eq!(without.lacks_via_cap(&[2, 3]), [1]);
        assert_eq!(without.lacks_via_cap(&[3]), [] as [usize; 0]);
        let cap = without.via_cap(2, true);
        assert!(cap.end > 0.0, "{cap:?}");
        assert!(cap.down.iter().all(|c| c.abs() < 1e-12), "{cap:?}");
    }
}
