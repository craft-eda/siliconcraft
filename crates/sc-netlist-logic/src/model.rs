//! What the rule check reads of a design: the modules reachable from the top with, for each,
//! its instances, nets and ports as sorted lists (a net's place in its list is its dense local
//! index) and the driver of each net.
//!
//! Building it is one linear pass over the tables of the design (the pairs are made in parallel
//! and bucketed by module with the kernel's counting sort); the drivers are found per module in
//! parallel. Every array after that is sized by one module.

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, ModuleId, NetId, PinId, PortId};
use craft_db::library::Master;
use craft_db::{Csr, Design, LibSet, MasterRef, PinRole};

const NONE: u32 = u32::MAX;

/// What drives a net of a module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drv {
    /// Nothing.
    None,
    /// An input port of the module, or a bidirectional one that drives alone.
    Port(PortId),
    /// An output pin of a library cell (or a bidirectional one that drives alone): the master pin index `ix`.
    Cell { pin: PinId, inst: InstId, ix: u16 },
    /// An output pin of an instance of a module of the design (or a bidirectional one that drives alone).
    Child { pin: PinId, inst: InstId },
    /// More than one of the above.
    Multi,
}

/// A terminal of the net with the given local index, with what drives there. Its ID orders a
/// port (`true`) after the pins; only a port of the top module counts as a pad.
type NetTerm = (usize, Drv, craft_db::Terminal<(bool, u32)>);

/// One module reachable from the top.
pub struct ModData {
    pub id: ModuleId,
    /// Live instances, ascending.
    pub insts: Vec<InstId>,
    /// Live nets, ascending: the place of a net is its dense local index.
    pub nets: Vec<NetId>,
    /// Live ports, ascending.
    pub ports: Vec<PortId>,
    /// The driver of each net, by local index.
    pub driver: Vec<Drv>,
    /// (name, bit) of each port, sorted, with the port.
    port_keys: Vec<((u32, i32), PortId)>,
    /// The module and the instance that holds this module: the first one the depth-first walk
    /// of the instance tree meets (the instances of a module in ID order); `None` for the top.
    pub parent: Option<(usize, InstId)>,
    /// How many instances the design has of the module.
    pub instances: u32,
}

impl ModData {
    /// The local index of `net`, if the module has it.
    pub fn net_ix(&self, net: NetId) -> Option<usize> {
        self.nets.binary_search(&net).ok()
    }

    /// The port of the key (name, bit).
    pub fn port_by_key(&self, key: (u32, i32)) -> Option<PortId> {
        self.port_keys
            .binary_search_by_key(&key, |e| e.0)
            .ok()
            .map(|i| self.port_keys[i].1)
    }
}

/// The instance tree below `top` on the live instance rows of the model: the walk reads the
/// instances of a module from the same rows, so nothing is grouped twice. An instance of a module
/// that is not in the design is a leaf.
struct RowHier<'a> {
    d: &'a Design,
    insts: &'a Csr<InstId>,
    top: ModuleId,
}

impl craft_db::occurrence::HierSource for RowHier<'_> {
    type Module = ModuleId;

    fn tops(&self) -> Vec<ModuleId> {
        vec![self.top]
    }

    fn instances(&self, m: ModuleId) -> Vec<(&str, Option<ModuleId>)> {
        self.insts
            .row(m.raw() as usize)
            .iter()
            .map(|&i| {
                let name = self.d.inst_local(i);
                let child = match *self.d.insts.master.get(i.raw()) {
                    MasterRef::Module(c) if (c.raw() as usize) < self.insts.rows() => Some(c),
                    _ => None,
                };
                (name, child)
            })
            .collect()
    }
}

/// The design with the indexes of the rule check.
pub struct Model<'a> {
    pub d: &'a Design,
    pub libs: &'a LibSet,
    cells: u32,
    /// The reachable modules in depth-first order from the top (row 0).
    pub mods: Vec<ModData>,
    /// The dense index of each module by its ID, `u32::MAX` for a module the top does not reach.
    mod_of: Vec<u32>,
    /// The live pins of each instance.
    pins: Csr<PinId>,
    /// The module rows by depth below the top.
    pub levels: Vec<Vec<usize>>,
    /// The hierarchy path of each module row: `""` for the top, `u1/u2` below.
    pub paths: Vec<String>,
}

/// The pairs `(row, item)` of the rows `0..n` that `f` gives a pair for, in row order.
fn pairs<T: Copy + Send + Sync>(
    n: u32,
    f: impl Fn(u32) -> Option<(u32, T)> + Sync,
) -> Vec<(u32, T)> {
    craft_kernel::map_range(n as usize, |i| f(u32::try_from(i).unwrap_or(u32::MAX)))
        .into_iter()
        .flatten()
        .collect()
}

impl<'a> Model<'a> {
    /// The model of `d` below `top`.
    ///
    /// # Errors
    /// A kernel limit (more than `u32::MAX` rows).
    #[allow(clippy::too_many_lines, reason = "the steps of the index in order")]
    pub fn new(d: &'a Design, libs: &'a LibSet, top: ModuleId) -> Result<Model<'a>, Diagnostic> {
        let nmods = d.modules.len() as usize;
        let insts_p = pairs(d.insts.len(), |i| {
            let id = InstId::new(i);
            d.insts
                .is_alive(id)
                .then(|| (d.insts.parent.get(i).raw(), id))
        });
        let nets_p = pairs(d.nets.len(), |i| {
            let id = NetId::new(i);
            d.nets
                .is_alive(id)
                .then(|| (d.nets.parent.get(i).raw(), id))
        });
        let ports_p = pairs(d.ports.len(), |i| {
            let id = PortId::new(i);
            d.ports
                .is_alive(id)
                .then(|| (d.ports.module.get(i).raw(), id))
        });
        let pins_p = pairs(d.pins.len(), |i| {
            let inst = *d.pins.inst.get(i);
            (*d.pins.alive.get(i) && d.insts.is_alive(inst)).then(|| (inst.raw(), PinId::new(i)))
        });
        let insts = craft_kernel::csr_from_pairs(nmods, &insts_p)?;
        let nets = craft_kernel::csr_from_pairs(nmods, &nets_p)?;
        let ports = craft_kernel::csr_from_pairs(nmods, &ports_p)?;
        let pins = craft_kernel::csr_from_pairs(d.insts.len() as usize, &pins_p)?;

        // The rows come from the one occurrence walk, each module once at its first place, so the
        // rows are in depth-first order (`top{a, b}`, `a{c}` gives top, a, c, b), and a module
        // held at several places sits where the walk first meets it. The order of the rows is the
        // order of the diagnostics per module and of the first instance they quote; it is the
        // same at any thread count.
        if top.raw() as usize >= nmods {
            return Ok(Model::empty(d, libs));
        }
        let walk = craft_db::occurrence::occurrences_once(&RowHier {
            d,
            insts: &insts,
            top,
        });
        let order: Vec<ModuleId> = walk.modules().to_vec();
        let mut mod_of = vec![NONE; nmods];
        for (k, &m) in order.iter().enumerate() {
            mod_of[m.raw() as usize] = u32::try_from(k).unwrap_or(NONE);
        }
        // The instance that made each occurrence: the first instance of the module in the
        // instances of its parent. And how many instances each module has.
        let mut parent: Vec<Option<(usize, InstId)>> = vec![None; order.len()];
        let mut instances: Vec<u32> = vec![0; order.len()];
        for (at, &m) in order.iter().enumerate() {
            for &inst in insts.row(m.raw() as usize) {
                let MasterRef::Module(c) = *d.insts.master.get(inst.raw()) else {
                    continue;
                };
                let Some(k) = mod_of.get(c.raw() as usize).copied().filter(|&k| k != NONE) else {
                    continue;
                };
                let k = k as usize;
                instances[k] += 1;
                if parent[k].is_none() && walk.parents()[k] as usize == at {
                    parent[k] = Some((at, inst));
                }
            }
        }
        // Parents come before their children in the walk, so the depths follow in one pass.
        let mut depth: Vec<usize> = vec![0; order.len()];
        for k in 0..order.len() {
            if let Some((p, _)) = parent[k] {
                depth[k] = depth[p] + 1;
            }
        }
        let mut mods: Vec<ModData> = order
            .iter()
            .enumerate()
            .map(|(k, &m)| {
                let mi = m.raw() as usize;
                let ports_of = ports.row(mi).to_vec();
                let mut port_keys: Vec<((u32, i32), PortId)> = ports_of
                    .iter()
                    .map(|&p| {
                        (
                            (d.ports.name.get(p.raw()).raw(), *d.ports.bit.get(p.raw())),
                            p,
                        )
                    })
                    .collect();
                port_keys.sort_unstable();
                ModData {
                    id: m,
                    insts: insts.row(mi).to_vec(),
                    nets: nets.row(mi).to_vec(),
                    ports: ports_of,
                    driver: Vec::new(),
                    port_keys,
                    parent: parent[k],
                    instances: instances[k],
                }
            })
            .collect();
        let mut levels: Vec<Vec<usize>> = Vec::new();
        for (k, &dp) in depth.iter().enumerate() {
            if levels.len() <= dp {
                levels.push(Vec::new());
            }
            levels[dp].push(k);
        }
        let paths: Vec<String> = walk
            .prefixes()
            .into_iter()
            .map(|mut p| {
                p.pop();
                p
            })
            .collect();
        let mut model = Model {
            d,
            libs,
            cells: libs.cell_count(),
            mods: Vec::new(),
            mod_of,
            pins,
            levels,
            paths,
        };
        let drivers = craft_kernel::map_range(mods.len(), |k| model.drivers(&mods, k));
        for (m, drv) in mods.iter_mut().zip(drivers) {
            m.driver = drv;
        }
        model.mods = mods;
        Ok(model)
    }

    fn empty(d: &'a Design, libs: &'a LibSet) -> Model<'a> {
        Model {
            d,
            libs,
            cells: libs.cell_count(),
            mods: Vec::new(),
            mod_of: Vec::new(),
            pins: Csr::default(),
            levels: Vec::new(),
            paths: Vec::new(),
        }
    }

    /// The module row of module `m`, if the top reaches it.
    pub fn row_of(&self, m: ModuleId) -> Option<usize> {
        let k = *self.mod_of.get(m.raw() as usize)?;
        (k != NONE).then_some(k as usize)
    }

    /// The master of a library cell instance.
    pub fn master(&self, inst: InstId) -> Option<&'a Master> {
        if inst.raw() >= self.d.insts.len() {
            return None;
        }
        let MasterRef::LibCell(c) = *self.d.insts.master.get(inst.raw()) else {
            return None;
        };
        (c.raw() < self.cells).then(|| self.libs.master(c))
    }

    /// The module row of an instance of a module of the design.
    pub fn child_of(&self, inst: InstId) -> Option<usize> {
        let MasterRef::Module(c) = *self.d.insts.master.get(inst.raw()) else {
            return None;
        };
        let k = *self.mod_of.get(c.raw() as usize)?;
        (k != NONE).then_some(k as usize)
    }

    /// The live pins of `inst`.
    pub fn pins_of(&self, inst: InstId) -> &[PinId] {
        let i = inst.raw() as usize;
        if i + 1 < self.pins.offsets.len() {
            self.pins.row(i)
        } else {
            &[]
        }
    }

    /// The live net of `pin`.
    pub fn pin_net(&self, pin: PinId) -> Option<NetId> {
        (*self.d.pins.net.get(pin.raw()))
            .filter(|n| n.raw() < self.d.nets.len() && self.d.nets.is_alive(*n))
    }

    /// The pin of `inst` of each pin of `master`, by index.
    pub fn pin_map(&self, inst: InstId, master: &Master) -> Vec<Option<PinId>> {
        let mut out = vec![None; master.pins.len()];
        for &p in self.pins_of(inst) {
            let name = craft_core::names::NameLookup::name(self.d, *self.d.pins.port.get(p.raw()));
            if let Ok(ix) = master
                .pins
                .binary_search_by(|mp| mp.name.as_str().cmp(name))
            {
                out[ix] = Some(p);
            }
        }
        out
    }

    /// The name of an instance.
    pub fn inst_name(&self, inst: InstId) -> &'a str {
        if inst.raw() < self.d.insts.len() {
            self.d.inst_local(inst)
        } else {
            ""
        }
    }

    /// `path/name` of an instance of the module row `mi`.
    pub fn full_name(&self, mi: usize, inst: InstId) -> String {
        craft_core::hier_name::object(&self.paths[mi], self.inst_name(inst))
    }

    /// The key of a pin on an instance of a module: its port name and bit.
    pub fn pin_key(&self, pin: PinId) -> (u32, i32) {
        (
            self.d.pins.port.get(pin.raw()).raw(),
            *self.d.pins.bit.get(pin.raw()),
        )
    }

    /// The pin of the instance `inst` with key `key`.
    pub fn pin_by_key(&self, inst: InstId, key: (u32, i32)) -> Option<PinId> {
        self.pins_of(inst)
            .iter()
            .copied()
            .find(|&p| self.pin_key(p) == key)
    }

    /// The drivers of the nets of module row `k`: a bidirectional terminal drives only when no
    /// other terminal does, and then one of them does (`craft_db::pick_driver`).
    fn drivers(&self, mods: &[ModData], k: usize) -> Vec<Drv> {
        let m = &mods[k];
        let top = k == 0;
        let mut terms: Vec<NetTerm> = Vec::new();
        let mut push = |net: Option<NetId>, v: Drv, role: PinRole| {
            if let Some(ix) = net.and_then(|n| m.net_ix(n)) {
                let id = match v {
                    Drv::Port(p) => (true, p.raw()),
                    Drv::Cell { pin, .. } | Drv::Child { pin, .. } => (false, pin.raw()),
                    Drv::None | Drv::Multi => (false, 0),
                };
                // A port of an inner module is the boundary to its parent, not a pad: it is
                // not preferred. The rule is exact for the ports of the top and per module
                // below it.
                let port = top && matches!(v, Drv::Port(_));
                terms.push((ix, v, craft_db::Terminal { id, role, port }));
            }
        };
        for &p in &m.ports {
            push(
                self.d.ports.net_of(p),
                Drv::Port(p),
                PinRole::of_top_port(*self.d.ports.dir.get(p.raw())),
            );
        }
        for &inst in &m.insts {
            if let Some(master) = self.master(inst) {
                for &pin in self.pins_of(inst) {
                    let name = craft_core::names::NameLookup::name(
                        self.d,
                        *self.d.pins.port.get(pin.raw()),
                    );
                    let Ok(ix) = master
                        .pins
                        .binary_search_by(|mp| mp.name.as_str().cmp(name))
                    else {
                        continue;
                    };
                    push(
                        self.pin_net(pin),
                        Drv::Cell {
                            pin,
                            inst,
                            ix: u16::try_from(ix).unwrap_or(u16::MAX),
                        },
                        PinRole::of_master_pin(&master.pins[ix]),
                    );
                }
            } else if let Some(c) = self.child_of_in(mods, inst) {
                for &pin in self.pins_of(inst) {
                    if let Some(p) = mods[c].port_by_key(self.pin_key(pin)) {
                        push(
                            self.pin_net(pin),
                            Drv::Child { pin, inst },
                            PinRole::of_instance_port(*self.d.ports.dir.get(p.raw())),
                        );
                    }
                }
            }
        }
        let mut strong = vec![false; m.nets.len()];
        for &(ix, _, t) in &terms {
            strong[ix] |= t.role == PinRole::Driver;
        }
        // Two strong drivers are `Multi`; of bidirectional terminals alone one drives.
        let mut driver = vec![Drv::None; m.nets.len()];
        let mut weak: Vec<NetTerm> = Vec::new();
        for (ix, v, t) in terms {
            if strong[ix] {
                if t.role == PinRole::Driver {
                    driver[ix] = if driver[ix] == Drv::None {
                        v
                    } else {
                        Drv::Multi
                    };
                }
            } else if t.role.drives(false) {
                weak.push((ix, v, t));
            }
        }
        weak.sort_by_key(|w| w.0);
        for run in weak.chunk_by(|a, b| a.0 == b.0) {
            let picked = craft_db::pick_driver(false, run.iter().map(|w| w.2));
            if let Some(w) = run.iter().find(|w| Some(w.2.id) == picked) {
                driver[w.0] = w.1;
            }
        }
        driver
    }

    fn child_of_in(&self, _mods: &[ModData], inst: InstId) -> Option<usize> {
        self.child_of(inst)
    }
}
