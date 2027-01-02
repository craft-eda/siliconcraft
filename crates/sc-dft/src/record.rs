//! The scan chain record: the extension `scan` of a design.
//!
//! The record holds the test ports and the values they take in each mode, and the chains: for
//! each chain its domain (clock port and edge), its partition, its scan in and scan out ends and
//! its cells in order, each with the scan in pin, the scan out pin and the inversion between
//! them. It also lists the cells that the stage `scan` added (multiplexers, reset fixes, the output
//! multiplexer of a shared scan out, lockup latches), so the functional-mode proof can resolve
//! them.
//!
//! The record names design rows by ID. A compaction renumbers them ([`Extension::remap`]); a
//! row that is gone stays as the ID `u32::MAX`, so the chain keeps its length and order and the
//! next rule check names the position (`DFT0001`). The transaction hook ([`Extension::absorb`],
//! `hook.rs`) follows `design.flatten`. Memory: 17 bytes per chain cell and 4 per inserted cell.

use std::sync::Arc;

use craft_core::id::{DpRegionId, InstId, PinId, PortId};
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef, Remap};
use serde::{Deserialize, Serialize};

/// The format byte of the section `scan.record`. A change of the layout of an existing field
/// bumps it.
pub const FORMAT: u8 = 1;

/// A row that is gone: the raw ID a record keeps for it.
pub const GONE: u32 = u32::MAX;

/// The extension definition of the scan chain record.
pub static SCAN: ExtensionDef = ExtensionDef {
    name: "scan",
    about: "The scan chain record: the test ports with their values in each mode, and the chains with their domain, ends and cells in order, and the cells the insertion added.",
    sections: &[SectionDoc {
        name: "scan.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the postcard encoding of the record: the test ports (scan enable, its gated flag, optional test mode, held ports sorted by port, each with its optional value in the functional mode (none: the port is free), its value in shift and its optional value in capture), the chains (name, clock port and falling-edge flag of the domain, partition, scan in and scan out ends, and the cells in chain order, each with its instance, scan in pin, scan out pin, inversion and fixed flag) and the inserted instances sorted. A row that is gone is the ID 4294967295. The reader checks the format byte, that encoding the decoded value gives the same bytes, that chain names are unique and not empty, that every chain has a cell, and that the held ports and the inserted instances are sorted without repeats.",
    }],
    load,
};

/// The value a test port takes in each mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeValues {
    /// The value in functional mode (`None`: the port is free in functional mode, as a held
    /// asynchronous reset is; the test protocol holds it in test only).
    pub functional: Option<bool>,
    /// The value while a chain shifts.
    pub shift: bool,
    /// The value while the capture clock pulses, if it differs from a held value (`None`: the
    /// port is not held in capture, or is the scan enable, which the test protocol drives).
    pub capture: Option<bool>,
}

/// The test ports of the design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestPorts {
    /// The scan enable port: the port the tester drives as scan enable.
    pub scan_enable: PortId,
    /// The scan enable port is a functional input that the stage `scan` gated with the test mode: the
    /// scan enable inside the design is the test mode AND this port, so with the test mode at 0 it
    /// is 0 whatever the port does, and the port is free in functional mode. Needs a test mode.
    pub gated: bool,
    /// The test mode port, when something reads it.
    pub test_mode: Option<PortId>,
    /// The other ports held in test, sorted by port (resets at their inactive level, an RTL
    /// test enable).
    pub held: Vec<(PortId, ModeValues)>,
}

/// The clock edge of a scan domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Edge {
    /// Cells that capture on the rising edge of the clock port.
    Rising,
    /// Cells that capture on the falling edge of the clock port.
    Falling,
}

/// A scan domain: the top clock port and the edge its cells capture on, as seen from the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DomainKey {
    /// The clock port.
    pub clock: PortId,
    /// The edge.
    pub edge: Edge,
}

/// One end of a chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanEnd {
    /// A port of its own.
    Port(PortId),
    /// A functional port that the chain shares; for a scan out, `mux` is the multiplexer in
    /// front of the port that selects the scan out in test.
    SharedPort {
        /// The port.
        port: PortId,
        /// The output multiplexer of a shared scan out.
        mux: Option<InstId>,
    },
}

/// A cell of a chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainCell {
    /// The instance.
    pub inst: InstId,
    /// The pin that takes the scan data (the scan in pin, or the input of the multiplexer in
    /// front of a flop with no scan cell).
    pub si: PinId,
    /// The pin that carries the stored value on to the next cell.
    pub so: PinId,
    /// The value at `so` is the complement of the value at `si`.
    pub inverted: bool,
    /// The cell stays at this place in a reorder.
    pub fixed: bool,
}

impl ChainCell {
    /// The row IDs are all valid references, none gone.
    #[must_use]
    pub fn is_gone(&self) -> bool {
        self.inst.raw() == GONE
    }
}

/// A chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    /// The name, unique in the record.
    pub name: String,
    /// The domain of its cells. A chain of a rising domain may start with falling-edge cells
    /// of the same clock (`dft.mix = edges`), never have one after a rising-edge cell; a chain
    /// of only falling-edge cells has a falling domain.
    pub domain: DomainKey,
    /// The partition the chain belongs to (the chains that a reorder may repartition).
    pub partition: String,
    /// The scan in end.
    pub scan_in: ScanEnd,
    /// The scan out end.
    pub scan_out: ScanEnd,
    /// The cells in chain order, the first next to the scan in end.
    pub cells: Vec<ChainCell>,
}

/// The scan record of a design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanRecord {
    /// The test ports.
    pub ports: TestPorts,
    /// The chains, in the order of the record.
    pub chains: Vec<Chain>,
    /// The instances the stage `scan` added, sorted.
    pub inserted: Vec<InstId>,
}

// The stored form: raw IDs, so the encoding is the one of the record and not of the ID types.

#[derive(Serialize, Deserialize)]
struct PortsBody {
    scan_enable: u32,
    gated: bool,
    test_mode: Option<u32>,
    held: Vec<(u32, ModeValues)>,
}

#[derive(Serialize, Deserialize)]
enum EndBody {
    Port(u32),
    Shared { port: u32, mux: Option<u32> },
}

#[derive(Serialize, Deserialize)]
struct CellBody {
    inst: u32,
    si: u32,
    so: u32,
    inverted: bool,
    fixed: bool,
}

#[derive(Serialize, Deserialize)]
struct ChainBody {
    name: String,
    clock: u32,
    falling: bool,
    partition: String,
    scan_in: EndBody,
    scan_out: EndBody,
    cells: Vec<CellBody>,
}

#[derive(Serialize, Deserialize)]
struct Body {
    ports: PortsBody,
    chains: Vec<ChainBody>,
    inserted: Vec<u32>,
}

fn end_body(e: ScanEnd) -> EndBody {
    match e {
        ScanEnd::Port(p) => EndBody::Port(p.raw()),
        ScanEnd::SharedPort { port, mux } => EndBody::Shared {
            port: port.raw(),
            mux: mux.map(InstId::raw),
        },
    }
}

fn end_of(e: &EndBody) -> ScanEnd {
    match e {
        EndBody::Port(p) => ScanEnd::Port(PortId::new(*p)),
        EndBody::Shared { port, mux } => ScanEnd::SharedPort {
            port: PortId::new(*port),
            mux: mux.map(InstId::new),
        },
    }
}

impl ScanRecord {
    /// The record of `design`, if it has one.
    #[must_use]
    pub fn of(design: &craft_db::Design) -> Option<&ScanRecord> {
        design.ext::<ScanRecord>(&SCAN)
    }

    /// Every instance the record names, sorted and without repeats: chain cells, inserted
    /// cells and the multiplexers of shared scan outs. A row that is gone is left out.
    #[must_use]
    pub fn insts(&self) -> Vec<InstId> {
        let mut v: Vec<InstId> = self.inserted.clone();
        for c in &self.chains {
            v.extend(c.cells.iter().map(|x| x.inst));
            for e in [c.scan_in, c.scan_out] {
                if let ScanEnd::SharedPort { mux: Some(m), .. } = e {
                    v.push(m);
                }
            }
        }
        v.retain(|i| i.raw() != GONE);
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The stored bytes: the format byte and the encoding.
    ///
    /// # Errors
    /// The error of the encoder (a value it cannot encode).
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        let body = Body {
            ports: PortsBody {
                scan_enable: self.ports.scan_enable.raw(),
                gated: self.ports.gated,
                test_mode: self.ports.test_mode.map(PortId::raw),
                held: self.ports.held.iter().map(|(p, m)| (p.raw(), *m)).collect(),
            },
            chains: self
                .chains
                .iter()
                .map(|c| ChainBody {
                    name: c.name.clone(),
                    clock: c.domain.clock.raw(),
                    falling: c.domain.edge == Edge::Falling,
                    partition: c.partition.clone(),
                    scan_in: end_body(c.scan_in),
                    scan_out: end_body(c.scan_out),
                    cells: c
                        .cells
                        .iter()
                        .map(|x| CellBody {
                            inst: x.inst.raw(),
                            si: x.si.raw(),
                            so: x.so.raw(),
                            inverted: x.inverted,
                            fixed: x.fixed,
                        })
                        .collect(),
                })
                .collect(),
            inserted: self.inserted.iter().map(|i| i.raw()).collect(),
        };
        let mut out = vec![FORMAT];
        out.extend(postcard::to_stdvec(&body)?);
        Ok(out)
    }

    /// The record of stored bytes.
    ///
    /// # Errors
    /// What is wrong with the bytes, in words: an unknown format byte, an encoding that does
    /// not decode or does not encode back to the same bytes, a repeated or empty chain name, a
    /// chain without cells, or an unsorted list.
    pub fn from_bytes(bytes: &[u8]) -> Result<ScanRecord, String> {
        let (&format, rest) = bytes.split_first().ok_or("the section is empty")?;
        if format != FORMAT {
            return Err(format!(
                "the format byte is {format}, this build reads {FORMAT}"
            ));
        }
        let body: Body = postcard::from_bytes(rest).map_err(|e| format!("does not decode: {e}"))?;
        let rec = ScanRecord {
            ports: TestPorts {
                scan_enable: PortId::new(body.ports.scan_enable),
                gated: body.ports.gated,
                test_mode: body.ports.test_mode.map(PortId::new),
                held: body
                    .ports
                    .held
                    .iter()
                    .map(|(p, m)| (PortId::new(*p), *m))
                    .collect(),
            },
            chains: body
                .chains
                .iter()
                .map(|c| Chain {
                    name: c.name.clone(),
                    domain: DomainKey {
                        clock: PortId::new(c.clock),
                        edge: if c.falling {
                            Edge::Falling
                        } else {
                            Edge::Rising
                        },
                    },
                    partition: c.partition.clone(),
                    scan_in: end_of(&c.scan_in),
                    scan_out: end_of(&c.scan_out),
                    cells: c
                        .cells
                        .iter()
                        .map(|x| ChainCell {
                            inst: InstId::new(x.inst),
                            si: PinId::new(x.si),
                            so: PinId::new(x.so),
                            inverted: x.inverted,
                            fixed: x.fixed,
                        })
                        .collect(),
                })
                .collect(),
            inserted: body.inserted.iter().map(|i| InstId::new(*i)).collect(),
        };
        rec.validate()?;
        let again = rec
            .to_bytes()
            .map_err(|e| format!("does not encode: {e}"))?;
        if again != bytes {
            return Err("is not in canonical form".to_owned());
        }
        Ok(rec)
    }

    fn validate(&self) -> Result<(), String> {
        if self.ports.gated && self.ports.test_mode.is_none() {
            return Err(
                "the scan enable is gated by the test mode and there is no test mode port"
                    .to_owned(),
            );
        }
        if !self.ports.held.windows(2).all(|w| w[0].0 < w[1].0) {
            return Err("the held ports are not sorted by port without repeats".to_owned());
        }
        if !self.inserted.windows(2).all(|w| w[0] < w[1]) {
            return Err("the inserted instances are not sorted without repeats".to_owned());
        }
        let mut names: Vec<&str> = Vec::with_capacity(self.chains.len());
        for c in &self.chains {
            if c.name.is_empty() {
                return Err("a chain has an empty name".to_owned());
            }
            if c.cells.is_empty() {
                return Err(format!("chain `{}` has no cell", c.name));
            }
            names.push(&c.name);
        }
        names.sort_unstable();
        if let Some(&[a, _]) = names.windows(2).find(|w| w[0] == w[1]) {
            return Err(format!("the chain name `{a}` is used twice"));
        }
        Ok(())
    }

    /// The record with every row ID renumbered by `map`. A row that the compaction dropped,
    /// or that was gone already, is [`GONE`].
    #[must_use]
    pub fn remapped(&self, map: &Remap) -> ScanRecord {
        let inst = |i: InstId| -> InstId {
            map.insts
                .get(i.raw() as usize)
                .copied()
                .flatten()
                .unwrap_or_else(|| InstId::new(GONE))
        };
        let pin = |p: PinId| -> PinId {
            map.pins
                .get(p.raw() as usize)
                .copied()
                .flatten()
                .unwrap_or_else(|| PinId::new(GONE))
        };
        let port = |p: PortId| -> PortId {
            map.ports
                .get(p.raw() as usize)
                .copied()
                .flatten()
                .unwrap_or_else(|| PortId::new(GONE))
        };
        let end = |e: ScanEnd| match e {
            ScanEnd::Port(p) => ScanEnd::Port(port(p)),
            ScanEnd::SharedPort { port: p, mux } => ScanEnd::SharedPort {
                port: port(p),
                mux: mux.map(inst),
            },
        };
        let mut held: Vec<(PortId, ModeValues)> = self
            .ports
            .held
            .iter()
            .map(|(p, m)| (port(*p), *m))
            .collect();
        held.sort_by_key(|h| h.0);
        held.dedup_by_key(|h| h.0);
        let mut inserted: Vec<InstId> = self.inserted.iter().map(|i| inst(*i)).collect();
        inserted.sort_unstable();
        inserted.dedup();
        ScanRecord {
            ports: TestPorts {
                scan_enable: port(self.ports.scan_enable),
                gated: self.ports.gated,
                test_mode: self.ports.test_mode.map(port),
                held,
            },
            chains: self
                .chains
                .iter()
                .map(|c| Chain {
                    name: c.name.clone(),
                    domain: DomainKey {
                        clock: port(c.domain.clock),
                        edge: c.domain.edge,
                    },
                    partition: c.partition.clone(),
                    scan_in: end(c.scan_in),
                    scan_out: end(c.scan_out),
                    cells: c
                        .cells
                        .iter()
                        .map(|x| ChainCell {
                            inst: inst(x.inst),
                            si: pin(x.si),
                            so: pin(x.so),
                            inverted: x.inverted,
                            fixed: x.fixed,
                        })
                        .collect(),
                })
                .collect(),
            inserted,
        }
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let col = r.column("scan.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let rec = ScanRecord::from_bytes(&bytes).map_err(|e| r.malformed("scan.record", &e))?;
    Ok(Arc::new(rec))
}

impl Extension for ScanRecord {
    fn def(&self) -> &'static ExtensionDef {
        &SCAN
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let bytes = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the scan record does not encode: {e}"),
        })?;
        let mut col: Column<u8> = Column::new();
        for b in bytes {
            col.push(b);
        }
        Ok(vec![RawSection {
            stored: None,
            name: "scan.record",
            kind: ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<ScanRecord>()
            .is_some_and(|o| self == o)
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

    fn wants_absorb(&self) -> bool {
        !self.chains.is_empty() || !self.inserted.is_empty()
    }

    fn absorb(&self, cx: &craft_db::CommitCx<'_>) -> craft_db::Absorbed {
        crate::hook::absorb(self, cx)
    }

    fn remap(&self, map: &Remap) -> Option<Arc<dyn Extension>> {
        Some(Arc::new(self.remapped(map)))
    }
}
