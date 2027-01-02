//! The `def_use` extension: the `USE` of the nets and the pins of a DEF file.
//!
//! A row names a net or a port by its row in the design table, so a rename keeps it and a
//! compaction renumbers it ([`Extension::remap`]). A net or port without `USE` has no row. Rows
//! of a net that no longer lives are ignored by the writer.

use std::sync::Arc;

use craft_core::id::{DpRegionId, NetId, PortId};
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef, Remap};

/// The extension definition of [`DefUse`].
pub static DEF_USE: ExtensionDef = ExtensionDef {
    name: "def_use",
    about: "The USE of the nets and the pins of a DEF file: ANALOG, CLOCK, GROUND, POWER, RESET, \
            SCAN, SIGNAL or TIEOFF, by net row and port row.",
    sections: &[
        SectionDoc {
            name: "def_use.net_codes",
            kind: ElemKind::U8,
            doc: "The use of each listed net, a code 0 to 7 in the order of `UseClass`.",
        },
        SectionDoc {
            name: "def_use.net_rows",
            kind: ElemKind::U32,
            doc: "The rows of the nets that have a use, strictly ascending.",
        },
        SectionDoc {
            name: "def_use.port_codes",
            kind: ElemKind::U8,
            doc: "The use of each listed port, a code 0 to 7 in the order of `UseClass`.",
        },
        SectionDoc {
            name: "def_use.port_rows",
            kind: ElemKind::U32,
            doc: "The rows of the ports that have a use, strictly ascending.",
        },
    ],
    load,
};

/// A value of `USE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UseClass {
    /// `ANALOG`.
    Analog,
    /// `CLOCK`.
    Clock,
    /// `GROUND`.
    Ground,
    /// `POWER`.
    Power,
    /// `RESET`.
    Reset,
    /// `SCAN`.
    Scan,
    /// `SIGNAL`.
    Signal,
    /// `TIEOFF`.
    Tieoff,
}

const ALL: [UseClass; 8] = [
    UseClass::Analog,
    UseClass::Clock,
    UseClass::Ground,
    UseClass::Power,
    UseClass::Reset,
    UseClass::Scan,
    UseClass::Signal,
    UseClass::Tieoff,
];

impl UseClass {
    /// The keyword as DEF writes it.
    #[must_use]
    pub fn keyword(self) -> &'static str {
        match self {
            UseClass::Analog => "ANALOG",
            UseClass::Clock => "CLOCK",
            UseClass::Ground => "GROUND",
            UseClass::Power => "POWER",
            UseClass::Reset => "RESET",
            UseClass::Scan => "SCAN",
            UseClass::Signal => "SIGNAL",
            UseClass::Tieoff => "TIEOFF",
        }
    }

    /// The class of a keyword, `None` for a word that is no use.
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<UseClass> {
        ALL.into_iter().find(|u| u.keyword() == word)
    }

    fn code(self) -> u8 {
        ALL.iter()
            .position(|&u| u == self)
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(0)
    }

    fn from_code(code: u8) -> Option<UseClass> {
        ALL.get(usize::from(code)).copied()
    }
}

/// The uses of the nets and ports of a design read from a DEF file, sorted by row.
#[derive(Clone, Debug, Default)]
pub struct DefUse {
    net_rows: Column<u32>,
    net_codes: Column<u8>,
    port_rows: Column<u32>,
    port_codes: Column<u8>,
}

fn sorted(mut rows: Vec<(u32, UseClass)>) -> (Column<u32>, Column<u8>) {
    // The last value of a row wins.
    rows.reverse();
    rows.sort_by_key(|r| r.0);
    rows.dedup_by_key(|r| r.0);
    let mut a = Column::new();
    let mut b = Column::new();
    for (row, u) in rows {
        a.push(row);
        b.push(u.code());
    }
    (a, b)
}

fn find(rows: &Column<u32>, codes: &Column<u8>, row: u32) -> Option<UseClass> {
    let (mut lo, mut hi) = (0, rows.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        match rows.get(mid).cmp(&row) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return UseClass::from_code(*codes.get(mid)),
        }
    }
    None
}

impl DefUse {
    /// The record of the given uses, `None` when there are none. For a row given twice the
    /// last value wins.
    #[must_use]
    pub fn new(nets: Vec<(NetId, UseClass)>, ports: Vec<(PortId, UseClass)>) -> Option<DefUse> {
        let (net_rows, net_codes) = sorted(nets.into_iter().map(|(n, u)| (n.raw(), u)).collect());
        let (port_rows, port_codes) =
            sorted(ports.into_iter().map(|(p, u)| (p.raw(), u)).collect());
        let r = DefUse {
            net_rows,
            net_codes,
            port_rows,
            port_codes,
        };
        (!r.net_rows.is_empty() || !r.port_rows.is_empty()).then_some(r)
    }

    /// The use of `net`, if the file gave one.
    #[must_use]
    pub fn net(&self, net: NetId) -> Option<UseClass> {
        find(&self.net_rows, &self.net_codes, net.raw())
    }

    /// The use of `port`, if the file gave one.
    #[must_use]
    pub fn port(&self, port: PortId) -> Option<UseClass> {
        find(&self.port_rows, &self.port_codes, port.raw())
    }

    /// The number of nets and of ports with a use.
    #[must_use]
    pub fn counts(&self) -> (u32, u32) {
        (self.net_rows.len(), self.port_rows.len())
    }

    fn pairs(rows: &Column<u32>, codes: &Column<u8>) -> Vec<(u32, u8)> {
        rows.iter().copied().zip(codes.iter().copied()).collect()
    }
}

fn read_pair(
    r: &ExtReader<'_>,
    rows: &str,
    codes: &str,
) -> Result<(Column<u32>, Column<u8>), CheckpointError> {
    let a = r.column(rows, Some::<u32>)?;
    let b = r.column(codes, |c: u8| UseClass::from_code(c).map(UseClass::code))?;
    if a.len() != b.len() {
        return Err(r.malformed(codes, "not as many codes as rows"));
    }
    let mut prev: Option<u32> = None;
    for &row in a.iter() {
        if prev.is_some_and(|p| p >= row) {
            return Err(r.malformed(rows, "the rows are not strictly ascending"));
        }
        prev = Some(row);
    }
    Ok((a, b))
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let (net_rows, net_codes) = read_pair(r, "def_use.net_rows", "def_use.net_codes")?;
    let (port_rows, port_codes) = read_pair(r, "def_use.port_rows", "def_use.port_codes")?;
    Ok(Arc::new(DefUse {
        net_rows,
        net_codes,
        port_rows,
        port_codes,
    }))
}

impl Extension for DefUse {
    fn def(&self) -> &'static ExtensionDef {
        &DEF_USE
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![
            RawSection::pod("def_use.net_codes", ElemKind::U8, &self.net_codes),
            RawSection::pod("def_use.net_rows", ElemKind::U32, &self.net_rows),
            RawSection::pod("def_use.port_codes", ElemKind::U8, &self.port_codes),
            RawSection::pod("def_use.port_rows", ElemKind::U32, &self.port_rows),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<DefUse>().is_some_and(|o| {
            Self::pairs(&self.net_rows, &self.net_codes) == Self::pairs(&o.net_rows, &o.net_codes)
                && Self::pairs(&self.port_rows, &self.port_codes)
                    == Self::pairs(&o.port_rows, &o.port_codes)
        })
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

    fn remap(&self, map: &Remap) -> Option<Arc<dyn Extension>> {
        let moved = |rows: &Column<u32>, codes: &Column<u8>, to: &dyn Fn(u32) -> Option<u32>| {
            let v: Vec<(u32, UseClass)> = rows
                .iter()
                .zip(codes.iter())
                .filter_map(|(&r, &c)| Some((to(r)?, UseClass::from_code(c)?)))
                .collect();
            sorted(v)
        };
        let net_to = |r: u32| map.nets.get(r as usize).copied().flatten().map(NetId::raw);
        let port_to = |r: u32| {
            map.ports
                .get(r as usize)
                .copied()
                .flatten()
                .map(PortId::raw)
        };
        let (net_rows, net_codes) = moved(&self.net_rows, &self.net_codes, &net_to);
        let (port_rows, port_codes) = moved(&self.port_rows, &self.port_codes, &port_to);
        Some(Arc::new(DefUse {
            net_rows,
            net_codes,
            port_rows,
            port_codes,
        }))
    }
}
