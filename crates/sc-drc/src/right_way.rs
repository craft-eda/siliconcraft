//! `LEF58_RIGHTWAYONGRIDONLY`: wires in the preferred direction lie on the tracks of their
//! layer (LEF/DEF 5.8 reference, layer property `LEF58_RIGHTWAYONGRIDONLY`; the grammar is that of
//! the reference database reader).
//!
//! The rule is a rule of the wire, not of the metal: a wire is a regular path segment with a
//! length, so the check reads the route segments of the design, not the shapes of the engine
//! (a via enclosure that is long in the preferred direction is not a wire). A wire is in the
//! preferred direction when it runs along it; its centre line must be on a track of the layer.
//! A segment against the preferred direction (a short jog from an off-track via to the
//! track), a segment of no length, a rectangle segment and special wiring are not checked: the
//! rule says "right way", the preferred direction. A via is allowed off the tracks.
//!
//! Work: one parallel pass over the segment table in fixed chunks, the violations joined in
//! chunk order, so the result is the same at any thread count. Memory: one violation per
//! off-track wire.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Point, Rect};
use sc_core::id::LayerId;
use sc_db::library::LayerKind;
use sc_db::tables::TrackDir;
use sc_db::tracks::{TrackPattern, Tracks, tracks_of};
use sc_db::{Design, LibSet, RouteKind, Seg, SegForm, seg_rect};
use sc_kernel::try_map;

use crate::codes::RIGHT_WAY_NO_TRACKS;
use crate::rules::Tech;
use crate::shape::Owner;
use crate::violation::{Rule, Violation, canonical};

/// The rows per task.
const GRAIN: usize = 4096;

/// The tracks that wires of the layers with the rule must be on: per library layer the
/// direction and the track patterns across it, `None` for a layer without the rule.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnGrid {
    layers: Vec<Option<(bool, Vec<TrackPattern>)>>,
}

/// A regular wire: layer, owner, the two end points of the centre line and the rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wire {
    /// The layer, an index into the library layers.
    pub layer: u16,
    /// The owner.
    pub owner: Owner,
    /// One end of the centre line.
    pub a: Point,
    /// The other end.
    pub b: Point,
    /// The metal of the wire.
    pub rect: Rect,
}

impl OnGrid {
    /// The layers by index, each with `horizontal` and the patterns of the tracks across the
    /// preferred direction (`None`: the layer has no rule).
    #[must_use]
    pub fn new(layers: Vec<Option<(bool, Vec<TrackPattern>)>>) -> OnGrid {
        OnGrid { layers }
    }

    /// The tracks of the design for the layers of `tech` with the rule, and a note
    /// (`DRC0106`) for each such layer without tracks. Such a layer is not checked.
    #[must_use]
    pub fn of_design(d: &Design, libs: &LibSet, tech: &Tech) -> (OnGrid, Vec<Diagnostic>) {
        let mut notes = Vec::new();
        let mut layers = Vec::with_capacity(tech.layers.len());
        for (i, lt) in tech.layers.iter().enumerate() {
            let (Some(layer), true) = (
                libs.layers().get(i),
                lt.right_way_on_grid.is_some() && lt.kind == LayerKind::Routing,
            ) else {
                layers.push(None);
                continue;
            };
            let dir = if lt.horizontal {
                TrackDir::Y
            } else {
                TrackDir::X
            };
            let id = LayerId::new(u32::try_from(i).unwrap_or(u32::MAX));
            let die = d.die.unwrap_or_default();
            let patterns = match tracks_of(d, id, layer, dir, die) {
                Tracks::Design(p) => p,
                Tracks::Default(p) if d.die.is_some() => p,
                _ => Vec::new(),
            };
            if patterns.is_empty() {
                notes.push(Diagnostic::new(
                    RIGHT_WAY_NO_TRACKS,
                    format!(
                        "layer `{}` asks for wires on tracks and has none in the design, so the rule is not checked on it",
                        lt.name
                    ),
                ));
                layers.push(None);
            } else {
                layers.push(Some((lt.horizontal, patterns)));
            }
        }
        (OnGrid { layers }, notes)
    }

    /// True when no layer has the rule.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(Option::is_none)
    }

    /// True when `c` is on a track of one of `patterns`.
    fn on_track(patterns: &[TrackPattern], c: Dbu) -> bool {
        let c = i64::from(c);
        patterns.iter().any(|p| {
            let s = i64::from(p.start);
            if p.count <= 1 || p.step <= 0 {
                return c == s;
            }
            c >= s && c <= p.last() && (c - s) % i64::from(p.step) == 0
        })
    }

    /// The violations of `wires`, sorted.
    #[must_use]
    pub fn check(&self, wires: &[Wire]) -> Vec<Violation> {
        let mut out: Vec<Violation> = wires.iter().filter_map(|w| self.one(w)).collect();
        canonical(&mut out);
        out
    }

    fn one(&self, w: &Wire) -> Option<Violation> {
        let (horizontal, patterns) = self.layers.get(usize::from(w.layer))?.as_ref()?;
        let (along, across) = if *horizontal {
            (w.a.x != w.b.x, w.a.y == w.b.y)
        } else {
            (w.a.y != w.b.y, w.a.x == w.b.x)
        };
        if !(along && across) {
            return None;
        }
        let c = if *horizontal { w.a.y } else { w.a.x };
        (!Self::on_track(patterns, c)).then_some(Violation {
            layer: w.layer,
            rect: w.rect,
            rule: Rule::RightWayOnGrid,
            owners: [Some(w.owner), None],
            measure: None,
        })
    }

    /// The violations of the regular path segments of `d`, sorted.
    ///
    /// # Errors
    /// The first error of a task (none today).
    pub fn check_design(&self, d: &Design) -> Result<Vec<Violation>, Diagnostic> {
        if self.is_empty() {
            return Ok(Vec::new());
        }
        let g = &d.segs;
        let n = g.len();
        let grain = u32::try_from(GRAIN).unwrap_or(u32::MAX);
        let chunks: Vec<(u32, u32)> = (0..n)
            .step_by(GRAIN)
            .map(|s| (s, s.saturating_add(grain).min(n)))
            .collect();
        let parts = try_map(&chunks, |_, &(s, e)| {
            let mut v = Vec::new();
            for r in s..e {
                if !*g.alive.get(r)
                    || *g.form.get(r) != SegForm::Path
                    || *g.kind.get(r) != RouteKind::Regular
                {
                    continue;
                }
                let Ok(layer) = u16::try_from(g.layer.get(r).index()) else {
                    continue;
                };
                if self
                    .layers
                    .get(usize::from(layer))
                    .is_none_or(Option::is_none)
                {
                    continue;
                }
                let width = *g.width.get(r);
                let half = width / 2;
                let seg = Seg {
                    mask: None,
                    net: *g.net.get(r),
                    layer: *g.layer.get(r),
                    a: *g.a.get(r),
                    b: *g.b.get(r),
                    width,
                    ext_a: Some(g.ext_a.get(r).unwrap_or(half)),
                    ext_b: Some(g.ext_b.get(r).unwrap_or(half)),
                    kind: *g.kind.get(r),
                    status: *g.status.get(r),
                    shape: *g.shape.get(r),
                    form: *g.form.get(r),
                };
                let Some(rect) = seg_rect(&seg) else {
                    continue;
                };
                let wire = Wire {
                    layer,
                    owner: Owner::Net(seg.net.raw()),
                    a: seg.a,
                    b: seg.b,
                    rect,
                };
                v.extend(self.one(&wire));
            }
            Ok(v)
        })?;
        let mut out: Vec<Violation> = parts.into_iter().flatten().collect();
        canonical(&mut out);
        Ok(out)
    }
}
