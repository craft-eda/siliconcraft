//! The copies that the `uniquify` stage of `synthesize` made of a module (the copy links of the hierarchy
//! record): which netlist module is a copy of which, whether a copy has the structure of its
//! origin, and the literal table of a copy.
//!
//! A mapping keeps one Bit IR module for all copies of a netlist module; the literal table
//! names the module that the first instance kept (the origin). A copy has the nets and
//! instances of the origin with equal names, so its literal table is the origin's, read by
//! name.

use std::collections::BTreeMap;

use sc_core::id::{InstId, ModuleId, NetId, PortId};
use sc_core::names::NameLookup;
use sc_db::{Design, HIER, HierRecord, MasterRef};

use crate::timing::ModuleNets;

/// The rows of each module, in ID order: one pass over each table.
pub struct ModIndex {
    insts: Vec<Vec<InstId>>,
    nets: Vec<Vec<NetId>>,
    ports: Vec<Vec<PortId>>,
}

impl ModIndex {
    /// The index of `d`.
    #[must_use]
    pub fn new(d: &Design) -> ModIndex {
        let nm = d.modules.len() as usize;
        let mut ix = ModIndex {
            insts: vec![Vec::new(); nm],
            nets: vec![Vec::new(); nm],
            ports: vec![Vec::new(); nm],
        };
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i)
                && let Some(v) = ix.insts.get_mut(d.insts.parent.get(i).index())
            {
                v.push(InstId::new(i));
            }
        }
        for n in 0..d.nets.len() {
            if d.nets.is_alive(NetId::new(n))
                && let Some(v) = ix.nets.get_mut(d.nets.parent.get(n).index())
            {
                v.push(NetId::new(n));
            }
        }
        for p in 0..d.ports.len() {
            if *d.ports.alive.get(p)
                && let Some(v) = ix.ports.get_mut(d.ports.module.get(p).index())
            {
                v.push(PortId::new(p));
            }
        }
        ix
    }

    fn insts(&self, m: ModuleId) -> &[InstId] {
        self.insts.get(m.index()).map_or(&[], Vec::as_slice)
    }

    fn nets(&self, m: ModuleId) -> &[NetId] {
        self.nets.get(m.index()).map_or(&[], Vec::as_slice)
    }

    fn ports(&self, m: ModuleId) -> &[PortId] {
        self.ports.get(m.index()).map_or(&[], Vec::as_slice)
    }
}

/// The origin of each live copy of `d`: the module it was copied from (content-copy links followed to
/// a module that is no copy), when that module is live too. Ascending by copy.
#[must_use]
pub fn copy_origins(d: &Design) -> BTreeMap<u32, ModuleId> {
    let Some(h) = d.ext::<HierRecord>(&HIER) else {
        return BTreeMap::new();
    };
    let links = h.origins();
    if links.is_empty() {
        return BTreeMap::new();
    }
    let mut by_name: BTreeMap<&str, ModuleId> = BTreeMap::new();
    for m in 0..d.modules.len() {
        if *d.modules.alive.get(m) {
            by_name.insert(d.name(*d.modules.name.get(m)), ModuleId::new(m));
        }
    }
    let mut out = BTreeMap::new();
    for (c, _) in links {
        let o = h.content_origin(c);
        if let (Some(&cm), Some(&om)) = (by_name.get(c), by_name.get(o))
            && cm != om
        {
            out.insert(cm.raw(), om);
        }
    }
    out
}

/// A one-to-one pairing of the nets of two modules, built as connections are compared.
#[derive(Default)]
struct NetPairs {
    fwd: BTreeMap<u32, u32>,
    bwd: BTreeMap<u32, u32>,
}

impl NetPairs {
    fn pair(&mut self, d: &Design, a: Option<NetId>, b: Option<NetId>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                if d.nets.constant_of(a) != d.nets.constant_of(b) {
                    return false;
                }
                let to = *self.fwd.entry(a.raw()).or_insert(b.raw());
                let back = *self.bwd.entry(b.raw()).or_insert(a.raw());
                to == b.raw() && back == a.raw()
            }
            _ => false,
        }
    }
}

/// Whether copy `c` has the structure of its origin `o`: the same ports in the same order, the
/// same instances by name with the same masters (a module master and its copies count as one)
/// and the same connections, pin by pin, under one one-to-one pairing of the nets. The cost is
/// linear in the two modules.
///
/// # Errors
/// The first difference, as text.
pub fn same_structure(
    d: &Design,
    ix: &ModIndex,
    origins: &BTreeMap<u32, ModuleId>,
    c: ModuleId,
    o: ModuleId,
) -> Result<(), String> {
    let mut nets = NetPairs::default();
    let (pc, po) = (ix.ports(c), ix.ports(o));
    if pc.len() != po.len() {
        return Err(format!(
            "{} ports in the copy and {} in the origin",
            pc.len(),
            po.len()
        ));
    }
    for (&a, &b) in pc.iter().zip(po) {
        let key = |p: PortId| {
            (
                d.name(*d.ports.name.get(p.raw())),
                *d.ports.bit.get(p.raw()),
                *d.ports.dir.get(p.raw()),
            )
        };
        if key(a) != key(b) || !nets.pair(d, d.ports.net_of(a), d.ports.net_of(b)) {
            return Err(format!(
                "port {} differs",
                d.name(*d.ports.name.get(a.raw()))
            ));
        }
    }
    let named = |m: ModuleId| -> BTreeMap<&str, InstId> {
        ix.insts(m)
            .iter()
            .map(|&i| (d.name(*d.insts.name.get(i.raw())), i))
            .collect()
    };
    let (ic, io) = (named(c), named(o));
    if ic.len() != ix.insts(c).len() || io.len() != ix.insts(o).len() {
        return Err("two instances share a name".to_owned());
    }
    let canon = |m: MasterRef| match m {
        MasterRef::Module(x) => MasterRef::Module(origins.get(&x.raw()).copied().unwrap_or(x)),
        l @ MasterRef::LibCell(_) => l,
    };
    for (name, &a) in &ic {
        let Some(&b) = io.get(name) else {
            return Err(format!("instance {name} is not in the origin"));
        };
        if canon(*d.insts.master.get(a.raw())) != canon(*d.insts.master.get(b.raw())) {
            return Err(format!("instance {name} has another master"));
        }
        let pins = |i: InstId| -> BTreeMap<(&str, Option<i32>), Option<NetId>> {
            d.pins_of(i)
                .into_iter()
                .map(|p| {
                    (
                        (d.name(*d.pins.port.get(p.raw())), d.pins.bit_of(p)),
                        *d.pins.net.get(p.raw()),
                    )
                })
                .collect()
        };
        let (pa, pb) = (pins(a), pins(b));
        if pa.len() != pb.len()
            || pa
                .iter()
                .zip(&pb)
                .any(|((ka, &na), (kb, &nb))| ka != kb || !nets.pair(d, na, nb))
        {
            return Err(format!("instance {name} has other connections"));
        }
    }
    if ic.len() != io.len() {
        return Err(format!(
            "{} instances in the copy and {} in the origin",
            ic.len(),
            io.len()
        ));
    }
    Ok(())
}

/// The nets of `e` that copy `c` has by name (and bit), each with its net in `c`, in the order
/// of `e`; a net that `c` lacks is left out. A copy that a later step changed apart from its
/// origin (the stage `buffer`) keeps most names, and a name that now carries another signal only
/// makes a wrong guess. For hints, never for edits.
#[must_use]
pub fn copy_nets_by_name(
    d: &Design,
    ix: &ModIndex,
    e: &ModuleNets,
    c: ModuleId,
) -> Vec<(sc_bit::Lit, NetId)> {
    let key = |n: NetId| (d.name(*d.nets.name.get(n.raw())), d.nets.bit_of(n));
    let nets_of_c: BTreeMap<_, NetId> = ix.nets(c).iter().map(|&n| (key(n), n)).collect();
    e.nets
        .iter()
        .filter_map(|&(l, n)| nets_of_c.get(&key(n)).map(|&net| (l, net)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::copy_origins;

    /// The golden side pairs a copy with the module it was copied from. A parameter set has
    /// other logic than its definition and is no copy: it has no origin here.
    #[test]
    fn a_content_copy_has_an_origin_and_a_parameter_set_has_none() {
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        let leaf = t.add_module("leaf");
        let set = t.add_module("leaf_1");
        let copy = t.add_module("leaf_2");
        let set_copy = t.add_module("leaf_1_1");
        let rec = sc_db::HierRecord::default()
            .with_origins(&[
                ("leaf_2".to_owned(), "leaf".to_owned()),
                ("leaf_1_1".to_owned(), "leaf_1".to_owned()),
            ])
            .with_parameter_sets(&[("leaf_1".to_owned(), "leaf".to_owned())]);
        t.set_extension(std::sync::Arc::new(rec)).unwrap();
        let _ = t.commit("record");
        let origins = copy_origins(&db.snapshot().design);
        assert_eq!(origins.get(&copy.raw()), Some(&leaf));
        assert_eq!(origins.get(&set.raw()), None);
        // A copy of a parameter set has the content of that set, not of the definition.
        assert_eq!(origins.get(&set_copy.raw()), Some(&set));
        assert_eq!(origins.len(), 2);
    }
}
