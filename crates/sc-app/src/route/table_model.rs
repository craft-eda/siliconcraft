//! The source of the rates of `timing.wire = table`: the extraction tables of the library or its
//! model of the wires.

use sc_db::library::{Direction, Layer, LayerKind, RcModel};
use sc_grid::rates::WireRates;
use sc_rckit::expected::Expected;
use sc_rcx_rules::{Expect, Fill, MetalGeom, Rules};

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
    fn new(rc: &RcModel, layers: &[Layer], dbu: f64) -> Result<Self, String> {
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
        let expected = Expected::new(&stack.design(rc)).map_err(|(m, why)| {
            let name = routing()
                .find(|(_, p)| **p == Some(m))
                .map(|(l, _)| &l.name);
            format!(
                "the model has no capacitance for a default wire of {}: {why:?}",
                name.map_or("a layer", String::as_str)
            )
        })?;
        Ok(Self {
            expected,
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
    pub(super) fn new(data: WireData<'_>, layers: &[Layer], dbu: f64) -> Result<Self, String> {
        let rules = match data {
            WireData::Model(rc) => return ModelRates::new(rc, layers, dbu).map(Rates::Model),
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

    /// As the field of the rates asks them.
    #[must_use]
    pub fn as_rates(&self) -> &dyn WireRates {
        match self {
            Rates::Tables(e) => e,
            Rates::Model(m) => m,
        }
    }
}
