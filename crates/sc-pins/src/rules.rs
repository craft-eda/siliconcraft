//! The pin rules of a step: boundary, layers, spacing and corner keep-out, from the request
//! of the step and the layers of the library.
//!
//! The rules and their defaults follow the reference pin placer (`OpenROAD` `place_pins` at
//! commit `6556255d`). Its user guide gives the die edge, a layer per track direction and a
//! minimum spacing of two tracks; its source (`IOPlacer.h` `num_tracks_offset_`,
//! `IOPlacer::findLayerSlots`) gives the corner keep-out of 15 tracks of the edge layer, at
//! most 1 micron. Each default taken is the note `PIN0001`.

use sc_api::diag::Diagnostic;
use sc_core::geom::Rect;
use sc_core::id::LayerId;
use sc_core::units::DbuPerMicron;
use sc_db::library::{Direction, Layer, LayerKind};

use crate::codes;
use crate::slots::{Edge, EdgeLayer, Slot, SlotGrid, SlotRules, pin_shape};

/// The default minimum spacing of pins in tracks, from the user guide of the reference pin
/// placer: "the length of two routing tracks between each pin".
pub const DEFAULT_MIN_SPACING_TRACKS: u32 = 2;

/// The default corner keep-out in tracks of the edge layer, at most
/// [`DEFAULT_CORNER_KEEPOUT_MAX_UM`]: the source of the reference pin placer. Its user guide
/// gives no value.
pub const DEFAULT_CORNER_KEEPOUT_TRACKS: i64 = 15;

/// The cap of the default corner keep-out in microns, from the same source.
pub const DEFAULT_CORNER_KEEPOUT_MAX_UM: i64 = 1;

/// The boundary the pins sit on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinBoundary {
    /// The die edge, the default of the reference pin placer.
    Die,
    /// The core edge.
    Core,
}

impl PinBoundary {
    /// `die` or `core`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PinBoundary::Die => "die",
            PinBoundary::Core => "core",
        }
    }
}

/// The pin rules a step was given. `None` takes the default with the note `PIN0001`. The
/// parameter names of the messages (`io_edge`, `io_min_spacing_tracks`,
/// `io_corner_keepout_um`) are those of every step that takes pin rules.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PinRequest {
    /// The boundary. `None`: the die.
    pub boundary: Option<PinBoundary>,
    /// The minimum spacing between pins in tracks, above 0. `None`:
    /// [`DEFAULT_MIN_SPACING_TRACKS`].
    pub min_spacing_tracks: Option<u32>,
    /// The distance from each corner, in microns, that holds no pin, 0 or more. `None`:
    /// [`DEFAULT_CORNER_KEEPOUT_TRACKS`] tracks of the edge layer, at most
    /// [`DEFAULT_CORNER_KEEPOUT_MAX_UM`] micron.
    pub corner_keepout_um: Option<f64>,
}

impl PinRequest {
    /// Checks the values that are given (`PIN0005`), without the library.
    ///
    /// # Errors
    /// `PIN0005` for a spacing of 0 or a keep-out that is negative or not finite.
    pub fn check(&self) -> Result<(), Diagnostic> {
        if self.min_spacing_tracks == Some(0) {
            return Err(Diagnostic::new(
                codes::BAD_RULE,
                "io_min_spacing_tracks is 0; it must be above 0",
            ));
        }
        if let Some(k) = self.corner_keepout_um
            && !(k >= 0.0 && k.is_finite())
        {
            return Err(Diagnostic::new(
                codes::BAD_RULE,
                format!("io_corner_keepout_um is {k}; it must be a finite number, 0 or more"),
            ));
        }
        Ok(())
    }
}

/// The layers of the pins: one for the bottom and top edges (vertical tracks), one for the left
/// and right edges (horizontal tracks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinLayers {
    /// The layer of the bottom and top edges.
    pub bottom_top: LayerId,
    /// The layer of the left and right edges.
    pub left_right: LayerId,
}

impl PinLayers {
    /// The layer of `edge`.
    #[must_use]
    pub fn of(&self, edge: Edge) -> LayerId {
        if edge.along_x() {
            self.bottom_top
        } else {
            self.left_right
        }
    }
}

/// A direction in lower case, or `none`.
fn direction_name(d: Option<Direction>) -> &'static str {
    match d {
        Some(Direction::Horizontal) => "horizontal",
        Some(Direction::Vertical) => "vertical",
        Some(Direction::Diag45) => "diag45",
        Some(Direction::Diag135) => "diag135",
        None => "none",
    }
}

/// The layers of the pins from `io`, a routing layer of `layers`: a vertical `io` serves the
/// bottom and top edges, a horizontal one the left and right edges, and the other edges take
/// the next routing layer above it, which must have the other preferred direction. This pairing
/// is our rule; it gives the layer pair that the reference flow takes on the corpus kits.
///
/// # Errors
/// `PIN0002` when `io` has no horizontal or vertical direction, no routing layer is above it,
/// or the layer above has no other direction.
pub fn layer_pair(layers: &[Layer], io: LayerId) -> Result<PinLayers, Diagnostic> {
    let i = io.raw() as usize;
    let l = layers.get(i).ok_or_else(|| {
        Diagnostic::new(
            codes::LAYER_PAIR,
            format!("io_layer is layer {i}, past the {} layers", layers.len()),
        )
    })?;
    let fail = |why: String| {
        Diagnostic::new(
            codes::LAYER_PAIR,
            format!(
                "io_layer {} serves one edge direction and the other takes the next routing layer above it; {why}",
                l.name
            ),
        )
    };
    if !matches!(
        l.direction,
        Some(Direction::Horizontal | Direction::Vertical)
    ) {
        return Err(fail(format!(
            "{} has the direction {}, not horizontal or vertical",
            l.name,
            direction_name(l.direction)
        )));
    }
    let above = layers
        .iter()
        .enumerate()
        .skip(i + 1)
        .find(|(_, x)| x.kind == LayerKind::Routing);
    let Some((j, next)) = above else {
        return Err(fail(format!("no routing layer is above {}", l.name)));
    };
    let next_id = LayerId::new(u32::try_from(j).map_err(|_| fail("too many layers".into()))?);
    match (l.direction, next.direction) {
        (Some(Direction::Vertical), Some(Direction::Horizontal)) => Ok(PinLayers {
            bottom_top: io,
            left_right: next_id,
        }),
        (Some(Direction::Horizontal), Some(Direction::Vertical)) => Ok(PinLayers {
            bottom_top: next_id,
            left_right: io,
        }),
        _ => Err(fail(format!(
            "the next routing layer {} has the direction {}, and {} has {}",
            next.name,
            direction_name(next.direction),
            l.name,
            direction_name(l.direction)
        ))),
    }
}

/// The resolved pin rules: boundary, layers, slot rules and the notes of the defaults taken.
#[derive(Clone, Debug)]
pub struct PinRules {
    /// The boundary.
    pub boundary: PinBoundary,
    /// The layers.
    pub layers: PinLayers,
    /// The slot rules, in DBU.
    pub slots: SlotRules,
    /// The layer names, bottom and top first.
    names: [String; 2],
    /// The layer widths in DBU, bottom and top first.
    widths: [i32; 2],
    /// One note `PIN0001` per rule that took its default.
    pub notes: Vec<Diagnostic>,
}

/// The pin rules of `req` on the pin layers of `io` (see [`layer_pair`]).
///
/// # Errors
/// `PIN0005` (see [`PinRequest::check`]) and a keep-out past the coordinate range, `PIN0002`
/// (see [`layer_pair`]), `PIN0003` when a layer has no track pitch above 0 along its edges
/// (x for the bottom and top layer, y for the left and right layer).
pub fn resolve(
    layers: &[Layer],
    io: LayerId,
    dbu_per_micron: u32,
    req: &PinRequest,
) -> Result<PinRules, Diagnostic> {
    req.check()?;
    let pair = layer_pair(layers, io)?;
    let (bt, lr) = (
        &layers[pair.bottom_top.raw() as usize],
        &layers[pair.left_right.raw() as usize],
    );
    for (l, along, pitch) in [(bt, "x", bt.pitch.x), (lr, "y", lr.pitch.y)] {
        if pitch <= 0 {
            return Err(Diagnostic::new(
                codes::PITCH,
                format!(
                    "I/O pin layer {} has the track pitch {pitch} DBU along {along}, the direction of its edges; pin slots need a pitch above 0",
                    l.name
                ),
            ));
        }
    }
    let mut notes = Vec::new();
    let boundary = req.boundary.unwrap_or_else(|| {
        notes.push(Diagnostic::new(
            codes::DEFAULT,
            "io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer",
        ));
        PinBoundary::Die
    });
    let tracks = req.min_spacing_tracks.unwrap_or_else(|| {
        notes.push(Diagnostic::new(
            codes::DEFAULT,
            format!(
                "io_min_spacing_tracks is not given: {DEFAULT_MIN_SPACING_TRACKS} tracks between I/O pins, the default of the reference pin placer"
            ),
        ));
        DEFAULT_MIN_SPACING_TRACKS
    });
    let (bt_pitch, lr_pitch) = (i64::from(bt.pitch.x), i64::from(lr.pitch.y));
    let (bt_keep, lr_keep) = if let Some(k) = req.corner_keepout_um {
        let v = DbuPerMicron::new(dbu_per_micron)
            .ok()
            .and_then(|u| u.to_dbu_ceil(k).ok())
            .map(i64::from)
            .ok_or_else(|| {
            Diagnostic::new(
                codes::BAD_RULE,
                format!(
                    "io_corner_keepout_um is {k}; it must be at most the largest coordinate at {dbu_per_micron} DBU per micron"
                ),
            )
        })?;
        (v, v)
    } else {
        let cap = DEFAULT_CORNER_KEEPOUT_MAX_UM * i64::from(dbu_per_micron);
        let bt_keep = (DEFAULT_CORNER_KEEPOUT_TRACKS * bt_pitch).min(cap);
        let lr_keep = (DEFAULT_CORNER_KEEPOUT_TRACKS * lr_pitch).min(cap);
        notes.push(Diagnostic::new(
            codes::DEFAULT,
            format!(
                "io_corner_keepout_um is not given: {DEFAULT_CORNER_KEEPOUT_TRACKS} tracks, at most {DEFAULT_CORNER_KEEPOUT_MAX_UM} micron, the default of the reference pin placer: {bt_keep} DBU on {} (bottom and top), {lr_keep} DBU on {} (left and right)",
                bt.name, lr.name
            ),
        ));
        (bt_keep, lr_keep)
    };
    Ok(PinRules {
        boundary,
        layers: pair,
        slots: SlotRules {
            bottom_top: EdgeLayer {
                pitch: bt_pitch,
                offset: i64::from(bt.offset.x),
                width: i64::from(bt.width.max(0)),
                keepout: bt_keep,
            },
            left_right: EdgeLayer {
                pitch: lr_pitch,
                offset: i64::from(lr.offset.y),
                width: i64::from(lr.width.max(0)),
                keepout: lr_keep,
            },
            min_tracks: i64::from(tracks),
        },
        names: [bt.name.clone(), lr.name.clone()],
        widths: [bt.width.max(0), lr.width.max(0)],
        notes,
    })
}

impl PinRules {
    /// The name of the layer of `edge`.
    #[must_use]
    pub fn layer_name(&self, edge: Edge) -> &str {
        &self.names[usize::from(!edge.along_x())]
    }

    /// The pin shape on `edge`: a square of the layer width (see [`pin_shape`]).
    #[must_use]
    pub fn shape(&self, edge: Edge) -> Rect {
        pin_shape(edge, self.widths[usize::from(!edge.along_x())])
    }

    /// The slot grid of `boundary`, the rectangle of [`PinRules::boundary`].
    #[must_use]
    pub fn grid(&self, boundary: Rect) -> SlotGrid {
        SlotGrid::new(boundary, &self.slots)
    }

    /// The slots of `n` pins spread evenly over the grid of `boundary` (see
    /// [`SlotGrid::spread`]).
    ///
    /// # Errors
    /// `PIN0004` when the grid has fewer slots than `n`.
    pub fn spread(&self, boundary: Rect, n: usize) -> Result<Vec<Slot>, Diagnostic> {
        let grid = self.grid(boundary);
        grid.spread(n).ok_or_else(|| {
            Diagnostic::new(
                codes::SLOTS,
                format!(
                    "{n} ports need as many pin slots; the {} edges hold {} (bottom and top on {}: {} each, left and right on {}: {} each) at a spacing of {} tracks and corner keep-outs of {} and {} DBU",
                    self.boundary.name(),
                    grid.len(),
                    self.names[0],
                    grid.count(Edge::Bottom),
                    self.names[1],
                    grid.count(Edge::Right),
                    self.slots.min_tracks,
                    self.slots.bottom_top.keepout,
                    self.slots.left_right.keepout,
                ),
            )
        })
    }
}

#[cfg(test)]
mod tests;
