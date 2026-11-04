//! The `pdn` extension: the supply nets, the patterns and strategies of the power grid, and
//! the shapes each strategy built.
//!
//! Nothing here names a row of a design table. Nets are named by name, layers by their index in
//! the library set (fixed by the library), and a built shape by its net, layer and geometry, so
//! compaction and a checkpoint load leave the record valid. One section `pdn.record` holds a
//! format byte and the canonical postcard encoding of [`PdnData`].

use std::sync::Arc;

use sc_core::geom::{Point, Rect};
use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};
use serde::{Deserialize, Serialize};

/// The first byte of `pdn.record`: the layout of the bytes that follow. A change of the layout
/// of an existing field bumps it.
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

/// The shapes one strategy built.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Built {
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
}

/// The extension definition: one section with the canonical bytes of the record.
pub static PDN: ExtensionDef = ExtensionDef {
    name: "pdn",
    about: "The power grid: supply nets, patterns, strategies and the shapes each strategy built.",
    sections: &[SectionDoc {
        name: "pdn.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the postcard encoding of the supply nets (name, use, pin patterns), the patterns, the strategies and, per strategy, the special segments and vias it built by net index, layer and geometry. The reader checks the format byte, the canonical form, that the names of the supplies, patterns and strategies are unique, the strap numbers, that regions and blockages are not empty, that each strategy names a pattern and declared supplies once each, that there is one built entry per strategy and that every net, via definition and strategy index is in range.",
    }],
    load,
};

impl PdnData {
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
    pub fn validate(&self) -> Result<(), String> {
        unique(self.supplies.iter().map(|s| s.net.as_str()), "supply net")?;
        unique(self.patterns.iter().map(|p| p.name.as_str()), "pattern")?;
        unique(self.strategies.iter().map(|s| s.name.as_str()), "strategy")?;
        if self.built.len() != self.strategies.len() {
            return Err("has a built entry count other than the strategy count".to_owned());
        }
        for p in &self.patterns {
            if let PatternKind::Straps {
                width,
                spacing,
                pitch,
                offset,
                ..
            } = p.kind
                && (width <= 0 || width % 2 != 0 || pitch <= 0 || spacing < 0 || offset < 0)
            {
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

    fn retained_is_immutable(&self) -> bool {
        true
    }

    fn account_retained(
        &self,
        a: &mut sc_db::accounting::Accounting,
    ) -> Result<(), sc_db::accounting::AccountingError> {
        // The outer Arc and inline PdnData are charged by sc-db. Each vector
        // backing and string is charged at capacity, with a visit per row.
        a.vec(&self.supplies)?;
        for supply in &self.supplies {
            a.visit()?;
            a.string(&supply.net)?;
            a.vec(&supply.pins)?;
            for pin in &supply.pins {
                a.string(pin)?;
            }
        }
        a.vec(&self.patterns)?;
        for pattern in &self.patterns {
            a.visit()?;
            a.string(&pattern.name)?;
        }
        a.vec(&self.strategies)?;
        for strategy in &self.strategies {
            a.visit()?;
            a.string(&strategy.name)?;
            a.string(&strategy.pattern)?;
            a.vec(&strategy.nets)?;
            for net in &strategy.nets {
                a.string(net)?;
            }
            a.vec(&strategy.via_rules)?;
            for rule in &strategy.via_rules {
                a.string(&rule.rule)?;
            }
            a.vec(&strategy.blockages)?;
        }
        a.vec(&self.built)?;
        for built in &self.built {
            a.visit()?;
            if let Some(built) = built {
                a.vec(&built.via_defs)?;
                for name in &built.via_defs {
                    a.string(name)?;
                }
                a.vec(&built.segs)?;
                a.vec(&built.vias)?;
            }
        }
        Ok(())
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
                kind: PatternKind::Rails { layer: 2 },
            }],
            strategies: vec![Strategy {
                name: "rails".into(),
                pattern: "rails".into(),
                nets: vec!["VPWR".into()],
                region: None,
                via_rules: Vec::new(),
                blockages: Vec::new(),
            }],
            built: vec![Some(Built {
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

    #[test]
    fn retained_accounting_covers_nested_capacity_and_limits_work() {
        use sc_db::accounting::{Accounting, AccountingError};
        let mut data = sample();
        data.strategies[0].via_rules.push(ViaChoice {
            bottom: 1,
            top: 2,
            rule: "rule".into(),
        });
        data.strategies[0]
            .blockages
            .push(Rect::new(Point { x: 0, y: 0 }, Point { x: 2, y: 2 }));
        let mut before = Accounting::new(1000);
        data.account_retained(&mut before).unwrap();
        let capacities = |d: &PdnData| {
            let s = &d.strategies[0];
            let b = d.built[0].as_ref().unwrap();
            d.supplies[0].pins[0].capacity()
                + s.via_rules[0].rule.capacity()
                + s.blockages.capacity() * std::mem::size_of::<Rect>()
                + b.via_defs[0].capacity()
                + b.segs.capacity() * std::mem::size_of::<SegRec>()
                + b.vias.capacity() * std::mem::size_of::<ViaRec>()
        };
        let old_capacities = capacities(&data);
        data.supplies[0].pins[0].reserve_exact(101);
        data.strategies[0].via_rules[0].rule.reserve_exact(103);
        data.strategies[0].blockages.reserve_exact(107);
        data.built[0].as_mut().unwrap().via_defs[0].reserve_exact(109);
        data.built[0].as_mut().unwrap().segs.reserve_exact(113);
        data.built[0].as_mut().unwrap().vias.reserve_exact(127);
        let mut after = Accounting::new(1000);
        data.account_retained(&mut after).unwrap();
        assert_eq!(
            after.bytes() - before.bytes(),
            capacities(&data) - old_capacities
        );
        let mut limited = Accounting::new(1);
        assert_eq!(
            data.account_retained(&mut limited),
            Err(AccountingError::WorkLimit)
        );
        let mut overflow = Accounting::new(1000);
        overflow.add(usize::MAX).unwrap();
        assert_eq!(
            data.account_retained(&mut overflow),
            Err(AccountingError::Overflow)
        );
    }

    #[test]
    fn power_grid_extension_accepts_view_accounting() {
        let mut db = sc_db::Db::new();
        db.configure_view_accounting(100_000);
        let mut txn = db.begin();
        txn.set_extension(Arc::new(sample())).unwrap();
        let _ = txn.commit("power grid");
        let bound = db.view_bound().unwrap();
        assert!(bound.core > 0);
        assert!(db.capture_view().retained_size(100_000).unwrap().core > 0);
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
