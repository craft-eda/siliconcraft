//! Three-valued constant propagation of the test constants through the modules.
//!
//! The top is evaluated from the constants on its input ports, each module below from the values
//! of the nets that its parent connects to its input ports: top down, one level of the module
//! tree at a time, the modules of a level in parallel (`try_map_costed`, by the cells of the
//! module). Inside a module the combinational cells are evaluated in topological order (Kahn)
//! over arrays sized by the module. The output of a sequential cell, of an instance of a module
//! and of a three-state cell stays unknown, so a constant never crosses a module output.
//!
//! Memory: one byte per net of the design for the result, and per task the arrays of the
//! largest module.

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, PortId};
use sc_db::PortDir;
use sc_db::library::{MasterClass, PinDirection};

use super::model::{Drv, Model};
use super::value::{V3, eval};

/// The value of every net of every module under one set of constants.
pub(crate) struct Values {
    /// By module row, then by local net index.
    pub per_mod: Vec<Vec<V3>>,
    /// The combinational cells that stayed unevaluated because they sit on a loop, by module row.
    pub loops: Vec<(usize, Vec<InstId>)>,
}

impl Values {
    /// The value of the net at local index `ix` of module row `mi`.
    pub(crate) fn get(&self, mi: usize, ix: usize) -> V3 {
        self.per_mod[mi][ix]
    }
}

/// The values of every module with the ports of the top at `consts` (sorted by port).
pub(crate) fn propagate(m: &Model<'_>, consts: &[(PortId, bool)]) -> Result<Values, Diagnostic> {
    let mut per_mod: Vec<Vec<V3>> = vec![Vec::new(); m.mods.len()];
    let mut loops = Vec::new();
    for level in &m.levels {
        let done = sc_kernel::try_map_costed(
            level,
            |&mi| m.mods[mi].insts.len() as u64 + 1,
            |_, &mi| Ok(module_values(m, mi, &per_mod, consts)),
        )?;
        for (&mi, (vals, lp)) in level.iter().zip(done) {
            per_mod[mi] = vals;
            if !lp.is_empty() {
                loops.push((mi, lp));
            }
        }
    }
    Ok(Values { per_mod, loops })
}

/// A combinational cell of a module.
struct Comb<'a> {
    inst: InstId,
    master: &'a sc_db::library::Master,
    /// The local net index of each pin of the master.
    nets: Vec<Option<usize>>,
}

#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one module: values, cells, edges and the order in one pass"
)]
fn module_values(
    m: &Model<'_>,
    mi: usize,
    per_mod: &[Vec<V3>],
    consts: &[(PortId, bool)],
) -> (Vec<V3>, Vec<InstId>) {
    let md = &m.mods[mi];
    let d = m.d;
    let mut vals = vec![V3::X; md.nets.len()];
    for (ix, &n) in md.nets.iter().enumerate() {
        if let Some(b) = d.nets.constant_of(n) {
            vals[ix] = V3::from_bool(b);
        }
    }
    for &p in &md.ports {
        if *d.ports.dir.get(p.raw()) != PortDir::Input {
            continue;
        }
        let Some(ix) = d.ports.net_of(p).and_then(|n| md.net_ix(n)) else {
            continue;
        };
        let v = match md.parent {
            None => consts
                .binary_search_by_key(&p, |c| c.0)
                .map_or(V3::X, |i| V3::from_bool(consts[i].1)),
            Some((pm, inst)) => {
                let key = (d.ports.name.get(p.raw()).raw(), *d.ports.bit.get(p.raw()));
                m.pin_by_key(inst, key)
                    .and_then(|pin| m.pin_net(pin))
                    .and_then(|n| m.mods[pm].net_ix(n))
                    .map_or(V3::X, |ix| per_mod[pm][ix])
            }
        };
        if vals[ix] == V3::X {
            vals[ix] = v;
        }
    }
    // The combinational cells, with a dense index of their own.
    let mut cells: Vec<Comb<'_>> = Vec::new();
    let mut comb_of: Vec<u32> = vec![u32::MAX; md.insts.len()];
    for (li, &inst) in md.insts.iter().enumerate() {
        let Some(master) = m.master(inst) else {
            continue;
        };
        let combinational = master.seq.is_none()
            && matches!(
                master.class,
                MasterClass::Core | MasterClass::CoreTieHigh | MasterClass::CoreTieLow
            );
        if !combinational {
            continue;
        }
        let pins = m.pin_map(inst, master);
        let nets = pins
            .iter()
            .map(|p| p.and_then(|p| m.pin_net(p)).and_then(|n| md.net_ix(n)))
            .collect();
        comb_of[li] = u32::try_from(cells.len()).unwrap_or(u32::MAX);
        cells.push(Comb { inst, master, nets });
    }
    let comb_idx = |inst: InstId| -> Option<usize> {
        let li = md.insts.binary_search(&inst).ok()?;
        let c = comb_of[li];
        (c != u32::MAX).then_some(c as usize)
    };
    // Edges: the comb cell that drives a net a comb cell reads.
    let mut pending = vec![0u32; cells.len()];
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for (ci, c) in cells.iter().enumerate() {
        for (pix, net) in c.nets.iter().enumerate() {
            if c.master.pins[pix].direction != PinDirection::Input {
                continue;
            }
            let Some(&Drv::Cell { inst, .. }) = net.map(|ix| &md.driver[ix]) else {
                continue;
            };
            if let Some(src) = comb_idx(inst) {
                pending[ci] += 1;
                edges.push((
                    u32::try_from(src).unwrap_or(0),
                    u32::try_from(ci).unwrap_or(0),
                ));
            }
        }
    }
    edges.sort_unstable();
    let mut order: Vec<usize> = (0..cells.len()).filter(|&c| pending[c] == 0).collect();
    let mut at = 0;
    let mut done = 0usize;
    while at < order.len() {
        let c = order[at];
        at += 1;
        done += 1;
        let cell = &cells[c];
        for (pix, mp) in cell.master.pins.iter().enumerate() {
            if mp.direction != PinDirection::Output || mp.three_state.is_some() {
                continue;
            }
            let (Some(f), Some(onet)) = (&mp.function, cell.nets[pix]) else {
                continue;
            };
            if !matches!(&md.driver[onet], Drv::Cell { inst, ix, .. } if *inst == cell.inst && usize::from(*ix) == pix)
            {
                continue;
            }
            let v = eval(f, &|p| {
                cell.nets
                    .get(usize::from(p))
                    .copied()
                    .flatten()
                    .map_or(V3::X, |ix| vals[ix])
            });
            vals[onet] = v;
        }
        let lo = edges.partition_point(|e| e.0 < u32::try_from(c).unwrap_or(0));
        for e in edges[lo..].iter().take_while(|e| e.0 as usize == c) {
            let r = e.1 as usize;
            pending[r] -= 1;
            if pending[r] == 0 {
                order.push(r);
            }
        }
    }
    let mut left: Vec<InstId> = Vec::new();
    if done < cells.len() {
        let mut seen = vec![false; cells.len()];
        for &c in &order {
            seen[c] = true;
        }
        left = cells
            .iter()
            .enumerate()
            .filter(|(c, _)| !seen[*c])
            .map(|(_, c)| c.inst)
            .collect();
    }
    (vals, left)
}
