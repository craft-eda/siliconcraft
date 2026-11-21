//! What the rule check reads of a design: the modules reachable from the top with, for each,
//! its instances, nets and ports as sorted lists (a net's place in its list is its dense local
//! index) and the driver of each net.
//!
//! Building it is one linear pass over the tables of the design (the pairs are made in parallel
//! and bucketed by module with the kernel's counting sort); the drivers are found per module in
//! parallel. Every array after that is sized by one module.

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, ModuleId, NetId, PinId, PortId};
use sc_db::library::{Master, PinDirection};
use sc_db::{Csr, Design, LibSet, MasterRef, PortDir};

const NONE: u32 = u32::MAX;

/// What drives a net of a module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drv {
    /// Nothing.
    None,
    /// An input port of the module.
    Port(PortId),
    /// An output pin of a library cell: the master pin index `ix`.
    Cell { pin: PinId, inst: InstId, ix: u16 },
    /// An output pin of an instance of a module of the design.
    Child { pin: PinId, inst: InstId },
    /// More than one of the above.
    Multi,
}

/// One module reachable from the top.
pub(crate) struct ModData {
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
    /// The module and the instance that holds this module (the first one, in module and
    /// instance order); `None` for the top.
    pub parent: Option<(usize, InstId)>,
    /// How many instances the design has of the module.
    pub instances: u32,
}

impl ModData {
    /// The local index of `net`, if the module has it.
    pub(crate) fn net_ix(&self, net: NetId) -> Option<usize> {
        self.nets.binary_search(&net).ok()
    }

    /// The port of the key (name, bit).
    pub(crate) fn port_by_key(&self, key: (u32, i32)) -> Option<PortId> {
        self.port_keys
            .binary_search_by_key(&key, |e| e.0)
            .ok()
            .map(|i| self.port_keys[i].1)
    }
}

/// The design with the indexes of the rule check.
pub(crate) struct Model<'a> {
    pub d: &'a Design,
    pub libs: &'a LibSet,
    cells: u32,
    /// The reachable modules in breadth-first order from the top (row 0).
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
    sc_kernel::map_range(n as usize, |i| f(u32::try_from(i).unwrap_or(u32::MAX)))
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
    pub(crate) fn new(
        d: &'a Design,
        libs: &'a LibSet,
        top: ModuleId,
    ) -> Result<Model<'a>, Diagnostic> {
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
        let insts = sc_kernel::csr_from_pairs(nmods, &insts_p)?;
        let nets = sc_kernel::csr_from_pairs(nmods, &nets_p)?;
        let ports = sc_kernel::csr_from_pairs(nmods, &ports_p)?;
        let pins = sc_kernel::csr_from_pairs(d.insts.len() as usize, &pins_p)?;

        // Breadth first from the top: the order of the rows, the first holder of each module
        // and how many instances it has.
        let mut mod_of = vec![NONE; nmods];
        let mut order: Vec<ModuleId> = Vec::new();
        let mut parent: Vec<Option<(usize, InstId)>> = Vec::new();
        let mut instances: Vec<u32> = Vec::new();
        let mut depth: Vec<usize> = Vec::new();
        if top.raw() as usize >= nmods {
            return Ok(Model::empty(d, libs));
        }
        mod_of[top.raw() as usize] = 0;
        order.push(top);
        parent.push(None);
        instances.push(0);
        depth.push(0);
        let mut at = 0;
        while at < order.len() {
            let m = order[at];
            for &inst in insts.row(m.raw() as usize) {
                let MasterRef::Module(c) = *d.insts.master.get(inst.raw()) else {
                    continue;
                };
                let ci = c.raw() as usize;
                if ci >= nmods {
                    continue;
                }
                if mod_of[ci] == NONE {
                    mod_of[ci] = u32::try_from(order.len()).unwrap_or(NONE);
                    order.push(c);
                    parent.push(Some((at, inst)));
                    instances.push(0);
                    depth.push(depth[at] + 1);
                }
                instances[mod_of[ci] as usize] += 1;
            }
            at += 1;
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
        let mut paths: Vec<String> = Vec::with_capacity(mods.len());
        for m in &mods {
            paths.push(match m.parent {
                None => String::new(),
                Some((p, inst)) => {
                    let name = sc_core::names::NameLookup::name(d, *d.insts.name.get(inst.raw()));
                    if paths[p].is_empty() {
                        name.to_owned()
                    } else {
                        format!("{}/{name}", paths[p])
                    }
                }
            });
        }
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
        let drivers = sc_kernel::map_range(mods.len(), |k| model.drivers(&mods, k));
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
    pub(crate) fn row_of(&self, m: ModuleId) -> Option<usize> {
        let k = *self.mod_of.get(m.raw() as usize)?;
        (k != NONE).then_some(k as usize)
    }

    /// The master of a library cell instance.
    pub(crate) fn master(&self, inst: InstId) -> Option<&'a Master> {
        if inst.raw() >= self.d.insts.len() {
            return None;
        }
        let MasterRef::LibCell(c) = *self.d.insts.master.get(inst.raw()) else {
            return None;
        };
        (c.raw() < self.cells).then(|| self.libs.master(c))
    }

    /// The module row of an instance of a module of the design.
    pub(crate) fn child_of(&self, inst: InstId) -> Option<usize> {
        let MasterRef::Module(c) = *self.d.insts.master.get(inst.raw()) else {
            return None;
        };
        let k = *self.mod_of.get(c.raw() as usize)?;
        (k != NONE).then_some(k as usize)
    }

    /// The live pins of `inst`.
    pub(crate) fn pins_of(&self, inst: InstId) -> &[PinId] {
        let i = inst.raw() as usize;
        if i + 1 < self.pins.offsets.len() {
            self.pins.row(i)
        } else {
            &[]
        }
    }

    /// The live net of `pin`.
    pub(crate) fn pin_net(&self, pin: PinId) -> Option<NetId> {
        (*self.d.pins.net.get(pin.raw()))
            .filter(|n| n.raw() < self.d.nets.len() && self.d.nets.is_alive(*n))
    }

    /// The pin of `inst` of each pin of `master`, by index.
    pub(crate) fn pin_map(&self, inst: InstId, master: &Master) -> Vec<Option<PinId>> {
        let mut out = vec![None; master.pins.len()];
        for &p in self.pins_of(inst) {
            let name = sc_core::names::NameLookup::name(self.d, *self.d.pins.port.get(p.raw()));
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
    pub(crate) fn inst_name(&self, inst: InstId) -> &'a str {
        if inst.raw() < self.d.insts.len() {
            sc_core::names::NameLookup::name(self.d, *self.d.insts.name.get(inst.raw()))
        } else {
            ""
        }
    }

    /// `path/name` of an instance of the module row `mi`.
    pub(crate) fn full_name(&self, mi: usize, inst: InstId) -> String {
        let p = &self.paths[mi];
        if p.is_empty() {
            self.inst_name(inst).to_owned()
        } else {
            format!("{p}/{}", self.inst_name(inst))
        }
    }

    /// The key of a pin on an instance of a module: its port name and bit.
    pub(crate) fn pin_key(&self, pin: PinId) -> (u32, i32) {
        (
            self.d.pins.port.get(pin.raw()).raw(),
            *self.d.pins.bit.get(pin.raw()),
        )
    }

    /// The pin of the instance `inst` with key `key`.
    pub(crate) fn pin_by_key(&self, inst: InstId, key: (u32, i32)) -> Option<PinId> {
        self.pins_of(inst)
            .iter()
            .copied()
            .find(|&p| self.pin_key(p) == key)
    }

    /// The drivers of the nets of module row `k`.
    fn drivers(&self, mods: &[ModData], k: usize) -> Vec<Drv> {
        let m = &mods[k];
        let mut driver = vec![Drv::None; m.nets.len()];
        let mut set = |net: Option<NetId>, v: Drv| {
            if let Some(ix) = net.and_then(|n| m.net_ix(n)) {
                driver[ix] = if driver[ix] == Drv::None {
                    v
                } else {
                    Drv::Multi
                };
            }
        };
        for &p in &m.ports {
            if matches!(
                *self.d.ports.dir.get(p.raw()),
                PortDir::Input | PortDir::Inout
            ) {
                set(self.d.ports.net_of(p), Drv::Port(p));
            }
        }
        for &inst in &m.insts {
            if let Some(master) = self.master(inst) {
                for &pin in self.pins_of(inst) {
                    let name =
                        sc_core::names::NameLookup::name(self.d, *self.d.pins.port.get(pin.raw()));
                    let Ok(ix) = master
                        .pins
                        .binary_search_by(|mp| mp.name.as_str().cmp(name))
                    else {
                        continue;
                    };
                    if matches!(
                        master.pins[ix].direction,
                        PinDirection::Output | PinDirection::Inout
                    ) {
                        set(
                            self.pin_net(pin),
                            Drv::Cell {
                                pin,
                                inst,
                                ix: u16::try_from(ix).unwrap_or(u16::MAX),
                            },
                        );
                    }
                }
            } else if let Some(c) = self.child_of_in(mods, inst) {
                for &pin in self.pins_of(inst) {
                    let out = mods[c].port_by_key(self.pin_key(pin)).is_some_and(|p| {
                        matches!(
                            *self.d.ports.dir.get(p.raw()),
                            PortDir::Output | PortDir::Inout
                        )
                    });
                    if out {
                        set(self.pin_net(pin), Drv::Child { pin, inst });
                    }
                }
            }
        }
        driver
    }

    fn child_of_in(&self, _mods: &[ModData], inst: InstId) -> Option<usize> {
        self.child_of(inst)
    }
}
