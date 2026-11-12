//! The literal table of the mapping, stored in the design: [`StoredLitNets`] under the
//! extension `lit_nets`.
//!
//! `synth.map` stores the [`LitNets`] of the netlist it writes, so a later command can tell
//! which Bit IR literal each net carries (the hints of `synth.check`). The
//! table names nets and instances of the netlist by ID and literals of the Bit IR in the
//! design. A command that edits the netlist or the Bit IR afterwards does not update it, so a
//! reader uses an entry only as a guess: an ID that names nothing, or another net, costs it the
//! guess and never a result. The loader checks the shape of the table (ranges, order) and not
//! the IDs against the design.

use std::sync::Arc;

use sc_bit::{BModuleId, Lit};
use sc_core::id::{DpRegionId, InstId, LibCellId, ModuleId, NetId};
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};

use crate::timing::{LitNets, ModuleNets};

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// The extension definition of the stored literal table.
pub static LIT_NETS: ExtensionDef = ExtensionDef {
    name: "lit_nets",
    about: "The literal table of the mapping: the net of each Bit IR literal and the gate of \
            each cover root, per module, as `synth.map` wrote them.",
    sections: &[
        sd(
            "lit_nets.gates.inst",
            ElemKind::U32,
            "The instance that drives the net of each cover root.",
        ),
        sd(
            "lit_nets.gates.lit",
            ElemKind::U32,
            "The literal of each cover root; ascending within a module, a literal once for each copy of its gate (a buffer tree on a source: once for each gate).",
        ),
        sd(
            "lit_nets.modules.bit",
            ElemKind::U32,
            "The Bit IR module of each entry; strictly ascending.",
        ),
        sd(
            "lit_nets.modules.gates",
            ElemKind::U32x2,
            "The start and count of each module's rows in the gate sections; the ranges follow each other.",
        ),
        sd(
            "lit_nets.modules.module",
            ElemKind::U32,
            "The netlist module of each entry.",
        ),
        sd(
            "lit_nets.modules.nets",
            ElemKind::U32x2,
            "The start and count of each module's rows in the net sections; the ranges follow each other.",
        ),
        sd(
            "lit_nets.nets.lit",
            ElemKind::U32,
            "The literal of each net row; ascending within a module, a literal once for each copy of its gate (a source with a buffer tree: once for the source and once for each gate).",
        ),
        sd(
            "lit_nets.nets.net",
            ElemKind::U32,
            "The net that carries the literal of each net row.",
        ),
    ],
    load,
};

/// [`LitNets`] as columns, the form the design stores.
#[derive(Clone, Debug, Default)]
pub struct StoredLitNets {
    modules_bit: Column<u32>,
    modules_module: Column<u32>,
    modules_nets: Column<[u32; 2]>,
    modules_gates: Column<[u32; 2]>,
    nets_lit: Column<u32>,
    nets_net: Column<u32>,
    gates_lit: Column<u32>,
    gates_inst: Column<u32>,
}

/// A count as a `u32`; the tables of one design stay far below 2^32 rows.
fn n32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl StoredLitNets {
    /// The columns of `t`.
    #[must_use]
    pub fn new(t: &LitNets) -> StoredLitNets {
        let mut s = StoredLitNets::default();
        for m in &t.modules {
            s.modules_bit.push(m.bit.raw());
            s.modules_module.push(m.module.raw());
            s.modules_nets.push([s.nets_lit.len(), n32(m.nets.len())]);
            s.modules_gates
                .push([s.gates_lit.len(), n32(m.gates.len())]);
            for &(l, n) in &m.nets {
                s.nets_lit.push(l.raw());
                s.nets_net.push(n.raw());
            }
            for &(l, i) in &m.gates {
                s.gates_lit.push(l.raw());
                s.gates_inst.push(i.raw());
            }
        }
        s
    }

    /// The table.
    #[must_use]
    pub fn lit_nets(&self) -> LitNets {
        let rows = |r: [u32; 2]| r[0]..r[0] + r[1];
        let modules = (0..self.modules_bit.len())
            .map(|k| ModuleNets {
                bit: BModuleId::new(*self.modules_bit.get(k)),
                module: ModuleId::new(*self.modules_module.get(k)),
                nets: rows(*self.modules_nets.get(k))
                    .map(|i| {
                        (
                            Lit::from_raw(*self.nets_lit.get(i)),
                            NetId::new(*self.nets_net.get(i)),
                        )
                    })
                    .collect(),
                gates: rows(*self.modules_gates.get(k))
                    .map(|i| {
                        (
                            Lit::from_raw(*self.gates_lit.get(i)),
                            InstId::new(*self.gates_inst.get(i)),
                        )
                    })
                    .collect(),
            })
            .collect();
        LitNets { modules }
    }
}

/// Whether `ranges` follow each other from row 0 to `len`, and the literals of each range in
/// `lits` do not descend (a root with copies of its gate has a row for each copy).
fn ranges_ok(ranges: &Column<[u32; 2]>, lits: &Column<u32>, len: u32) -> bool {
    let mut next = 0u64;
    for r in ranges.iter() {
        let (start, count) = (u64::from(r[0]), u64::from(r[1]));
        if start != next {
            return false;
        }
        next = start + count;
        if next > u64::from(len) {
            return false;
        }
        let (a, b) = (r[0], r[0] + r[1]);
        if (a + 1..b).any(|i| lits.get(i - 1) > lits.get(i)) {
            return false;
        }
    }
    next == u64::from(len)
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = StoredLitNets {
        modules_bit: r.column("lit_nets.modules.bit", Some::<u32>)?,
        modules_module: r.column("lit_nets.modules.module", Some::<u32>)?,
        modules_nets: r.column("lit_nets.modules.nets", Some::<[u32; 2]>)?,
        modules_gates: r.column("lit_nets.modules.gates", Some::<[u32; 2]>)?,
        nets_lit: r.column("lit_nets.nets.lit", Some::<u32>)?,
        nets_net: r.column("lit_nets.nets.net", Some::<u32>)?,
        gates_lit: r.column("lit_nets.gates.lit", Some::<u32>)?,
        gates_inst: r.column("lit_nets.gates.inst", Some::<u32>)?,
    };
    r.same_len(&[
        ("lit_nets.modules.bit", s.modules_bit.len()),
        ("lit_nets.modules.module", s.modules_module.len()),
        ("lit_nets.modules.nets", s.modules_nets.len()),
        ("lit_nets.modules.gates", s.modules_gates.len()),
    ])?;
    let n_nets = r.same_len(&[
        ("lit_nets.nets.lit", s.nets_lit.len()),
        ("lit_nets.nets.net", s.nets_net.len()),
    ])?;
    let n_gates = r.same_len(&[
        ("lit_nets.gates.lit", s.gates_lit.len()),
        ("lit_nets.gates.inst", s.gates_inst.len()),
    ])?;
    if (1..s.modules_bit.len()).any(|k| s.modules_bit.get(k - 1) >= s.modules_bit.get(k)) {
        return Err(r.malformed("lit_nets.modules.bit", "the modules do not ascend strictly"));
    }
    if !ranges_ok(&s.modules_nets, &s.nets_lit, n_nets) {
        return Err(r.malformed(
            "lit_nets.modules.nets",
            "the ranges do not cover the net rows in order, or the literals of a module descend",
        ));
    }
    if !ranges_ok(&s.modules_gates, &s.gates_lit, n_gates) {
        return Err(r.malformed(
            "lit_nets.modules.gates",
            "the ranges do not cover the gate rows in order, or the literals of a module descend",
        ));
    }
    Ok(Arc::new(s))
}

impl Extension for StoredLitNets {
    fn def(&self) -> &'static ExtensionDef {
        &LIT_NETS
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let u32s = |name, c| RawSection::pod(name, ElemKind::U32, c);
        Ok(vec![
            u32s("lit_nets.gates.inst", &self.gates_inst),
            u32s("lit_nets.gates.lit", &self.gates_lit),
            u32s("lit_nets.modules.bit", &self.modules_bit),
            RawSection::pod(
                "lit_nets.modules.gates",
                ElemKind::U32x2,
                &self.modules_gates,
            ),
            u32s("lit_nets.modules.module", &self.modules_module),
            RawSection::pod("lit_nets.modules.nets", ElemKind::U32x2, &self.modules_nets),
            u32s("lit_nets.nets.lit", &self.nets_lit),
            u32s("lit_nets.nets.net", &self.nets_net),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        fn same<T: Clone + PartialEq>(a: &Column<T>, b: &Column<T>) -> bool {
            a.len() == b.len() && a.iter().eq(b.iter())
        }
        other.downcast_ref::<StoredLitNets>().is_some_and(|o| {
            same(&self.modules_bit, &o.modules_bit)
                && same(&self.modules_module, &o.modules_module)
                && same(&self.modules_nets, &o.modules_nets)
                && same(&self.modules_gates, &o.modules_gates)
                && same(&self.nets_lit, &o.nets_lit)
                && same(&self.nets_net, &o.nets_net)
                && same(&self.gates_lit, &o.gates_lit)
                && same(&self.gates_inst, &o.gates_inst)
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
}

/// The map record: the cell `synth.map` placed for each gate instance it created, stored in
/// the design under the extension `map_record`.
pub static MAP_RECORD: ExtensionDef = ExtensionDef {
    name: "map_record",
    about: "The map record: for each gate instance that `synth.map` created, the library cell \
            it placed. A scoped map reads it to tell the gates that another step changed.",
    sections: &[
        sd(
            "map_record.cell",
            ElemKind::U32,
            "The library cell placed for each row.",
        ),
        sd(
            "map_record.inst",
            ElemKind::U32,
            "The gate instance of each row; strictly ascending.",
        ),
    ],
    load: load_record,
};

/// The map record: "placed by map as cell X" per gate instance, ascending by instance.
///
/// A command that edits the netlist afterwards does not update it: an instance whose master
/// differs from its row, or an instance without a row, was changed or made by another step.
#[derive(Clone, Debug, Default)]
pub struct MapRecord {
    inst: Column<u32>,
    cell: Column<u32>,
}

impl MapRecord {
    /// The record of `rows`, in any order; of two rows of one instance the later one wins.
    #[must_use]
    pub fn new(rows: &[(InstId, LibCellId)]) -> MapRecord {
        let mut sorted: Vec<(u32, u32)> = rows.iter().map(|(i, c)| (i.raw(), c.raw())).collect();
        sorted.sort_by_key(|r| r.0);
        let mut s = MapRecord::default();
        for (k, &(i, c)) in sorted.iter().enumerate() {
            if sorted.get(k + 1).is_some_and(|n| n.0 == i) {
                continue;
            }
            s.inst.push(i);
            s.cell.push(c);
        }
        s
    }

    /// The cell placed for instance `i`, if the record has a row for it.
    #[must_use]
    pub fn cell(&self, i: InstId) -> Option<LibCellId> {
        let (mut lo, mut hi) = (0u32, self.inst.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.inst.get(mid).cmp(&i.raw()) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(LibCellId::new(*self.cell.get(mid))),
            }
        }
        None
    }

    /// The rows, ascending by instance.
    #[must_use]
    pub fn rows(&self) -> Vec<(InstId, LibCellId)> {
        self.inst
            .iter()
            .zip(self.cell.iter())
            .map(|(i, c)| (InstId::new(*i), LibCellId::new(*c)))
            .collect()
    }

    /// This record without the rows of `removed` and with the rows of `added`.
    #[must_use]
    pub fn edited(&self, removed: &[InstId], added: &[(InstId, LibCellId)]) -> MapRecord {
        let gone: std::collections::BTreeSet<u32> = removed.iter().map(|i| i.raw()).collect();
        let mut rows: Vec<(InstId, LibCellId)> = self
            .rows()
            .into_iter()
            .filter(|(i, _)| !gone.contains(&i.raw()))
            .collect();
        rows.extend_from_slice(added);
        MapRecord::new(&rows)
    }
}

fn load_record(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = MapRecord {
        inst: r.column("map_record.inst", Some::<u32>)?,
        cell: r.column("map_record.cell", Some::<u32>)?,
    };
    r.same_len(&[
        ("map_record.inst", s.inst.len()),
        ("map_record.cell", s.cell.len()),
    ])?;
    if (1..s.inst.len()).any(|k| s.inst.get(k - 1) >= s.inst.get(k)) {
        return Err(r.malformed("map_record.inst", "the instances do not ascend strictly"));
    }
    Ok(Arc::new(s))
}

impl Extension for MapRecord {
    fn def(&self) -> &'static ExtensionDef {
        &MAP_RECORD
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![
            RawSection::pod("map_record.cell", ElemKind::U32, &self.cell),
            RawSection::pod("map_record.inst", ElemKind::U32, &self.inst),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<MapRecord>().is_some_and(|o| {
            self.inst.len() == o.inst.len()
                && self.inst.iter().eq(o.inst.iter())
                && self.cell.iter().eq(o.cell.iter())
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
}
