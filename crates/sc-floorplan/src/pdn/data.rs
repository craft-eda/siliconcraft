//! The `pdn` extension: the supply nets, the patterns and strategies of the power grid, and
//! the shapes each strategy built.
//!
//! Nothing here names a row of a design table. Nets are named by name, layers by their index in
//! the library set (fixed by the library), and a built shape by its net, layer and geometry, so
//! compaction and a checkpoint load leave the record valid. One section `pdn.record` holds a
//! format byte and the canonical postcard encoding of [`PdnData`].

use std::sync::Arc;

use craft_core::geom::{Point, Rect};
use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};
use serde::{Deserialize, Serialize};

/// The first byte of `pdn.record`. It stays 1 until the first release candidate, and a change of
/// the layout changes the design page in place; a record of another layout does not decode and
/// is refused. From the first release candidate on, a change of the layout bumps it.
pub const FORMAT: u8 = 1;

/// What a supply net carries.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupplyUse {
    /// Power.
    Power,
    /// Ground.
    Ground,
}

/// A supply net and the PG pin names it connects.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Supply {
    /// The net name in the top module.
    pub net: String,
    /// Power or ground.
    pub use_: SupplyUse,
    /// The pin name patterns (`*` any run, `?` one character), in the order given.
    pub pins: Vec<String>,
}

/// The direction of straps.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Straps run along x.
    Horizontal,
    /// Straps run along y.
    Vertical,
}

/// The geometry of a pattern, in DBU.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// One rail per row and supply pin, on `layer`, as wide as the cells' rail pins.
    Rails {
        /// The layer index.
        layer: u32,
        /// The layer of the cell pins that give the position and width; `None` is `layer`.
        pin_layer: Option<u32>,
    },
    /// Straps of each net in net order, repeated every `pitch`.
    Straps {
        /// The layer index.
        layer: u32,
        /// The direction.
        axis: Axis,
        /// The strap width.
        width: i32,
        /// The gap between the edges of two straps of one group.
        spacing: i32,
        /// The distance between two groups.
        pitch: i32,
        /// From the lower or left edge of the region to the centre line of the first strap.
        offset: i32,
    },
    /// A core ring: one band per net round the region, the first net of the strategy innermost.
    /// The left and right sides are on `layer_v`, the bottom and top sides on `layer_h`; each side
    /// runs to the outer edge of the crossing bands, so the corners are full squares and close by
    /// construction, and one strategy makes the vias of the corners.
    Ring {
        /// The layer index of the bottom and top sides.
        layer_h: u32,
        /// The layer index of the left and right sides.
        layer_v: u32,
        /// The band width of the bottom and top sides.
        width_h: i32,
        /// The band width of the left and right sides.
        width_v: i32,
        /// The gap between the bands of two nets.
        spacing: i32,
        /// From the region edge to the inner edge of the first band.
        offset: i32,
    },
    /// The supply pins of the placed macros: each pin shape on a routing layer, whose pin is a pin
    /// of a net of the strategy, is made as special wiring of that net, so the straps of the net
    /// on the layers above and below meet it and get a via stack where they overlap.
    MacroPins,
    /// Straps from the core side supply pins of the core supply pads to the ring band of their
    /// net on the side of the pad, one per pad pin shape on `layer`.
    PadStraps {
        /// The layer index.
        layer: u32,
        /// The strap width.
        width: i32,
    },
}

/// A named pattern.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// The name.
    pub name: String,
    /// The geometry.
    pub kind: PatternKind,
}

/// The via rule of one pair of adjacent routing layers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ViaChoice {
    /// The lower layer index.
    pub bottom: u32,
    /// The upper layer index.
    pub top: u32,
    /// The name of a generate via rule of the library.
    pub rule: String,
}

/// A pair of routing layers the plan connects where shapes of one net overlap.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connect {
    /// The lower layer index.
    pub bottom: u32,
    /// The upper layer index.
    pub top: u32,
}

/// A via given by the user: an array of cuts between two adjacent routing layers, centred on its
/// origin, for layer pairs that have no generate via rule that fits.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ViaArray {
    /// The name of the design via definition.
    pub name: String,
    /// The lower layer index.
    pub bottom: u32,
    /// The cut layer index.
    pub cut: u32,
    /// The upper layer index.
    pub top: u32,
    /// The width and height of a cut.
    pub cut_size: Point,
    /// The distance between the centres of two cuts, x and y.
    pub cut_pitch: Point,
    /// The number of cut rows.
    pub rows: u32,
    /// The number of cut columns.
    pub cols: u32,
    /// The x and y enclosure of the cut array by the lower layer.
    pub enc_bottom: Point,
    /// The x and y enclosure of the cut array by the upper layer.
    pub enc_top: Point,
}

impl ViaArray {
    /// The extent of the cut array, x and y; `None` when the numbers overflow.
    #[must_use]
    pub fn extent(&self) -> Option<(i32, i32)> {
        let side = |n: u32, pitch: i32, size: i32| -> Option<i32> {
            let v = i64::from(n.checked_sub(1)?) * i64::from(pitch) + i64::from(size);
            i32::try_from(v).ok()
        };
        Some((
            side(self.cols, self.cut_pitch.x, self.cut_size.x)?,
            side(self.rows, self.cut_pitch.y, self.cut_size.y)?,
        ))
    }

    /// The rectangles about the origin: the lower metal, the upper metal and the cuts row by row
    /// from the lower left. `None` when the extent overflows or the numbers do not fit.
    #[must_use]
    #[allow(clippy::many_single_char_names, reason = "sizes and coordinates")]
    pub fn rects(&self) -> Option<Vec<(craft_core::id::LayerId, Rect)>> {
        use craft_core::id::LayerId;
        let (w, h) = self.extent()?;
        let (hw, hh) = (w / 2, h / 2);
        let metal = |e: Point| -> Option<Rect> {
            Some(Rect {
                lo: Point {
                    x: (-hw).checked_sub(e.x)?,
                    y: (-hh).checked_sub(e.y)?,
                },
                hi: Point {
                    x: hw.checked_add(e.x)?,
                    y: hh.checked_add(e.y)?,
                },
            })
        };
        let mut out = vec![
            (LayerId::new(self.bottom), metal(self.enc_bottom)?),
            (LayerId::new(self.top), metal(self.enc_top)?),
        ];
        for row in 0..i32::try_from(self.rows).ok()? {
            for col in 0..i32::try_from(self.cols).ok()? {
                let lo = Point {
                    x: -hw + col * self.cut_pitch.x,
                    y: -hh + row * self.cut_pitch.y,
                };
                out.push((
                    LayerId::new(self.cut),
                    Rect {
                        lo,
                        hi: Point {
                            x: lo.x + self.cut_size.x,
                            y: lo.y + self.cut_size.y,
                        },
                    },
                ));
            }
        }
        Some(out)
    }

    /// What is wrong with the numbers, if anything.
    #[must_use]
    #[allow(clippy::many_single_char_names, reason = "sizes and coordinates")]
    pub fn fault(&self) -> Option<&'static str> {
        let (s, p) = (self.cut_size, self.cut_pitch);
        if s.x <= 0 || s.y <= 0 || self.rows == 0 || self.cols == 0 {
            return Some("needs a cut size above 0 and at least one row and column");
        }
        if u64::from(self.rows) * u64::from(self.cols) > craft_db::library::MAX_VIA_CUTS {
            return Some("has more cuts than a via may have");
        }
        if (self.cols > 1 && p.x < s.x) || (self.rows > 1 && p.y < s.y) {
            return Some("has a cut pitch below the cut size");
        }
        let e = [self.enc_bottom, self.enc_top];
        if e.iter().any(|e| e.x < 0 || e.y < 0) {
            return Some("has a negative enclosure");
        }
        match self.extent() {
            None => Some("is too large"),
            Some((w, h)) if w % 2 != 0 || h % 2 != 0 => {
                Some("has an odd extent, so it cannot be centred on the DBU grid")
            }
            Some(_) if self.rects().is_none() => Some("is too large"),
            Some(_) => None,
        }
    }
}

/// A strategy: a pattern bound to nets, a region, via rules and blockages.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Strategy {
    /// The name, which is the tag of the shapes it builds.
    pub name: String,
    /// The pattern name.
    pub pattern: String,
    /// The supply nets, in order.
    pub nets: Vec<String>,
    /// The region; `None` is the core (the bounding box of the rows).
    pub region: Option<Rect>,
    /// Via rules that replace the default of a layer pair.
    pub via_rules: Vec<ViaChoice>,
    /// Rectangles this strategy keeps out of, on every layer.
    pub blockages: Vec<Rect>,
}

/// A segment a strategy built: a path of special wiring.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegRec {
    /// The index of the net in the strategy's nets.
    pub net: u32,
    /// The layer index.
    pub layer: u32,
    /// One end of the centre line.
    pub a: Point,
    /// The other end.
    pub b: Point,
    /// The width.
    pub width: i32,
}

/// A via a strategy built.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViaRec {
    /// The index of the net in the strategy's nets.
    pub net: u32,
    /// The origin.
    pub at: Point,
    /// The index of the design via definition name in [`Built::via_defs`].
    pub def: u32,
    /// The strategy of the shape the via lands on, when another strategy built it.
    pub other: Option<u32>,
}

/// A crossing whose stack of vias the build left out: its metal would touch a pin of a macro that
/// is not of the net, or it is of two shapes of one macro pin, which are joined by the macro.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeftOut {
    /// The index of the net in the strategy's nets.
    pub net: u32,
    /// The centre of the crossing, where the stack would stand.
    pub at: Point,
    /// The lowest routing layer of the stack.
    pub bottom: u32,
    /// The highest routing layer of the stack.
    pub top: u32,
}

/// The shapes one strategy built.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Built {
    /// The stacks of vias that the build left out at a pin of a macro, in creation order.
    pub left_out: Vec<LeftOut>,
    /// The names of the design via definitions the vias use.
    pub via_defs: Vec<String>,
    /// The segments, in creation order.
    pub segs: Vec<SegRec>,
    /// The vias, in creation order.
    pub vias: Vec<ViaRec>,
}

/// The value of the `pdn` extension.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct PdnData {
    /// The supply nets, in declaration order.
    pub supplies: Vec<Supply>,
    /// The patterns.
    pub patterns: Vec<Pattern>,
    /// The strategies, in build order.
    pub strategies: Vec<Strategy>,
    /// What each strategy built: one entry per strategy, `None` before it is built.
    pub built: Vec<Option<Built>>,
    /// The pairs of layers the plan connects; empty is every crossing of two shapes of one net.
    pub connects: Vec<Connect>,
    /// The vias given by the user.
    pub via_arrays: Vec<ViaArray>,
}

/// The extension definition: one section with the canonical bytes of the record.
pub static PDN: ExtensionDef = ExtensionDef {
    name: "pdn",
    about: "The power grid: supply nets, patterns, strategies and the shapes each strategy built.",
    sections: &[SectionDoc {
        name: "pdn.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the postcard encoding of the supply nets (name, use, pin patterns), the patterns, the strategies, per strategy the special segments and vias it built by net index, layer and geometry, the layer pairs the plan connects and the via arrays it gives. The reader checks the format byte, the canonical form, that the names of the supplies, patterns and strategies are unique, the strap numbers, that regions and blockages are not empty, that each strategy names a pattern and declared supplies once each, that there is one built entry per strategy, the via arrays, the connections and that every net, via definition and strategy index is in range.",
    }],
    load,
};

impl PdnData {
    /// Whether the plan connects the layers `lo` and `hi`, `lo` the lower one: a plan without
    /// connections connects every pair.
    #[must_use]
    pub fn connected(&self, lo: u32, hi: u32) -> bool {
        self.connects.is_empty() || self.connects.iter().any(|c| c.bottom == lo && c.top == hi)
    }

    /// The via array of the layer pair `bottom` and `top`, if the plan gives one.
    #[must_use]
    pub fn via_array(&self, bottom: u32, top: u32) -> Option<&ViaArray> {
        self.via_arrays
            .iter()
            .find(|v| v.bottom == bottom && v.top == top)
    }

    /// The canonical bytes of `pdn.record`.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        let mut out = vec![FORMAT];
        out.extend(postcard::to_stdvec(self)?);
        Ok(out)
    }

    /// Decodes the bytes of `pdn.record`. They must be the canonical encoding of one valid
    /// value. No count read from the bytes sizes an allocation beyond what serde caps.
    ///
    /// # Errors
    /// What is wrong with the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<PdnData, String> {
        let Some((&format, body)) = bytes.split_first() else {
            return Err("does not decode: it is empty".to_owned());
        };
        if format != FORMAT {
            return Err(format!("has an unknown power grid format {format}"));
        }
        let (v, rest) = postcard::take_from_bytes::<PdnData>(body)
            .map_err(|e| format!("does not decode: {e}"))?;
        if !rest.is_empty() {
            return Err("is not in canonical form".to_owned());
        }
        let again = v.to_bytes().map_err(|e| format!("does not encode: {e}"))?;
        if again[1..] != *body {
            return Err("is not in canonical form".to_owned());
        }
        v.validate()?;
        Ok(v)
    }

    /// Checks the references inside the value.
    ///
    /// # Errors
    /// The first rule that fails.
    #[allow(clippy::too_many_lines, reason = "one check after the other")]
    pub fn validate(&self) -> Result<(), String> {
        unique(self.supplies.iter().map(|s| s.net.as_str()), "supply net")?;
        unique(self.patterns.iter().map(|p| p.name.as_str()), "pattern")?;
        unique(self.strategies.iter().map(|s| s.name.as_str()), "strategy")?;
        if self.built.len() != self.strategies.len() {
            return Err("has a built entry count other than the strategy count".to_owned());
        }
        unique(self.via_arrays.iter().map(|v| v.name.as_str()), "via array")?;
        for v in &self.via_arrays {
            if let Some(why) = v.fault() {
                return Err(format!("via array `{}` {why}", v.name));
            }
            if v.bottom >= v.cut || v.cut >= v.top {
                return Err(format!(
                    "via array `{}` has its layers out of order",
                    v.name
                ));
            }
        }
        for (i, v) in self.via_arrays.iter().enumerate() {
            if self.via_arrays[..i]
                .iter()
                .any(|o| (o.bottom, o.top) == (v.bottom, v.top))
            {
                return Err(format!("via array `{}` repeats a layer pair", v.name));
            }
        }
        for (i, c) in self.connects.iter().enumerate() {
            if c.bottom >= c.top || self.connects[..i].contains(c) {
                return Err("has a connection that is out of order or given twice".to_owned());
            }
        }
        for p in &self.patterns {
            let bad = match p.kind {
                PatternKind::Straps {
                    width,
                    spacing,
                    pitch,
                    offset,
                    ..
                } => width <= 0 || width % 2 != 0 || pitch <= 0 || spacing < 0 || offset < 0,
                PatternKind::Ring {
                    width_h,
                    width_v,
                    spacing,
                    offset,
                    ..
                } => {
                    width_h <= 0
                        || width_h % 2 != 0
                        || width_v <= 0
                        || width_v % 2 != 0
                        || spacing < 0
                        || offset < 0
                }
                PatternKind::PadStraps { width, .. } => width <= 0 || width % 2 != 0,
                PatternKind::Rails { .. } | PatternKind::MacroPins => false,
            };
            if bad {
                return Err(format!(
                    "pattern `{}` has a bad width, spacing, pitch or offset",
                    p.name
                ));
            }
        }
        let n = self.strategies.len();
        for (s, b) in self.strategies.iter().zip(&self.built) {
            let empty = |r: &Rect| r.lo.x >= r.hi.x || r.lo.y >= r.hi.y;
            if s.region.as_ref().is_some_and(empty) || s.blockages.iter().any(empty) {
                return Err(format!(
                    "strategy `{}` has an empty region or blockage",
                    s.name
                ));
            }
            if s.nets
                .iter()
                .enumerate()
                .any(|(k, x)| s.nets[..k].contains(x))
            {
                return Err(format!("strategy `{}` names a net twice", s.name));
            }
            if !self.patterns.iter().any(|p| p.name == s.pattern) {
                return Err(format!(
                    "strategy `{}` names an unknown pattern `{}`",
                    s.name, s.pattern
                ));
            }
            if let Some(net) = s
                .nets
                .iter()
                .find(|net| !self.supplies.iter().any(|x| &x.net == *net))
            {
                return Err(format!(
                    "strategy `{}` names `{net}`, which is not a supply net",
                    s.name
                ));
            }
            let Some(b) = b else { continue };
            let nets = s.nets.len();
            if b.segs.iter().any(|r| r.net as usize >= nets)
                || b.vias.iter().any(|r| r.net as usize >= nets)
                || b.left_out
                    .iter()
                    .any(|r| r.net as usize >= nets || r.bottom >= r.top)
            {
                return Err(format!(
                    "strategy `{}` has a net index out of range",
                    s.name
                ));
            }
            if b.vias.iter().any(|r| r.def as usize >= b.via_defs.len()) {
                return Err(format!(
                    "strategy `{}` has a via definition index out of range",
                    s.name
                ));
            }
            if b.vias
                .iter()
                .any(|r| r.other.is_some_and(|o| o as usize >= n))
            {
                return Err(format!(
                    "strategy `{}` has a strategy index out of range",
                    s.name
                ));
            }
        }
        Ok(())
    }

    /// The index of the strategy named `name`.
    #[must_use]
    pub fn strategy(&self, name: &str) -> Option<usize> {
        self.strategies.iter().position(|s| s.name == name)
    }

    /// The pattern of a strategy. Present in a valid value.
    #[must_use]
    pub fn pattern_of(&self, s: &Strategy) -> Option<&Pattern> {
        self.patterns.iter().find(|p| p.name == s.pattern)
    }

    /// The supply named `net`.
    #[must_use]
    pub fn supply(&self, net: &str) -> Option<&Supply> {
        self.supplies.iter().find(|s| s.net == net)
    }

    /// The layers of the shapes of a pattern: one, or for a ring the layer of the left and right
    /// sides and then that of the bottom and top sides.
    #[must_use]
    pub fn layers_of(kind: &PatternKind) -> Vec<u32> {
        match *kind {
            PatternKind::Rails { layer, .. }
            | PatternKind::Straps { layer, .. }
            | PatternKind::PadStraps { layer, .. } => vec![layer],
            PatternKind::Ring {
                layer_h, layer_v, ..
            } => vec![layer_v, layer_h],
            PatternKind::MacroPins => Vec::new(),
        }
    }

    /// True when the strategy `si` builds a core ring side.
    #[must_use]
    pub fn is_ring(&self, si: usize) -> bool {
        self.strategies
            .get(si)
            .and_then(|s| self.pattern_of(s))
            .is_some_and(|p| matches!(p.kind, PatternKind::Ring { .. }))
    }

    /// True when the strategy `si` builds straps to pads.
    #[must_use]
    pub fn is_pad_straps(&self, si: usize) -> bool {
        self.strategies
            .get(si)
            .and_then(|s| self.pattern_of(s))
            .is_some_and(|p| matches!(p.kind, PatternKind::PadStraps { .. }))
    }

    /// True when some strategy has built shapes.
    #[must_use]
    pub fn any_built(&self) -> bool {
        self.built.iter().any(Option::is_some)
    }

    /// The supply whose patterns match the pin `name`: the first in declaration order.
    #[must_use]
    pub fn supply_of_pin(&self, name: &str) -> Option<&Supply> {
        self.supplies
            .iter()
            .find(|s| s.pins.iter().any(|p| crate::pdn::glob(p, name)))
    }
}

fn unique<'a>(names: impl Iterator<Item = &'a str>, what: &str) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for n in names {
        if !seen.insert(n) {
            return Err(format!("has two of {what} `{n}`"));
        }
    }
    Ok(())
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let col = r.column("pdn.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let v = PdnData::from_bytes(&bytes).map_err(|e| r.malformed("pdn.record", &e))?;
    Ok(Arc::new(v))
}

impl Extension for PdnData {
    fn def(&self) -> &'static ExtensionDef {
        &PDN
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let bytes = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the power grid record does not encode: {e}"),
        })?;
        let mut col: Column<u8> = Column::new();
        for b in bytes {
            col.push(b);
        }
        Ok(vec![RawSection {
            stored: None,
            name: "pdn.record",
            kind: ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<PdnData>().is_some_and(|o| self == o)
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    fn sample() -> PdnData {
        PdnData {
            supplies: vec![Supply {
                net: "VPWR".into(),
                use_: SupplyUse::Power,
                pins: vec!["VPWR".into(), "VPB".into()],
            }],
            patterns: vec![Pattern {
                name: "rails".into(),
                kind: PatternKind::Rails {
                    layer: 2,
                    pin_layer: None,
                },
            }],
            strategies: vec![Strategy {
                name: "rails".into(),
                pattern: "rails".into(),
                nets: vec!["VPWR".into()],
                region: None,
                via_rules: Vec::new(),
                blockages: Vec::new(),
            }],
            connects: vec![Connect { bottom: 2, top: 4 }],
            via_arrays: vec![ViaArray {
                name: "a".into(),
                bottom: 2,
                cut: 3,
                top: 4,
                cut_size: Point { x: 50, y: 50 },
                cut_pitch: Point { x: 100, y: 100 },
                rows: 1,
                cols: 2,
                enc_bottom: Point { x: 0, y: 0 },
                enc_top: Point { x: 0, y: 0 },
            }],
            built: vec![Some(Built {
                left_out: vec![LeftOut {
                    net: 0,
                    at: Point { x: 3, y: 4 },
                    bottom: 1,
                    top: 3,
                }],
                via_defs: vec!["v".into()],
                segs: vec![SegRec {
                    net: 0,
                    layer: 2,
                    a: Point { x: 0, y: 0 },
                    b: Point { x: 10, y: 0 },
                    width: 4,
                }],
                vias: vec![ViaRec {
                    net: 0,
                    at: Point { x: 1, y: 0 },
                    def: 0,
                    other: None,
                }],
            })],
        }
    }

    /// A record of the layout without `pin_layer`, `connects` and `via_arrays`: one supply, one
    /// rails pattern on layer 2 and one strategy, not built.
    fn old_shape() -> Vec<u8> {
        let text = |out: &mut Vec<u8>, t: &str| {
            out.push(u8::try_from(t.len()).unwrap());
            out.extend_from_slice(t.as_bytes());
        };
        let mut b = vec![1, 1];
        text(&mut b, "VPWR");
        b.extend([0, 1]);
        text(&mut b, "VPWR");
        b.push(1);
        text(&mut b, "rails");
        b.extend([0, 2, 1]);
        text(&mut b, "grid");
        text(&mut b, "rails");
        b.push(1);
        text(&mut b, "VPWR");
        // No region, via rules or blockages; one built entry, none.
        b.extend([0, 0, 0, 1, 0]);
        b
    }

    #[test]
    fn a_record_of_the_old_layout_is_refused_not_misread() {
        let e = PdnData::from_bytes(&old_shape()).unwrap_err();
        assert!(e.starts_with("does not decode: "), "{e}");
    }

    #[test]
    fn damaged_records_give_an_error_and_never_a_panic() {
        let old = old_shape();
        for n in 0..old.len() {
            assert!(PdnData::from_bytes(&old[..n]).is_err(), "{n}");
        }
        let good = sample().to_bytes().unwrap();
        for n in 0..good.len() {
            assert!(PdnData::from_bytes(&good[..n]).is_err(), "{n}");
            for v in [0, 1, 0x7f, 0x80, 0xff] {
                let mut bytes = good.clone();
                bytes[n] = v;
                // Some changes still give a valid record; the call must return either way.
                let _ = PdnData::from_bytes(&bytes);
            }
        }
    }

    #[test]
    fn ring_and_pad_strap_patterns_round_trip_and_bad_numbers_are_refused() {
        let ring = |width_h, width_v, spacing, offset| PatternKind::Ring {
            layer_h: 5,
            layer_v: 4,
            width_h,
            width_v,
            spacing,
            offset,
        };
        let mut v = sample();
        v.patterns.push(Pattern {
            name: "core_ring".into(),
            kind: ring(2000, 2200, 1000, 3000),
        });
        v.patterns.push(Pattern {
            name: "pad".into(),
            kind: PatternKind::PadStraps {
                layer: 2,
                width: 2000,
            },
        });
        assert_eq!(PdnData::from_bytes(&v.to_bytes().unwrap()).unwrap(), v);
        assert_eq!(PdnData::layers_of(&v.patterns[1].kind), vec![4, 5]);
        assert_eq!(PdnData::layers_of(&v.patterns[2].kind), vec![2]);
        for bad in [
            // An odd width of either side, a width of 0, a negative offset or spacing.
            ring(2001, 2000, 0, 0),
            ring(2000, 1999, 0, 0),
            ring(0, 2000, 0, 0),
            ring(2000, 0, 0, 0),
            ring(2000, 2000, 0, -1),
            ring(2000, 2000, -1, 0),
            PatternKind::PadStraps {
                layer: 2,
                width: 1001,
            },
        ] {
            let mut w = v.clone();
            w.patterns[1].kind = bad;
            let e = PdnData::from_bytes(&w.to_bytes().unwrap()).unwrap_err();
            assert!(
                e.contains("has a bad width, spacing, pitch or offset"),
                "{e}"
            );
        }
    }

    #[test]
    fn record_round_trips() {
        let v = sample();
        let bytes = v.to_bytes().unwrap();
        assert_eq!(PdnData::from_bytes(&bytes).unwrap(), v);
    }

    #[test]
    fn bad_records_are_refused() {
        let mut v = sample();
        v.built[0].as_mut().unwrap().vias[0].def = 1;
        let e = PdnData::from_bytes(&v.to_bytes().unwrap()).unwrap_err();
        assert!(e.contains("via definition index out of range"), "{e}");
        let mut v = sample();
        v.built[0].as_mut().unwrap().left_out[0].net = 5;
        let e = PdnData::from_bytes(&v.to_bytes().unwrap()).unwrap_err();
        assert!(e.contains("net index out of range"), "{e}");
        let mut v = sample();
        v.built[0].as_mut().unwrap().left_out[0].bottom = 3;
        assert!(PdnData::from_bytes(&v.to_bytes().unwrap()).is_err());
        let mut v = sample();
        v.strategies[0].nets = vec!["VGND".into()];
        let e = PdnData::from_bytes(&v.to_bytes().unwrap()).unwrap_err();
        assert!(e.contains("not a supply net"), "{e}");
        let mut v = sample();
        v.built.clear();
        let e = PdnData::from_bytes(&v.to_bytes().unwrap()).unwrap_err();
        assert!(e.contains("built entry count"), "{e}");
        let mut bytes = sample().to_bytes().unwrap();
        bytes[0] = 9;
        assert!(
            PdnData::from_bytes(&bytes)
                .unwrap_err()
                .contains("format 9")
        );
        let mut bytes = sample().to_bytes().unwrap();
        bytes.push(0);
        assert!(
            PdnData::from_bytes(&bytes)
                .unwrap_err()
                .contains("canonical")
        );
        assert!(PdnData::from_bytes(&[]).unwrap_err().contains("empty"));
    }
}
