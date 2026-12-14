//! The renumbering of a graph in place: the layout of a fresh build, each level range its
//! vertices in the order of [`Graph::key`] and then its spare slots, with the arcs, the nets
//! and the rows kept and only the vertex IDs in them moved. A level grows by its new
//! vertices that found no spare slot (see the design page `incremental-timing`).

use std::collections::BTreeSet;

use sc_db::Csr;

use super::build::spare_slots;
use super::{Graph, NO_PIN, NONE, Rows};

/// What a renumbering did.
pub(crate) struct Renumbered {
    /// The new ID of each old vertex, [`NONE`] for an old spare slot.
    pub(crate) new_of: Vec<u32>,
    /// The old ID of each new vertex, [`NONE`] for a new spare slot.
    pub(crate) old_of: Vec<u32>,
    /// The spare slots added beyond `ceil(len * spare)` per level: one per new vertex that
    /// found no spare slot.
    pub(crate) grown: u64,
}

/// The new ID of vertex `v` after a renumbering (`new_of`): [`NONE`] stays [`NONE`].
pub(crate) fn renamed(new_of: &[u32], v: u32) -> u32 {
    if v == NONE {
        NONE
    } else {
        new_of.get(v as usize).copied().unwrap_or(NONE)
    }
}

impl Graph {
    /// Renumbers the graph in place (see the module comment). Level `l` of `n` vertices of
    /// which `g` are new vertices that found no spare slot (their IDs are past the last
    /// range; a vertex that only changed level is in an overflow list too, but never takes a
    /// spare slot, so it adds none) gets `ceil(n * spare) + g` spare slots. With `g <= n`
    /// the slots of a level are at most `(2 + spare) n + 1`. Empty levels at the end are
    /// dropped, as a build has none. The arcs keep their IDs, the nets their indices and
    /// their sinks the order of `Graph::key`; an arc an edit dropped (disabled, in no row)
    /// whose end is no vertex any more ends at [`NONE`], and nothing reads the ends of
    /// such an arc. The work is one pass over the slots, the arcs and the rows. `None` when
    /// the new layout has more than `u32::MAX` slots; the graph is then unchanged.
    pub(crate) fn renumber(&mut self, spare: f64) -> Option<Renumbered> {
        let mut new_of = vec![NONE; self.vertices()];
        let mut old_of: Vec<u32> = Vec::with_capacity(self.vertices());
        let mut level_start = Vec::with_capacity(self.level_start.len());
        let mut free = Vec::with_capacity(self.levels());
        let mut grown = 0_u64;
        let end_old = self.level_start.last().copied().unwrap_or(0);
        let levels = (0..self.levels())
            .rev()
            .find(|&l| !self.level_verts(l).is_empty())
            .map_or(0, |l| l + 1);
        for l in 0..levels {
            let mut verts = self.level_verts(l);
            // A vertex that stands for a split pin comes after the vertex of the pin, as in
            // a build (the pins that a split added have the last IDs).
            verts.sort_unstable_by_key(|&v| {
                (
                    self.vertex_src[v as usize],
                    self.shadows.binary_search_by_key(&v, |s| s.vertex).is_ok(),
                )
            });
            let start = u32::try_from(old_of.len()).ok()?;
            level_start.push(start);
            for &v in &verts {
                new_of[v as usize] = u32::try_from(old_of.len()).ok()?;
                old_of.push(v);
            }
            let unslotted = self.overflow[l].iter().filter(|&&v| v >= end_old).count();
            grown += unslotted as u64;
            let slots = spare_slots(verts.len(), spare) + unslotted;
            let first = u32::try_from(old_of.len()).ok()?;
            let end = u32::try_from(old_of.len() + slots).ok()?;
            old_of.resize(old_of.len() + slots, NONE);
            free.push((first..end).collect::<BTreeSet<u32>>());
        }
        level_start.push(u32::try_from(old_of.len()).ok()?);
        self.level_start = level_start;
        self.free = free;
        self.overflow = vec![BTreeSet::new(); levels];
        self.vlevel = old_of
            .iter()
            .map(|&o| {
                if o == NONE {
                    NONE
                } else {
                    self.vlevel[o as usize]
                }
            })
            .collect();
        self.vertex_src = old_of
            .iter()
            .map(|&o| {
                if o == NONE {
                    NO_PIN
                } else {
                    self.vertex_src[o as usize]
                }
            })
            .collect();
        for v in &mut self.src_vertex {
            *v = renamed(&new_of, *v);
        }
        for s in &mut self.shadows {
            s.vertex = renamed(&new_of, s.vertex);
        }
        self.shadows.sort_unstable_by_key(|s| s.vertex);
        for e in &mut self.shadow_pins {
            e.1 = renamed(&new_of, e.1);
        }
        self.shadow_pins.sort_unstable();
        self.fanin = self.fanin.permuted(&old_of);
        self.fanout = self.fanout.permuted(&old_of);
        for v in self.arcs.from.iter_mut().chain(self.arcs.to.iter_mut()) {
            *v = renamed(&new_of, *v);
        }
        for d in &mut self.nets.driver {
            *d = renamed(&new_of, *d);
        }
        let rows = self.nets.sinks.rows();
        let mut base = Csr {
            offsets: Vec::with_capacity(rows + 1),
            items: Vec::new(),
        };
        base.offsets.push(0);
        for n in 0..rows {
            base.items
                .extend(self.nets.sinks.row(n).iter().map(|&s| renamed(&new_of, s)));
            base.offsets
                .push(u32::try_from(base.items.len()).unwrap_or(NONE));
        }
        self.nets.sinks = Rows::new(base);
        // The vertices that hold a constant are live, so each has a new ID; the arcs keep
        // theirs, so `prop_off` stays as it is.
        for list in [&mut self.sink_const, &mut self.const_pins] {
            for v in list.iter_mut() {
                *v = renamed(&new_of, *v);
            }
            list.sort_unstable();
        }
        Some(Renumbered {
            new_of,
            old_of,
            grown,
        })
    }
}
