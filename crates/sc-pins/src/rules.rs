//! The pin rules of a step: layers, boundary, spacing and corner keep-out, from the request of
//! the step and the layers of the library.
//!
//! The rules and their defaults follow the reference pin placer (`OpenROAD` `place_pins` at
//! commit `6556255d`). Its user guide gives the layers of pins in horizontal and in vertical
//! tracks (`-hor_layers`, `-ver_layers`, each one layer or a list), the die edge and a minimum
//! spacing of two tracks; its source (`IOPlacer.h` `num_tracks_offset_`,
//! `IOPlacer::findLayerSlots`) gives the corner keep-out of 15 tracks of the layer, at most 1
//! micron. The layer lists have no default: the step states them. Each default taken is the
//! note `PIN0001`.
//!
//! The slots of a layer are on its tracks along the edges: the caller gives the track patterns
//! of each layer (`craft_db::tracks::tracks_of`, or the tracks a floorplan step is making), and
//! each pattern gives the layer one slot grid, as the reference makes one per track pattern
//! (`IOPlacer::initCore`, `IOPlacer::findLayerSlots`).

use craft_api::diag::Diagnostic;
use craft_core::geom::Rect;
use craft_core::id::LayerId;
use craft_core::units::DbuPerMicron;
use craft_db::LibSet;
use craft_db::TrackDir;
use craft_db::library::{Direction, Layer, LayerKind, LayerRules, area_dbu2};
use craft_db::tracks::TrackPattern;

use serde::{Deserialize, Serialize};

use crate::codes;
use crate::slots::{Edge, EdgeLayer, Slot, SlotGrid, SlotRules, pin_depth, pin_rect};

/// The default minimum spacing of pins in tracks, from the user guide of the reference pin
/// placer: "the length of two routing tracks between each pin".
pub const DEFAULT_MIN_SPACING_TRACKS: u32 = 2;

/// The default corner keep-out in tracks of the layer, at most
/// [`DEFAULT_CORNER_KEEPOUT_MAX_UM`]: the source of the reference pin placer. Its user guide
/// gives no value.
pub const DEFAULT_CORNER_KEEPOUT_TRACKS: i64 = 15;

/// The cap of the default corner keep-out in microns, from the same source.
pub const DEFAULT_CORNER_KEEPOUT_MAX_UM: i64 = 1;

/// The boundary the pins sit on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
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

/// The pin rules a step was given. The parameter names of the messages (`io_layers_horizontal`,
/// `io_layers_vertical`, `io_edge`, `io_min_spacing_tracks`, `io_corner_keepout_um`) are those
/// of every step that takes pin rules.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PinRequest {
    /// The routing layers of the left and right edges, each with a horizontal preferred
    /// direction; at least one. No default.
    pub horizontal: Vec<String>,
    /// The routing layers of the bottom and top edges, each with a vertical preferred
    /// direction; at least one. No default.
    pub vertical: Vec<String>,
    /// The boundary. `None`: the die (note `PIN0001`).
    pub boundary: Option<PinBoundary>,
    /// The minimum spacing between pins of one layer in tracks, above 0. `None`:
    /// [`DEFAULT_MIN_SPACING_TRACKS`] (note `PIN0001`).
    pub min_spacing_tracks: Option<u32>,
    /// The distance from each corner, in microns, that holds no pin, 0 or more. `None`:
    /// [`DEFAULT_CORNER_KEEPOUT_TRACKS`] tracks of each layer, at most
    /// [`DEFAULT_CORNER_KEEPOUT_MAX_UM`] micron (note `PIN0001`).
    pub corner_keepout_um: Option<f64>,
}

impl PinRequest {
    /// Checks the values without the library (`PIN0005`).
    ///
    /// # Errors
    /// `PIN0005` for an empty layer list, a layer named twice in a list, a spacing of 0 or a
    /// keep-out that is negative or not finite.
    pub fn check(&self) -> Result<(), Diagnostic> {
        for (param, list) in [
            ("io_layers_horizontal", &self.horizontal),
            ("io_layers_vertical", &self.vertical),
        ] {
            if list.is_empty() {
                return Err(Diagnostic::new(
                    codes::BAD_RULE,
                    format!("{param} is empty; it must name at least one routing layer"),
                ));
            }
            if let Some(twice) = list
                .iter()
                .enumerate()
                .find_map(|(i, n)| list[..i].contains(n).then_some(n))
            {
                return Err(Diagnostic::new(
                    codes::BAD_RULE,
                    format!("{param} names {twice} twice; it must name each layer once"),
                ));
            }
        }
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

impl PinRequest {
    /// The request with the boundary and the spacing set, each one not given taking its
    /// default with the note `PIN0001`. The corner keep-out stays as given: its default is per
    /// layer, and [`resolve`] reports it.
    #[must_use]
    pub fn settled(&self) -> (PinRequest, Vec<Diagnostic>) {
        let mut notes = Vec::new();
        let boundary = self.boundary.unwrap_or_else(|| {
            notes.push(Diagnostic::new(
                codes::DEFAULT,
                "io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer",
            ));
            PinBoundary::Die
        });
        let min_tracks = self.min_spacing_tracks.unwrap_or_else(|| {
            notes.push(Diagnostic::new(
                codes::DEFAULT,
                format!(
                    "io_min_spacing_tracks is not given: {DEFAULT_MIN_SPACING_TRACKS} tracks between I/O pins, the default of the reference pin placer"
                ),
            ));
            DEFAULT_MIN_SPACING_TRACKS
        });
        let req = PinRequest {
            boundary: Some(boundary),
            min_spacing_tracks: Some(min_tracks),
            // -0.0 is kept as 0.0.
            corner_keepout_um: self.corner_keepout_um.map(|k| k + 0.0),
            ..self.clone()
        };
        (req, notes)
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

/// The routing layer `name` of `layers` in the list `param`, with the preferred direction
/// `want` (`PIN0006`, `PIN0002`).
fn find_layer<'a>(
    layers: &'a [Layer],
    param: &str,
    name: &str,
    want: Direction,
) -> Result<(LayerId, &'a Layer), Diagnostic> {
    let found = layers
        .iter()
        .enumerate()
        .find(|(_, l)| l.kind == LayerKind::Routing && l.name == name);
    let Some((i, l)) = found else {
        let routing: Vec<&str> = layers
            .iter()
            .filter(|l| l.kind == LayerKind::Routing)
            .map(|l| l.name.as_str())
            .collect();
        return Err(Diagnostic::new(
            codes::UNKNOWN_LAYER,
            format!(
                "{param} names {name}, which is not a routing layer of the library set; routing layers: {}",
                routing.join(", ")
            ),
        ));
    };
    if l.direction != Some(want) {
        return Err(Diagnostic::new(
            codes::DIRECTION,
            format!(
                "{param} names {name}, whose preferred direction is {}; the list needs {} layers",
                direction_name(l.direction),
                direction_name(Some(want))
            ),
        ));
    }
    let id = LayerId::new(u32::try_from(i).map_err(|_| {
        Diagnostic::new(
            codes::UNKNOWN_LAYER,
            format!("{param} names {name}, past the layer index range"),
        )
    })?);
    Ok((id, l))
}

/// The resolved pin rules: boundary, slot rules, the layer names and the notes of the defaults
/// taken.
#[derive(Clone, Debug)]
pub struct PinRules {
    /// The boundary.
    pub boundary: PinBoundary,
    /// The slot rules, in DBU.
    pub slots: SlotRules,
    /// The name of each layer of the rules.
    names: Vec<(LayerId, String)>,
    /// One note `PIN0001` per rule that took its default.
    pub notes: Vec<Diagnostic>,
}

/// The library data the pin shapes read: the layers, their rules (`AREA`), the database units
/// and the manufacturing grid.
#[derive(Clone, Copy, Debug)]
pub struct PinTech<'a> {
    /// The library layers.
    pub layers: &'a [Layer],
    /// The rules of each layer, one entry per layer, or none for a library without a
    /// technology LEF.
    pub rules: &'a [LayerRules],
    /// Database units per micron.
    pub dbu_per_micron: u32,
    /// The manufacturing grid in DBU, 0 or 1 for none.
    pub grid: i32,
}

impl<'a> PinTech<'a> {
    /// The data of a library set.
    #[must_use]
    pub fn of(libs: &'a LibSet) -> PinTech<'a> {
        PinTech {
            layers: libs.layers(),
            rules: libs.layer_rules(),
            dbu_per_micron: libs.dbu_per_micron(),
            grid: libs.manufacturing_grid(),
        }
    }

    /// The minimum area of a pin on layer `id` in DBU squared, when the layer has one: the
    /// largest of `AREA` and every `LEF58_AREA` rule, whatever its exceptions, so a pin of
    /// this area breaks none.
    #[must_use]
    pub fn min_area(&self, id: LayerId) -> Option<i64> {
        let r = self.rules.get(id.index())?;
        r.area_um2
            .into_iter()
            .chain(r.area_rules.iter().map(|a| a.area_um2))
            .filter_map(|a| area_dbu2(a, self.dbu_per_micron))
            .max()
    }

    /// The depth of a pin of width `width` on layer `id`: see [`pin_depth`].
    #[must_use]
    pub fn min_depth(&self, id: LayerId, width: i32) -> i32 {
        pin_depth(width, self.min_area(id), self.grid)
    }
}

/// The pin rules of `req` on the layers of `tech`, with `tracks(layer, dir)` the track patterns
/// of a layer in a direction: `X` (vertical tracks) for the layers of the bottom and top edges, `Y` for
/// those of the left and right edges.
///
/// # Errors
/// `PIN0005` (see [`PinRequest::check`]) and a keep-out past the coordinate range; `PIN0006`
/// for a name that is not a routing layer; `PIN0002` for a layer whose preferred direction is
/// not that of its list; `PIN0007` for a layer without tracks along its edges.
pub fn resolve(
    tech: &PinTech<'_>,
    req: &PinRequest,
    tracks: &dyn Fn(LayerId, TrackDir) -> Vec<TrackPattern>,
) -> Result<PinRules, Diagnostic> {
    let (layers, dbu_per_micron) = (tech.layers, tech.dbu_per_micron);
    req.check()?;
    let mut vertical = Vec::with_capacity(req.vertical.len());
    let mut horizontal = Vec::with_capacity(req.horizontal.len());
    for (param, list, want, out) in [
        (
            "io_layers_vertical",
            &req.vertical,
            Direction::Vertical,
            &mut vertical,
        ),
        (
            "io_layers_horizontal",
            &req.horizontal,
            Direction::Horizontal,
            &mut horizontal,
        ),
    ] {
        for name in list {
            out.push(find_layer(layers, param, name, want)?);
        }
    }
    let vertical = with_tracks(vertical, TrackDir::X, tracks)?;
    let horizontal = with_tracks(horizontal, TrackDir::Y, tracks)?;
    let (settled, mut notes) = req.settled();
    let boundary = settled.boundary.unwrap_or(PinBoundary::Die);
    let min_tracks = settled
        .min_spacing_tracks
        .unwrap_or(DEFAULT_MIN_SPACING_TRACKS);
    let given = match req.corner_keepout_um {
        Some(k) => Some(
            DbuPerMicron::new(dbu_per_micron)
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
                })?,
        ),
        None => None,
    };
    let cap = DEFAULT_CORNER_KEEPOUT_MAX_UM * i64::from(dbu_per_micron);
    let edge_layers = |list: &[LayerTracks<'_>]| -> Vec<EdgeLayer> {
        list.iter()
            .flat_map(|(id, l, pats)| {
                let width = l.width.max(0);
                let depth = i64::from(tech.min_depth(*id, width));
                let min_area = tech.min_area(*id);
                pats.iter().map(move |t| {
                    let pitch = i64::from(t.step);
                    EdgeLayer {
                        layer: *id,
                        pitch,
                        offset: i64::from(t.start),
                        count: i64::from(t.count),
                        width: i64::from(width),
                        depth,
                        min_area,
                        keepout: given
                            .unwrap_or_else(|| (DEFAULT_CORNER_KEEPOUT_TRACKS * pitch).min(cap)),
                    }
                })
            })
            .collect()
    };
    let slots = SlotRules {
        vertical: edge_layers(&vertical),
        horizontal: edge_layers(&horizontal),
        min_tracks: i64::from(min_tracks),
    };
    let names: Vec<(LayerId, String)> = vertical
        .iter()
        .chain(&horizontal)
        .map(|(id, l, _)| (*id, l.name.clone()))
        .collect();
    if given.is_none() {
        notes.push(keepout_note(&slots, &names));
    }
    Ok(PinRules {
        boundary,
        slots,
        names,
        notes,
    })
}

/// A layer of a list with its track patterns along its edges.
type LayerTracks<'a> = (LayerId, &'a Layer, Vec<TrackPattern>);

/// The layers of a list with their track patterns along their edges, in direction `dir`;
/// patterns of 0 tracks or a step of 0 or less are left out (`PIN0007` when none is left).
fn with_tracks<'a>(
    list: Vec<(LayerId, &'a Layer)>,
    dir: TrackDir,
    tracks: &dyn Fn(LayerId, TrackDir) -> Vec<TrackPattern>,
) -> Result<Vec<LayerTracks<'a>>, Diagnostic> {
    list.into_iter()
        .map(|(id, l)| {
            let pats: Vec<TrackPattern> = tracks(id, dir)
                .into_iter()
                .filter(|t| t.count > 0 && t.step > 0)
                .collect();
            if pats.is_empty() {
                let (axis, kind) = match dir {
                    TrackDir::X => ("x", "vertical"),
                    TrackDir::Y => ("y", "horizontal"),
                };
                return Err(Diagnostic::new(
                    codes::NO_TRACKS,
                    format!(
                        "I/O pin layer {} has no {kind} tracks (positions along {axis}, the direction of its edges); pin slots are tracks",
                        l.name
                    ),
                ));
            }
            Ok((id, l, pats))
        })
        .collect()
}

/// The note `PIN0001` of the default corner keep-out, with the value of each layer.
fn keepout_note(slots: &SlotRules, names: &[(LayerId, String)]) -> Diagnostic {
    let name = |id: LayerId| {
        names
            .iter()
            .find(|n| n.0 == id)
            .map_or("", |n| n.1.as_str())
    };
    let per: Vec<String> = slots
        .vertical
        .iter()
        .map(|e| format!("{} DBU on {} (bottom and top)", e.keepout, name(e.layer)))
        .chain(
            slots
                .horizontal
                .iter()
                .map(|e| format!("{} DBU on {} (left and right)", e.keepout, name(e.layer))),
        )
        .collect();
    Diagnostic::new(
        codes::DEFAULT,
        format!(
            "io_corner_keepout_um is not given: {DEFAULT_CORNER_KEEPOUT_TRACKS} tracks, at most {DEFAULT_CORNER_KEEPOUT_MAX_UM} micron, the default of the reference pin placer: {}",
            per.join(", ")
        ),
    )
}

impl PinRules {
    /// The name of `layer`, empty for a layer that is not in the rules.
    #[must_use]
    pub fn layer_name(&self, layer: LayerId) -> &str {
        self.names
            .iter()
            .find(|n| n.0 == layer)
            .map_or("", |n| n.1.as_str())
    }

    /// The ID of the layer `name` of the rules, `None` for a name in neither list.
    #[must_use]
    pub fn layer_id(&self, name: &str) -> Option<LayerId> {
        self.names.iter().find(|n| n.1 == name).map(|n| n.0)
    }

    /// The minimum distance in DBU of two pins of `layer` on `edge`: the spacing in tracks
    /// times the step of the first track pattern of the layer along the edge; 0 for a layer the
    /// edge does not have.
    #[must_use]
    pub fn min_distance(&self, edge: Edge, layer: LayerId) -> i64 {
        self.slots
            .layer(edge, layer)
            .map_or(0, |e| e.pitch * self.slots.min_tracks)
    }

    /// The names of the layers of `edge`, in list order, joined with `, `.
    #[must_use]
    pub fn layer_names(&self, edge: Edge) -> String {
        self.slots
            .layers(edge)
            .iter()
            .map(|e| self.layer_name(e.layer))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The pin shape of `slot`: the width of its layer along the edge and the depth that meets
    /// the area of the layer into the boundary (see [`crate::pin_depth`]).
    #[must_use]
    pub fn shape(&self, slot: &Slot) -> Rect {
        let (w, d) = self
            .slots
            .layer(slot.edge, slot.layer)
            .map_or((0, 0), |e| (e.width, e.depth));
        let fit = |v: i64| i32::try_from(v).unwrap_or(i32::MAX);
        pin_rect(slot.edge, fit(w), fit(d))
    }

    /// The slot grid of `boundary`, the rectangle of [`PinRules::boundary`].
    #[must_use]
    pub fn grid(&self, boundary: Rect) -> SlotGrid {
        SlotGrid::new(boundary, &self.slots)
    }

    /// The number of slots on `boundary` without building a [`SlotGrid`].
    #[must_use]
    pub fn slot_count(&self, boundary: Rect) -> u64 {
        self.slots.slot_count(boundary)
    }

    /// The slots of `n` pins spread evenly over the grid of `boundary` (see
    /// [`SlotGrid::spread`]).
    ///
    /// # Errors
    /// `PIN0004` when the grid has fewer slots than `n`. No grid is built for `n` = 0.
    pub fn spread(&self, boundary: Rect, n: usize) -> Result<Vec<Slot>, Diagnostic> {
        if n == 0 {
            return Ok(Vec::new());
        }
        let grid = self.grid(boundary);
        grid.spread(n).ok_or_else(|| self.short(&grid, n, None))
    }

    /// The slots of `n` pins spread evenly over the slots `free` of `grid` (see
    /// [`SlotGrid::spread_among`]): the slots that the excluded intervals and fixed pins leave.
    ///
    /// # Errors
    /// `PIN0004` when `free` has fewer slots than `n`.
    pub fn spread_free(
        &self,
        grid: &SlotGrid,
        free: &[u64],
        n: usize,
    ) -> Result<Vec<Slot>, Diagnostic> {
        if n == 0 {
            return Ok(Vec::new());
        }
        grid.spread_among(free, n)
            .ok_or_else(|| self.short(grid, n, Some(free.len())))
    }

    /// `PIN0004` for `n` ports on `grid`, of which `free` slots are free when some are held.
    pub(crate) fn short(&self, grid: &SlotGrid, n: usize, free: Option<usize>) -> Diagnostic {
        let keep: Vec<String> = self
            .slots
            .vertical
            .iter()
            .chain(&self.slots.horizontal)
            .map(|e| format!("{} DBU on {}", e.keepout, self.layer_name(e.layer)))
            .collect();
        let per_layer = |edge: Edge| {
            self.slots
                .layers(edge)
                .iter()
                .map(|e| {
                    format!(
                        "{}: {}",
                        self.layer_name(e.layer),
                        grid.count_on(edge, e.layer)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let b = self.boundary.name();
        let all = grid.len();
        let have = free.map_or(all, |f| u64::try_from(f).unwrap_or(u64::MAX));
        let short = u64::try_from(n).unwrap_or(u64::MAX).saturating_sub(have);
        let held = match free {
            Some(_) => format!(
                " ({} of {all} are in excluded intervals or held by fixed pins)",
                all - have.min(all)
            ),
            None => String::new(),
        };
        Diagnostic::new(
            codes::SLOTS,
            format!(
                "{n} ports need as many pin slots; the {b} edges hold {have}{held}, {short} short: bottom and top {} each ({}), left and right {} each ({}); spacing {} tracks; corner keep-out {}. Add layers to io_layers_horizontal or io_layers_vertical, make the {b} larger (a lower utilisation or another aspect ratio), or lower io_min_spacing_tracks or io_corner_keepout_um",
                grid.count(Edge::Bottom),
                per_layer(Edge::Bottom),
                grid.count(Edge::Left),
                per_layer(Edge::Left),
                self.slots.min_tracks,
                keep.join(", "),
            ),
        )
    }
}

#[cfg(test)]
mod tests;
