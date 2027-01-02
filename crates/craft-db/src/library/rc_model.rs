//! The wire data of a library: an interconnect model file with the choices of the build.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use sc_rckit::Corner;
use sc_rckit::expected::{Design, NoMean, Tracks};
use sc_rckit::metals::{Break, Lost, Metal, metals};
use sc_rckit::vias::Stacks;
use serde::{Deserialize, Serialize};

use super::format::LibraryError;
use super::model::{Direction, Layer, LayerKind, Library, LibraryExtra};
use super::route::ViaDef;

/// The choices of the build that the file does not have.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RcChoices {
    /// The corner of the file that the library is for.
    pub corner: String,
    /// The temperature of the resistance in degrees Celsius.
    pub temp_c: f64,
    /// The share of the tracks taken as occupied where no placement or route says more.
    pub track_fill: f64,
    /// The wire layer of the file for each routing layer of the library, from the lowest; `None`
    /// for a layer that is left out.
    pub layers: Vec<Option<String>>,
    /// The wire layers and vias of the file without temperature coefficients whose resistance is
    /// taken as it is at the nominal temperature.
    pub nominal_resistance: Vec<String>,
}

/// The resistance and capacitance data of the wires and vias of a library.
#[derive(Debug, Clone)]
pub struct RcModel {
    file: Vec<u8>,
    corner: Arc<Corner>,
    choices: RcChoices,
}

impl PartialEq for RcModel {
    /// The corner follows from the file and the choices.
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file && self.choices == other.choices
    }
}

/// What follows the encoding of a library in its file, when there is anything.
#[derive(Serialize, Deserialize)]
struct Tail {
    extra: LibraryExtra,
    rc: Option<(RcChoices, Vec<u8>)>,
}

/// Adds the parts of `lib` that its encoding leaves out to the body `out`: nothing for a library
/// without them.
pub(super) fn add_tail(lib: &Library, out: Vec<u8>) -> Result<Vec<u8>, LibraryError> {
    if lib.extra.is_empty() && lib.rc_model.is_none() {
        return Ok(out);
    }
    let rc = lib.rc_model.as_ref();
    let tail = Tail {
        extra: lib.extra.clone(),
        rc: rc.map(|rc| (rc.choices.clone(), rc.file.clone())),
    };
    postcard::to_extend(&tail, out).map_err(|e| LibraryError::Decode(e.to_string()))
}

/// Reads what [`add_tail`] added into `lib`.
pub(super) fn read_tail(lib: &mut Library, bytes: &[u8]) -> Result<(), LibraryError> {
    if bytes.is_empty() {
        return Ok(());
    }
    let tail: Tail = postcard::from_bytes(bytes).map_err(|_| LibraryError::Layout)?;
    lib.extra = tail.extra;
    lib.rc_model = match tail.rc {
        Some((choices, file)) => {
            let rc = RcModel::new("rc_model", file, choices);
            let rc = rc.map_err(|d| LibraryError::Decode(format!("rc_model: {}", d.message)))?;
            Some(Arc::new(rc))
        }
        None => None,
    };
    Ok(())
}

/// The metals of a library in its model.
#[derive(Debug, Clone, PartialEq)]
pub struct RcStack {
    /// For each layer of the library its place in `metals`; `None` for a layer that is no routing
    /// layer or is left out.
    pub metal_of_layer: Vec<Option<usize>>,
    /// The metals in the model, from the lowest.
    pub metals: Vec<Metal>,
    /// The default wires of each metal.
    pub tracks: Vec<Tracks>,
    /// Where the next layer of the model is not that of the library.
    pub breaks: Vec<Break>,
}

impl RcModel {
    /// Reads the bytes of a model file; `name` is the file in messages.
    ///
    /// # Errors
    /// The error of the reader (`RCM` codes), one of them for a corner that the file does not have,
    /// and `RCM0302` for an entry of `nominal_resistance` that cannot be taken so.
    pub fn new(name: &str, file: Vec<u8>, choices: RcChoices) -> Result<Self, Diagnostic> {
        let corner = Corner::read(name, &file, &choices.corner, &choices.nominal_resistance)?;
        Ok(Self {
            file,
            corner: Arc::new(corner),
            choices,
        })
    }

    /// The corner of the file.
    #[must_use]
    pub fn corner(&self) -> &Arc<Corner> {
        &self.corner
    }

    /// The warning about the layers and vias whose resistance is that of another temperature;
    /// `None` when there are none.
    #[must_use]
    pub fn nominal_note(&self) -> Option<Diagnostic> {
        self.corner.nominal_note(self.choices.temp_c)
    }

    /// The choices of the build.
    #[must_use]
    pub fn choices(&self) -> &RcChoices {
        &self.choices
    }

    /// The metals of the library layers `layers` with `dbu` units per micron.
    ///
    /// # Errors
    /// The names without one layer in the model.
    pub fn stack(&self, layers: &[Layer], dbu: f64) -> Result<RcStack, Lost> {
        let mut in_file = self.choices.layers.iter();
        let (mut names, mut tracks) = (Vec::new(), Vec::new());
        let metal_of_layer = layers
            .iter()
            .map(|l| {
                let routing = l.kind == LayerKind::Routing;
                let name = routing.then(|| in_file.next()).flatten()?.as_deref()?;
                let across = if l.direction == Some(Direction::Horizontal) {
                    l.pitch.y
                } else {
                    l.pitch.x
                };
                names.push(name);
                tracks.push(Tracks {
                    width: f64::from(l.width) / dbu,
                    pitch: f64::from(across) / dbu,
                });
                Some(names.len() - 1)
            })
            .collect();
        let (metals, breaks) = metals(self.corner.rule(), &names)?;
        Ok(RcStack {
            metal_of_layer,
            metals,
            tracks,
            breaks,
        })
    }

    /// Checks the choices against the library layers `layers`.
    pub(crate) fn validate(&self, layers: &[Layer]) -> Result<(), LibraryError> {
        let bad = |what: &str| {
            Err(LibraryError::Invalid {
                what: format!("rc_model: {what}"),
            })
        };
        let c = &self.choices;
        if !c.temp_c.is_finite() || c.temp_c.to_bits() == (-0.0_f64).to_bits() {
            return bad("the temperature is not finite or is -0.0");
        }
        if !(c.track_fill > 0.0 && c.track_fill <= 1.0) {
            return bad("the track fill is not above 0 and at most 1");
        }
        let routing = layers.iter().filter(|l| l.kind == LayerKind::Routing);
        if routing.count() != c.layers.len() {
            return bad("not one layer name for each routing layer");
        }
        match self.stack(layers, 1.0) {
            Ok(_) => Ok(()),
            Err(lost) => bad(&format!(
                "the file {}",
                lost.text(&self.corner.layer_names())
            )),
        }
    }
}

impl RcStack {
    /// The capacitance of the via stacks between the metals, at the track fill of the build. The pads
    /// are those of the first default via between two metals, or of the first via, and as long as
    /// a wire is wide where there is none.
    ///
    /// # Errors
    /// The metal and the question that the model has no answer for.
    pub fn stacks(
        &self,
        rc: &RcModel,
        layers: &[Layer],
        vias: &[ViaDef],
        dbu: f64,
    ) -> Result<Stacks, (usize, NoMean)> {
        let mut pads: Vec<[f64; 2]> = self.tracks.iter().map(|t| [t.width; 2]).collect();
        for (i, l) in layers.iter().enumerate() {
            let Some(m) = self.metal_of_layer.get(i).copied().flatten() else {
                continue;
            };
            for (up, pad) in pads[m].iter_mut().enumerate() {
                let here = |v: &&ViaDef| [v.top, v.bottom][up].index() == i;
                let of = vias.iter().filter(here);
                let Some(v) = of.clone().find(|v| v.default).or(of.clone().next()) else {
                    continue;
                };
                let metal = v.shapes.iter().filter(|s| s.layer.index() == i);
                let Some(r) = metal.map(|s| s.rect).reduce(|a, b| a.union(&b)) else {
                    continue;
                };
                let (from, to) = if l.direction == Some(Direction::Horizontal) {
                    (r.lo.x, r.hi.x)
                } else {
                    (r.lo.y, r.hi.y)
                };
                *pad = (f64::from(to) - f64::from(from)) / dbu;
            }
        }
        Stacks::new(&self.design(rc), &pads, rc.choices.track_fill)
    }

    /// The metals with their default wires in the model `rc`.
    #[must_use]
    pub fn design<'a>(&'a self, rc: &'a RcModel) -> Design<'a> {
        Design {
            corner: &rc.corner,
            metals: &self.metals,
            tracks: &self.tracks,
        }
    }
}
