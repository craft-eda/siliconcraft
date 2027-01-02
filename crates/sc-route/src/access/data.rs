//! The stored access data: what the detailed router reads.
//!
//! Per unique instance the points of each pin and the patterns; per instance its unique instance,
//! its corner and the chosen point of each pin. A point is 20 bytes in memory; an instance costs
//! 16 bytes plus 2 bytes per pin.
//!
//! On disk: one format byte, then the canonical postcard encoding of [`AccessData`]. The reader
//! never panics on file content and checks every index its accessors read
//! ([`AccessData::decode`]).

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use serde::{Deserialize, Serialize};

use super::points::Reason;
use crate::codes::ACCESS_FILE;

/// The first byte of a file. A change of the layout bumps it.
pub const FORMAT: u8 = 1;
/// No via at a point (planar access only).
pub const NO_VIA: u16 = u16::MAX;
/// No point for a pin.
pub const NO_POINT: u16 = u16::MAX;

/// An access point: where on a pin the router may end `[@pao20, p. 2]`, in the frame of the unique
/// instance (from the lower-left corner of the placed box).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessPoint {
    /// The x coordinate.
    pub x: i32,
    /// The y coordinate.
    pub y: i32,
    /// The layer of the point.
    pub layer: u16,
    /// The primary via, an index into the vias of the input, or [`NO_VIA`].
    pub via: u16,
    /// The valid vias: bits over the via list of the layer.
    pub vias: u32,
    /// The type of the coordinate across the preferred direction of the layer: 0 on-track,
    /// 1 half-track, 2 shape centre, 3 enclosure boundary.
    pub t0: u8,
    /// The type of the other coordinate: 0 on-track, 1 half-track, 2 shape centre.
    pub t1: u8,
    /// The planar directions that are clean: bits [`super::points::DIR_EAST`] and so on.
    pub dirs: u8,
}

/// A signal pin of a unique instance without a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinFailure {
    /// The pin index in the master.
    pub pin: u16,
    /// Why.
    pub reason: Reason,
}

/// What a unique instance has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UniqueAccess {
    /// The cell.
    pub cell: u32,
    /// The orientation.
    pub orient: Orient,
    /// The first instance.
    pub rep: u32,
    /// The number of instances.
    pub count: u32,
    /// Per pin (with one extra at the end) the start of its points in `points`.
    pub pin_off: Vec<u32>,
    /// The points, per pin in the order they were found: the best class first.
    pub points: Vec<AccessPoint>,
    /// The patterns: per pattern and pin the point from the first point of the pin, or
    /// [`NO_POINT`]. Empty under SAT selection, which chooses per pin.
    pub patterns: Vec<Vec<u16>>,
    /// The signal pins without a point.
    pub failures: Vec<PinFailure>,
}

/// A chosen point in design coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacedPoint {
    /// The x coordinate in the design.
    pub x: i32,
    /// The y coordinate in the design.
    pub y: i32,
    /// The point.
    pub point: AccessPoint,
}

/// The access data of a design.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessData {
    /// The names of the vias of the input.
    pub via_names: Vec<String>,
    /// Per layer the indexes of the vias tried, the list [`AccessPoint::vias`] counts over.
    pub via_lists: Vec<Vec<u32>>,
    /// The unique instances.
    pub uniques: Vec<UniqueAccess>,
    /// Per instance its unique instance.
    pub inst_unique: Vec<u32>,
    /// Per instance the lower-left corner of its box.
    pub inst_at: Vec<Point>,
    /// Per instance the start of its choices, in cluster order.
    pub choice_start: Vec<u32>,
    /// Per instance and master pin the chosen point from the first point of the pin, or
    /// [`NO_POINT`].
    pub choice: Vec<u16>,
}

impl AccessData {
    /// The points of pin `pin` of instance `inst`, in design coordinates.
    pub fn points_of(&self, inst: u32, pin: u16) -> impl Iterator<Item = PlacedPoint> + '_ {
        let (u, at) = self.frame(inst);
        let (s, e) = u.map_or((0, 0), |u| {
            let p = usize::from(pin);
            match (u.pin_off.get(p), u.pin_off.get(p + 1)) {
                (Some(&s), Some(&e)) => (s as usize, e as usize),
                _ => (0, 0),
            }
        });
        u.into_iter()
            .flat_map(move |u| u.points[s..e].iter())
            .map(move |&point| PlacedPoint {
                x: at.x.saturating_add(point.x),
                y: at.y.saturating_add(point.y),
                point,
            })
    }

    /// The chosen point of pin `pin` of instance `inst`.
    #[must_use]
    pub fn chosen(&self, inst: u32, pin: u16) -> Option<PlacedPoint> {
        let start = *self.choice_start.get(inst as usize)? as usize;
        let c = *self.choice.get(start.checked_add(usize::from(pin))?)?;
        let (u, _) = self.frame(inst);
        if c == NO_POINT || usize::from(pin) + 1 >= u?.pin_off.len() {
            return None;
        }
        self.points_of(inst, pin).nth(usize::from(c))
    }

    fn frame(&self, inst: u32) -> (Option<&UniqueAccess>, Point) {
        let i = inst as usize;
        let u = self
            .inst_unique
            .get(i)
            .and_then(|&g| self.uniques.get(g as usize));
        (u, self.inst_at.get(i).copied().unwrap_or_default())
    }

    /// The bytes of a file.
    ///
    /// # Errors
    /// `RTE0015` when the encoding fails.
    pub fn encode(&self) -> Result<Vec<u8>, Diagnostic> {
        let mut out = vec![FORMAT];
        let body = postcard::to_stdvec(self)
            .map_err(|e| Diagnostic::new(ACCESS_FILE, format!("cannot encode: {e}")))?;
        out.extend(body);
        Ok(out)
    }

    /// Reads the bytes of a file and checks every index.
    ///
    /// # Errors
    /// `RTE0015` for another format byte, a malformed body or an index out of range.
    pub fn decode(bytes: &[u8]) -> Result<AccessData, Diagnostic> {
        let bad = |what: String| Diagnostic::new(ACCESS_FILE, what);
        let (&f, body) = bytes
            .split_first()
            .ok_or_else(|| bad("the file is empty".to_owned()))?;
        if f != FORMAT {
            return Err(bad(format!("format {f}, expected {FORMAT}")));
        }
        let (d, rest): (AccessData, &[u8]) =
            postcard::take_from_bytes(body).map_err(|e| bad(format!("malformed: {e}")))?;
        if !rest.is_empty() {
            return Err(bad(format!("{} bytes after the data", rest.len())));
        }
        d.validate().map_err(bad)?;
        Ok(d)
    }

    /// Checks that every index of the data is in range, so the accessors cannot panic.
    fn validate(&self) -> Result<(), String> {
        let n = self.inst_unique.len();
        if self.inst_at.len() != n || self.choice_start.len() != n {
            return Err("the instance tables differ in length".to_owned());
        }
        if self
            .inst_unique
            .iter()
            .any(|&g| g as usize >= self.uniques.len())
        {
            return Err("an instance names a unique instance that does not exist".to_owned());
        }
        for (i, &g) in self.inst_unique.iter().enumerate() {
            let pins = self.uniques[g as usize].pin_off.len().saturating_sub(1);
            if (self.choice_start[i] as usize).saturating_add(pins) > self.choice.len() {
                return Err("a choice start is out of range".to_owned());
            }
        }
        for u in &self.uniques {
            if u.pin_off.windows(2).any(|w| w[0] > w[1])
                || u.pin_off
                    .last()
                    .is_some_and(|&l| l as usize > u.points.len())
            {
                return Err("the point offsets are out of range".to_owned());
            }
            if u.points
                .iter()
                .any(|p| p.via != NO_VIA && usize::from(p.via) >= self.via_names.len())
            {
                return Err("a point names a via that does not exist".to_owned());
            }
        }
        Ok(())
    }
}
