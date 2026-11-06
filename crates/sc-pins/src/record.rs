//! The `pin_rules` extension: the pin geometry and the port rules stored in the design.
//!
//! The record names ports by name and layers by name, never a row of a design table, so
//! compaction and a checkpoint load leave it valid. One section `pin_rules.record` holds a format
//! byte and the canonical postcard encoding of [`PinRecord`].

use std::sync::Arc;

use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, Design, ExtReader, Extension, ExtensionDef};
use serde::{Deserialize, Serialize};

use crate::ports::PortRules;
use crate::rules::PinRequest;

/// The first byte of `pin_rules.record`: the layout of the bytes that follow.
pub const FORMAT: u8 = 1;

/// The value of the `pin_rules` extension.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PinRecord {
    /// The pin geometry (layer lists, boundary, spacing, corner keep-out) with the boundary
    /// and the spacing set; `None` before `floorplan.init` or a rule file sets it.
    pub geometry: Option<PinRequest>,
    /// The port rules.
    pub rules: PortRules,
}

/// The extension definition: one section with the canonical bytes of the record.
pub static PIN_RULES: ExtensionDef = ExtensionDef {
    name: "pin_rules",
    about: "The I/O pin geometry and the port rules: groups, edge intervals, mirrored pairs, excluded intervals and layer rules.",
    sections: &[SectionDoc {
        name: "pin_rules.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the postcard encoding of the pin geometry (layer lists, boundary, spacing in tracks, corner keep-out in microns, or none) and the port rules (groups with ports and order, edge intervals with ports, mirrored pairs, excluded intervals, layer rules), ports and layers by name, intervals in DBU from the lower-left corner of the boundary. The reader checks the format byte, the canonical form, the geometry values, that intervals are not empty, that group names are unique, that a pair names two ports and that no port is in two rules of one kind.",
    }],
    load,
};

impl PinRecord {
    /// The canonical bytes of `pin_rules.record`.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        let mut out = vec![FORMAT];
        out.extend(postcard::to_stdvec(self)?);
        Ok(out)
    }

    /// Decodes the bytes of `pin_rules.record`. They must be the canonical encoding of one valid
    /// value. No count read from the bytes sizes an allocation beyond what serde caps.
    ///
    /// # Errors
    /// What is wrong with the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<PinRecord, String> {
        let Some((&format, body)) = bytes.split_first() else {
            return Err("does not decode: it is empty".to_owned());
        };
        if format != FORMAT {
            return Err(format!("has an unknown pin record format {format}"));
        }
        let (v, rest) = postcard::take_from_bytes::<PinRecord>(body)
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

    /// Checks the values inside the record.
    ///
    /// # Errors
    /// The first rule that fails.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(g) = &self.geometry {
            g.check()
                .map_err(|e| format!("has a bad geometry: {}", e.message))?;
            if g.boundary.is_none() || g.min_spacing_tracks.is_none() {
                return Err("has a geometry without a boundary or a spacing".to_owned());
            }
            if g.corner_keepout_um.is_some_and(f64::is_sign_negative) {
                return Err("has a negative corner keep-out".to_owned());
            }
        }
        self.rules.validate()
    }
}

/// The `pin_rules` extension of the design, if any.
#[must_use]
pub fn record_of(d: &Design) -> Option<&PinRecord> {
    d.ext::<PinRecord>(&PIN_RULES)
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let col = r.column("pin_rules.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let v = PinRecord::from_bytes(&bytes).map_err(|e| r.malformed("pin_rules.record", &e))?;
    Ok(Arc::new(v))
}

impl Extension for PinRecord {
    fn def(&self) -> &'static ExtensionDef {
        &PIN_RULES
    }

    fn retained_is_immutable(&self) -> bool {
        true
    }

    fn account_retained(
        &self,
        a: &mut sc_db::accounting::Accounting,
    ) -> Result<(), sc_db::accounting::AccountingError> {
        // The outer Arc and inline PinRecord are charged by sc-db. Each vector backing and
        // string is charged at capacity, with a visit per row.
        let strings = |a: &mut sc_db::accounting::Accounting, v: &Vec<String>| {
            a.vec(v)?;
            for s in v {
                a.visit()?;
                a.string(s)?;
            }
            Ok::<(), sc_db::accounting::AccountingError>(())
        };
        if let Some(g) = &self.geometry {
            strings(a, &g.horizontal)?;
            strings(a, &g.vertical)?;
        }
        let r = &self.rules;
        a.vec(&r.groups)?;
        for g in &r.groups {
            a.visit()?;
            a.string(&g.name)?;
            strings(a, &g.ports)?;
        }
        a.vec(&r.regions)?;
        for x in &r.regions {
            a.visit()?;
            strings(a, &x.ports)?;
        }
        a.vec(&r.mirrors)?;
        for m in &r.mirrors {
            a.visit()?;
            a.string(&m.a)?;
            a.string(&m.b)?;
        }
        a.vec(&r.excluded)?;
        a.vec(&r.layers)?;
        for l in &r.layers {
            a.visit()?;
            strings(a, &l.ports)?;
            strings(a, &l.layers)?;
        }
        Ok(())
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let bytes = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the pin record does not encode: {e}"),
        })?;
        let mut col: Column<u8> = Column::new();
        for b in bytes {
            col.push(b);
        }
        Ok(vec![RawSection {
            name: "pin_rules.record",
            kind: ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<PinRecord>().is_some_and(|o| self == o)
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
    use crate::ports::{Group, Interval, LayerRule, Mirror, Region};
    use crate::rules::PinBoundary;
    use crate::slots::Edge;

    pub(crate) fn sample() -> PinRecord {
        let iv = |edge, from, to| Interval { edge, from, to };
        PinRecord {
            geometry: Some(PinRequest {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into(), "met4".into()],
                boundary: Some(PinBoundary::Die),
                min_spacing_tracks: Some(2),
                corner_keepout_um: Some(0.5),
            }),
            rules: PortRules {
                groups: vec![Group {
                    name: "data".into(),
                    ports: vec!["d[0]".into(), "d[1]".into()],
                    ordered: true,
                }],
                regions: vec![Region {
                    ports: vec!["d[0]".into(), "d[1]".into()],
                    interval: iv(Edge::Left, 100, 900),
                }],
                mirrors: vec![Mirror {
                    a: "p".into(),
                    b: "n".into(),
                }],
                excluded: vec![iv(Edge::Top, 0, 50)],
                layers: vec![LayerRule {
                    ports: vec!["p".into()],
                    layers: vec!["met4".into()],
                }],
            },
        }
    }

    #[test]
    fn the_record_round_trips_through_its_bytes() {
        let v = sample();
        let bytes = v.to_bytes().unwrap();
        assert_eq!(bytes[0], FORMAT);
        assert_eq!(PinRecord::from_bytes(&bytes).unwrap(), v);
    }

    #[test]
    fn bad_bytes_are_refused() {
        let v = sample();
        let mut bytes = v.to_bytes().unwrap();
        assert!(PinRecord::from_bytes(&[]).unwrap_err().contains("empty"));
        bytes.push(0);
        assert!(
            PinRecord::from_bytes(&bytes)
                .unwrap_err()
                .contains("canonical")
        );
        let mut other = v.to_bytes().unwrap();
        other[0] = 9;
        assert!(
            PinRecord::from_bytes(&other)
                .unwrap_err()
                .contains("format 9")
        );
    }

    #[test]
    fn an_invalid_record_is_refused() {
        let mut v = sample();
        v.rules.excluded[0].to = 0;
        let bytes = v.to_bytes().unwrap();
        assert!(
            PinRecord::from_bytes(&bytes)
                .unwrap_err()
                .contains("empty interval")
        );
        let mut v = sample();
        v.rules.regions[0].ports.push("p".into());
        v.rules.regions.push(Region {
            ports: vec!["p".into()],
            interval: v.rules.regions[0].interval,
        });
        let bytes = v.to_bytes().unwrap();
        assert!(
            PinRecord::from_bytes(&bytes)
                .unwrap_err()
                .contains("port `p` in two")
        );
        let mut v = sample();
        v.geometry.as_mut().unwrap().min_spacing_tracks = None;
        assert!(
            PinRecord::from_bytes(&v.to_bytes().unwrap())
                .unwrap_err()
                .contains("without a boundary or a spacing")
        );
    }
}
